//! 路由并发请求与补位调度引擎。
//!
//! 核心语义：
//! - 同时向最多 `concurrency` 个可用候选发起请求，首个有效响应（流式需拿到首个有效分片）
//!   立即胜出并取消其余在途分支；
//! - 被主动取消的在途分支立即释放连接计数，**不计入**失败次数、不触发冷却/退避/熔断；
//! - 某分支真实失败后，走统一错误策略记录状态并按补位预算（`refill_attempts`）与间隔补发下一路；
//! - 支持 3 种候选分布（默认严格按路由顺序 `QueueOrder`）、2 种发起时机（立即并发 / 超时后再补发）
//!   与「命中会话粘滞时优先单发，失败再并发补位」。

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::future::Future;
use futures::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Value};

use crate::server::config::parallel_policy::{
    EffectiveParallel, ParallelSpreadMode, ParallelTriggerMode,
};
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::cancellation::{self, CancelToken};
use super::connections::ConnectionGuard;
use super::error_policy_finish::StickyContext;
use super::parallel_exec::{
    apply_parallel_winner_hooks, execute_single_target_for_parallel, wrap_parent_cancel,
    ParallelTargetSuccess,
};
use super::payload::ProviderContext;
use super::provider_loop::{attach_slot, model_of};
use super::rotate::ParallelCandidate;
use super::usage::AttemptDetail;
use super::{account_label, rotate, ForwardOutcome, InFlightGuard, RouteTarget, UpstreamService};

/// 分支运行记录（用于在胜出或取消时拼出完整尝试明细）。
struct ActiveBranchMeta {
    attempt_key: String,
    provider: String,
    account_id: String,
    account_name: String,
    batch_label: String,
    started_at: i64,
    cancel: Arc<CancelToken>,
    telemetry: Arc<super::usage::RequestTelemetry>,
}

struct BranchOutcome {
    branch_id: usize,
    target: RouteTarget,
    batch_label: String,
    started_at: i64,
    telemetry: Arc<super::usage::RequestTelemetry>,
    result: Result<ParallelTargetSuccess, GatewayError>,
}

/// 尝试以并发请求模式执行转发：
/// - `Ok(Some(outcome))`：并发模式已成功产出结果；
/// - `Ok(None)`：当前可用候选不足 2 个，调用方应平滑回落原有串行队列；
/// - `Err(error)`：并发模式已实际执行并全部失败或被手动取消。
pub(super) async fn try_forward_parallel<'a>(
    service: &'a UpstreamService,
    ctx: &'a ProviderContext<'a>,
    provider_ids: &[&str],
    parallel: &EffectiveParallel,
    slot: &mut Option<InFlightGuard>,
    _connections: &mut ConnectionGuard,
) -> Result<Option<ForwardOutcome>, GatewayError> {
    let model = model_of(ctx.body);
    let cooldown_keys = rotate::CooldownKeys::new(&model);
    let conv_key = super::route_state::RouteState::conversation_key(ctx.client_headers, ctx.body);
    let sticky_generation = service.route.sticky_generation();
    let sticky = StickyContext {
        key: &conv_key,
        model: &model,
        generation: sticky_generation,
    };
    let sticky_source =
        super::route_state::RouteState::conversation_source(ctx.client_headers, ctx.body);

    // 首次规划：不消耗轮询游标前先探一下可用候选数量；若少于 2 个直接回落原串行。
    let initial_plan = rotate::plan_parallel_candidates(
        service,
        provider_ids,
        &cooldown_keys,
        &[],
        &conv_key,
        &ctx.routing,
        true,
    )
    .await;

    if !has_two_usable_candidates(service, &initial_plan.candidates, parallel.spread_mode) {
        return Ok(None);
    }

    if !initial_plan.decision.is_null() {
        let mut decision = initial_plan.decision.clone();
        decision["sessionSource"] = Value::String(sticky_source.to_string());
        ctx.telemetry.set_route_decision(decision);
    }

    let parent_cancel = ctx.telemetry.cancel_token();
    if parent_cancel.as_ref().is_some_and(|token| token.is_cancelled()) {
        return Err(cancellation::cancelled_error());
    }

    let degraded = crate::server::core::degrade::active();
    let mut max_attempts = parallel.concurrency.saturating_add(parallel.refill_attempts);
    let sticky_solo = parallel.bypass_when_sticky_hit && initial_plan.sticky_first;
    let is_hedged = !sticky_solo && parallel.trigger_mode == ParallelTriggerMode::Hedged;
    let mut desired_window = if sticky_solo || is_hedged {
        1
    } else {
        parallel.concurrency
    };

    let mut active_meta: HashMap<usize, ActiveBranchMeta> = HashMap::new();
    let mut in_flight_keys: HashSet<String> = HashSet::new();
    let mut in_flight_providers: HashSet<String> = HashSet::new();
    let mut tried_keys: Vec<String> = Vec::new();
    let mut excluded_providers: HashSet<String> = HashSet::new();
    let mut finished_attempts: Vec<AttemptDetail> = Vec::new();
    let mut best_failure: Option<(i32, GatewayError)> = None;
    let mut next_branch_id: usize = 0;
    let mut attempts_started: usize = 0;
    let mut refill_seq: usize = 0;
    let mut failed_count: usize = 0;

    let mut in_flight: FuturesUnordered<Pin<Box<dyn Future<Output = BranchOutcome> + Send + 'a>>> =
        FuturesUnordered::new();
    let mut pending_refills: FuturesUnordered<Pin<Box<dyn Future<Output = ()> + Send>>> =
        FuturesUnordered::new();

    // 闭包式本地发车逻辑：选下一个可用候选 + 原子占连接 + 投入 in_flight
    let mut cached_initial = Some(initial_plan.candidates);

    let spawn_one = |batch_label: String,
                     target: RouteTarget,
                     branch_conn: ConnectionGuard,
                     next_id: &mut usize,
                     started: &mut usize,
                     active_meta: &mut HashMap<usize, ActiveBranchMeta>,
                     in_flight_keys: &mut HashSet<String>,
                     in_flight_providers: &mut HashSet<String>,
                     in_flight: &mut FuturesUnordered<
                         Pin<Box<dyn Future<Output = BranchOutcome> + Send + 'a>>,
                     >| {
        let branch_id = *next_id;
        *next_id += 1;
        *started += 1;
        let attempt_key = target.attempt_key().unwrap_or_default();
        let account_id = target.account_id.clone().unwrap_or_default();
        let account_name = account_label(target.account.as_ref(), &account_id, &Value::Null);
        let provider = target.provider.clone();
        let started_at = logging::now_ms();
        let branch_cancel = Arc::new(CancelToken::new());
        let branch_telemetry = ctx.telemetry.for_parallel_branch(branch_cancel.clone());

        if !attempt_key.is_empty() {
            in_flight_keys.insert(attempt_key.clone());
        }
        in_flight_providers.insert(provider.clone());
        active_meta.insert(
            branch_id,
            ActiveBranchMeta {
                attempt_key,
                provider,
                account_id,
                account_name,
                batch_label: batch_label.clone(),
                started_at,
                cancel: branch_cancel.clone(),
                telemetry: branch_telemetry.clone(),
            },
        );

        let fut_target = target.clone();
        let fut_label = batch_label.clone();
        let fut_telemetry = branch_telemetry.clone();
        in_flight.push(Box::pin(async move {
            let scoped_tel = fut_telemetry.clone();
            let result = crate::server::core::plugin_host::account_egress::scope(
                &scoped_tel,
                execute_single_target_for_parallel(
                    service,
                    ctx,
                    fut_target.clone(),
                    fut_telemetry.clone(),
                    branch_cancel,
                    branch_conn,
                    degraded,
                ),
            )
            .await;
            BranchOutcome {
                branch_id,
                target: fut_target,
                batch_label: fut_label,
                started_at,
                telemetry: fut_telemetry,
                result,
            }
        }));
    };

    // 拉起初始并发窗口
    while active_meta.len() < desired_window && attempts_started < max_attempts {
        let pool = match cached_initial.take() {
            Some(list) => list,
            None => {
                let mut excluded = tried_keys.clone();
                for k in &in_flight_keys {
                    if !excluded.contains(k) {
                        excluded.push(k.clone());
                    }
                }
                rotate::plan_parallel_candidates(
                    service,
                    provider_ids,
                    &cooldown_keys,
                    &excluded,
                    &conv_key,
                    &ctx.routing,
                    false,
                )
                .await
                .candidates
            }
        };
        let Some((target, branch_conn)) = pick_and_bind_candidate(
            service,
            &pool,
            parallel.spread_mode,
            &in_flight_keys,
            &tried_keys,
            &in_flight_providers,
            &excluded_providers,
        ) else {
            break;
        };
        let label = if sticky_solo && attempts_started == 0 {
            "粘滞首发".to_string()
        } else {
            format!("首发 #{}", attempts_started + 1)
        };
        spawn_one(
            label,
            target,
            branch_conn,
            &mut next_branch_id,
            &mut attempts_started,
            &mut active_meta,
            &mut in_flight_keys,
            &mut in_flight_providers,
            &mut in_flight,
        );
        // 把初始候选缓存留给下一次初始发车使用（避免重复查库）
        if active_meta.len() < desired_window {
            cached_initial = Some(pool);
        }
    }

    if active_meta.is_empty() {
        return Ok(None);
    }

    logging::verbose(
        "[Parallel]",
        &format!(
            "并发请求已启动 model={model} target={} 首发={} 窗口={} 补位上限={} 分布={} 时机={}",
            parallel.target_key,
            active_meta.len(),
            parallel.concurrency,
            parallel.refill_attempts,
            parallel.spread_mode.as_str(),
            parallel.trigger_mode.as_str(),
        ),
    );

    let mut hedge_sleep: Option<Pin<Box<tokio::time::Sleep>>> = if is_hedged {
        Some(Box::pin(tokio::time::sleep(Duration::from_millis(
            parallel.hedge_delay_ms,
        ))))
    } else {
        None
    };

    loop {
        if active_meta.is_empty() && pending_refills.is_empty() {
            break;
        }

        enum LoopEvent {
            ParentCancelled,
            BranchDone(Option<BranchOutcome>),
            RefillDue,
            HedgeDue,
        }

        let event = tokio::select! {
            biased;
            _ = async {
                match parent_cancel.as_ref() {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            } => LoopEvent::ParentCancelled,
            done = in_flight.next(), if !in_flight.is_empty() => LoopEvent::BranchDone(done),
            Some(()) = pending_refills.next(), if !pending_refills.is_empty() => LoopEvent::RefillDue,
            _ = async {
                match hedge_sleep.as_mut() {
                    Some(sleep) => sleep.as_mut().await,
                    None => std::future::pending().await,
                }
            }, if hedge_sleep.is_some() => LoopEvent::HedgeDue,
        };

        match event {
            LoopEvent::ParentCancelled => {
                cancel_all_branches(&active_meta);
                in_flight.clear();
                pending_refills.clear();
                return Err(cancellation::cancelled_error());
            }
            LoopEvent::HedgeDue => {
                hedge_sleep = None;
                desired_window = parallel.concurrency;
                while active_meta.len() < desired_window && attempts_started < max_attempts {
                    let mut excluded = tried_keys.clone();
                    for k in &in_flight_keys {
                        if !excluded.contains(k) {
                            excluded.push(k.clone());
                        }
                    }
                    let plan = rotate::plan_parallel_candidates(
                        service,
                        provider_ids,
                        &cooldown_keys,
                        &excluded,
                        &conv_key,
                        &ctx.routing,
                        false,
                    )
                    .await;
                    let Some((target, branch_conn)) = pick_and_bind_candidate(
                        service,
                        &plan.candidates,
                        parallel.spread_mode,
                        &in_flight_keys,
                        &tried_keys,
                        &in_flight_providers,
                        &excluded_providers,
                    ) else {
                        break;
                    };
                    spawn_one(
                        "超时补发".to_string(),
                        target,
                        branch_conn,
                        &mut next_branch_id,
                        &mut attempts_started,
                        &mut active_meta,
                        &mut in_flight_keys,
                        &mut in_flight_providers,
                        &mut in_flight,
                    );
                }
            }
            LoopEvent::RefillDue => {
                if active_meta.len() >= desired_window || attempts_started >= max_attempts {
                    continue;
                }
                let mut excluded = tried_keys.clone();
                for k in &in_flight_keys {
                    if !excluded.contains(k) {
                        excluded.push(k.clone());
                    }
                }
                let plan = rotate::plan_parallel_candidates(
                    service,
                    provider_ids,
                    &cooldown_keys,
                    &excluded,
                    &conv_key,
                    &ctx.routing,
                    false,
                )
                .await;
                if let Some((target, branch_conn)) = pick_and_bind_candidate(
                    service,
                    &plan.candidates,
                    parallel.spread_mode,
                    &in_flight_keys,
                    &tried_keys,
                    &in_flight_providers,
                    &excluded_providers,
                ) {
                    refill_seq += 1;
                    spawn_one(
                        format!("补位 #{refill_seq}"),
                        target,
                        branch_conn,
                        &mut next_branch_id,
                        &mut attempts_started,
                        &mut active_meta,
                        &mut in_flight_keys,
                        &mut in_flight_providers,
                        &mut in_flight,
                    );
                }
            }
            LoopEvent::BranchDone(None) => break,
            LoopEvent::BranchDone(Some(done)) => {
                let meta = active_meta.remove(&done.branch_id);
                if let Some(m) = &meta {
                    if !m.attempt_key.is_empty() {
                        in_flight_keys.remove(&m.attempt_key);
                    }
                    if !active_meta.values().any(|other| other.provider == m.provider) {
                        in_flight_providers.remove(&m.provider);
                    }
                }

                match done.result {
                    Ok(winner) => {
                        let super::parallel_exec::ParallelTargetSuccess {
                            outcome,
                            target,
                            provider_id,
                            wire_model,
                            branch_telemetry,
                            mut branch_connections,
                            is_custom,
                            is_stateful,
                            ..
                        } = winner;

                        // 1. 立即取消所有其余在途分支，绝不记失败！
                        let cancelled_count = active_meta.len();
                        let now = logging::now_ms();
                        let mut cancelled_details = Vec::with_capacity(cancelled_count);
                        for other in active_meta.values() {
                            other.cancel.cancel();
                            if let Some(capture) = other.telemetry.capture() {
                                capture.mark_cancelled();
                            }
                            cancelled_details.push(build_cancelled_attempt(other, now));
                        }
                        active_meta.clear();
                        in_flight.clear();
                        pending_refills.clear();

                        // 2. 胜出账号执行成功钩子
                        apply_parallel_winner_hooks(
                            service,
                            ctx,
                            &target,
                            &provider_id,
                            &wire_model,
                            is_custom,
                            is_stateful,
                            &cooldown_keys,
                            sticky,
                            sticky_source,
                        )
                        .await;

                        // 3. 拼装全量尝试明细（失败的 + 已取消的 + 放在最后的胜出尝试）
                        let winner_detail = extract_branch_attempt(
                            &branch_telemetry,
                            &target,
                            &done.batch_label,
                            "winner",
                            done.started_at,
                            None,
                        );
                        finished_attempts.extend(cancelled_details);
                        finished_attempts.push(winner_detail);

                        let summary = json!({
                            "enabled": true,
                            "targetKey": parallel.target_key,
                            "concurrency": parallel.concurrency,
                            "refillAttempts": parallel.refill_attempts,
                            "spreadMode": parallel.spread_mode.as_str(),
                            "triggerMode": parallel.trigger_mode.as_str(),
                            "attemptsStarted": attempts_started,
                            "failedCount": failed_count,
                            "cancelledCount": cancelled_count,
                            "winnerBatch": done.batch_label,
                            "winnerAccount": account_label(
                                target.account.as_ref(),
                                target.account_id.as_deref().unwrap_or(""),
                                &Value::Null,
                            ),
                            "winnerProvider": provider_id,
                        });
                        ctx.telemetry.adopt_parallel_winner(
                            &branch_telemetry,
                            finished_attempts,
                            summary,
                        );

                        // 4. 交接胜出分支的连接占用句柄，并挂入主请求去重槽位与父取消令牌
                        let outcome = attach_slot(outcome, slot, &mut branch_connections);
                        let outcome = wrap_parent_cancel(outcome, parent_cancel);
                        return Ok(Some(outcome));
                    }
                    Err(mut error) => {
                        // 如果是分支已被取消，不记失败、不触发冷却/熔断
                        if meta.as_ref().is_some_and(|m| m.cancel.is_cancelled()) {
                            if let Some(capture) = done.telemetry.capture() {
                                capture.mark_cancelled();
                            }
                            continue;
                        }
                        failed_count += 1;
                        let disposition = super::error_policy_finish::record_parallel_failure(
                            service,
                            ctx,
                            provider_ids,
                            &cooldown_keys,
                            &done.target,
                            &mut error,
                            &done.telemetry,
                            sticky,
                        );
                        done.telemetry.record_capture_error(&error, failed_count.saturating_sub(1), disposition.hard_stop);
                        for key in disposition.exclude_keys {
                            if !tried_keys.contains(&key) {
                                tried_keys.push(key);
                            }
                        }
                        if let Some(provider) = disposition.exclude_provider {
                            excluded_providers.insert(provider);
                        }
                        if let Some(key) = done.target.attempt_key() {
                            if !tried_keys.contains(&key) {
                                tried_keys.push(key);
                            }
                        }

                        finished_attempts.push(extract_branch_attempt(
                            &done.telemetry,
                            &done.target,
                            &done.batch_label,
                            "failed",
                            done.started_at,
                            Some(&error),
                        ));

                        let keep_in_flight = error.reason.as_deref() == Some(super::native::UNCONFIRMED_START)
                            && error.code.as_deref() == Some("upstream_submission_unconfirmed");
                        let prio = failure_priority(&error);
                        if best_failure.as_ref().is_none_or(|(best_p, _)| prio >= *best_p) {
                            best_failure = Some((prio, error));
                        }

                        if disposition.hard_stop {
                            if keep_in_flight {
                                // 本路一直没有可交付事件：禁止再发新请求，但不能用心跳超限
                                // 或读超时撤销已经发出的其他路（它们不属于重放）。
                                max_attempts = attempts_started;
                                hedge_sleep = None;
                                pending_refills.clear();
                                continue;
                            }
                            cancel_all_branches(&active_meta);
                            active_meta.clear();
                            in_flight.clear();
                            pending_refills.clear();
                            break;
                        }

                        // 若此前是粘滞首发单跑或超时补发模式首路直接报错，立即展开并发窗口！
                        if desired_window < parallel.concurrency {
                            desired_window = parallel.concurrency;
                            hedge_sleep = None;
                        }

                        if disposition.can_refill && attempts_started < max_attempts {
                            let needed = desired_window.saturating_sub(active_meta.len() + pending_refills.len());
                            for _ in 0..needed {
                                if attempts_started >= max_attempts {
                                    break;
                                }
                                if parallel.refill_interval_ms == 0 {
                                    let mut excluded = tried_keys.clone();
                                    for k in &in_flight_keys {
                                        if !excluded.contains(k) {
                                            excluded.push(k.clone());
                                        }
                                    }
                                    let plan = rotate::plan_parallel_candidates(
                                        service,
                                        provider_ids,
                                        &cooldown_keys,
                                        &excluded,
                                        &conv_key,
                                        &ctx.routing,
                                        false,
                                    )
                                    .await;
                                    let Some((target, branch_conn)) = pick_and_bind_candidate(
                                        service,
                                        &plan.candidates,
                                        parallel.spread_mode,
                                        &in_flight_keys,
                                        &tried_keys,
                                        &in_flight_providers,
                                        &excluded_providers,
                                    ) else {
                                        break;
                                    };
                                    refill_seq += 1;
                                    spawn_one(
                                        format!("补位 #{refill_seq}"),
                                        target,
                                        branch_conn,
                                        &mut next_branch_id,
                                        &mut attempts_started,
                                        &mut active_meta,
                                        &mut in_flight_keys,
                                        &mut in_flight_providers,
                                        &mut in_flight,
                                    );
                                } else {
                                    let delay = Duration::from_millis(parallel.refill_interval_ms);
                                    pending_refills.push(Box::pin(async move {
                                        tokio::time::sleep(delay).await;
                                    }));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let summary = json!({
        "enabled": true,
        "targetKey": parallel.target_key,
        "concurrency": parallel.concurrency,
        "refillAttempts": parallel.refill_attempts,
        "spreadMode": parallel.spread_mode.as_str(),
        "triggerMode": parallel.trigger_mode.as_str(),
        "attemptsStarted": attempts_started,
        "failedCount": failed_count,
        "cancelledCount": 0,
    });
    ctx.telemetry.record_parallel_all_failed(finished_attempts, summary);

    let err = best_failure
        .map(|(_, error)| error)
        .unwrap_or_else(|| GatewayError::with_status(503, "并发请求所有候选均失败，无可用响应"));
    Err(err)
}

fn cancel_all_branches(active: &HashMap<usize, ActiveBranchMeta>) {
    for meta in active.values() {
        meta.cancel.cancel();
    }
}

fn build_cancelled_attempt(meta: &ActiveBranchMeta, now: i64) -> AttemptDetail {
    let snap = meta.telemetry.snapshot();
    if let Some(mut detail) = snap.attempts_detail.into_iter().last() {
        detail.finished_at = Some(now.max(detail.started_at.unwrap_or(now)));
        detail.error = None;
        detail.status = None;
        detail.notice = Some("并发请求已由其他候选率先响应，本次尝试已取消（不计失败）".into());
        detail.parallel_batch = Some(meta.batch_label.clone());
        detail.parallel_outcome = Some("cancelled".into());
        return detail;
    }
    AttemptDetail {
        provider: meta.provider.clone(),
        account: meta.account_name.clone(),
        account_id: meta.account_id.clone(),
        candidate_id: meta.attempt_key.clone(),
        member_id: crate::server::core::routing_groups::member_key(&meta.attempt_key)
            .unwrap_or("")
            .to_string(),
        model: snap.upstream_model,
        reasoning: snap.upstream_reasoning,
        reason: "并发候选".into(),
        sticky_hit: false,
        started_at: Some(meta.started_at),
        response_at: None,
        finished_at: Some(now.max(meta.started_at)),
        status: None,
        error: None,
        retries: Vec::new(),
        notice: Some("并发请求已由其他候选率先响应，本次尝试已取消（不计失败）".into()),
        body_bytes: None,
        error_policy: None,
        parallel_batch: Some(meta.batch_label.clone()),
        parallel_outcome: Some("cancelled".into()),
        proxy_mode: None,
        proxy_label: None,
        proxy_addr: None,
    }
}

fn extract_branch_attempt(
    telemetry: &Arc<super::usage::RequestTelemetry>,
    target: &RouteTarget,
    batch_label: &str,
    outcome: &str,
    started_at: i64,
    error: Option<&GatewayError>,
) -> AttemptDetail {
    let snap = telemetry.snapshot();
    if let Some(mut detail) = snap.attempts_detail.into_iter().last() {
        detail.parallel_batch = Some(batch_label.to_string());
        detail.parallel_outcome = Some(outcome.to_string());
        if let Some(err) = error {
            if detail.status.is_none() {
                detail.status = Some(i64::from(err.status_code));
            }
            if detail.error.is_none() {
                detail.error = Some(err.message.clone());
            }
        }
        return detail;
    }
    let now = logging::now_ms();
    let attempt_key = target.attempt_key().unwrap_or_default();
    let account_id = target.account_id.clone().unwrap_or_default();
    AttemptDetail {
        provider: target.provider.clone(),
        account: account_label(target.account.as_ref(), &account_id, &Value::Null),
        account_id,
        candidate_id: attempt_key.clone(),
        member_id: crate::server::core::routing_groups::member_key(&attempt_key)
            .unwrap_or("")
            .to_string(),
        model: snap.upstream_model,
        reasoning: snap.upstream_reasoning,
        reason: "并发候选".into(),
        sticky_hit: false,
        started_at: Some(started_at),
        response_at: if error.is_none() { Some(now) } else { None },
        finished_at: if error.is_some() { Some(now) } else { None },
        status: error.map(|e| i64::from(e.status_code)).or(Some(200)),
        error: error.map(|e| e.message.clone()),
        retries: Vec::new(),
        notice: None,
        body_bytes: None,
        error_policy: None,
        parallel_batch: Some(batch_label.to_string()),
        parallel_outcome: Some(outcome.to_string()),
        proxy_mode: None,
        proxy_label: None,
        proxy_addr: None,
    }
}

/// 评估在给定分布策略下最多能同时并发多少路。
fn count_spread_capacity(candidates: &[ParallelCandidate], spread: ParallelSpreadMode) -> usize {
    match spread {
        ParallelSpreadMode::CrossProviderOnly => {
            let providers: HashSet<&str> = candidates.iter().map(|c| c.provider.as_str()).collect();
            providers.len()
        }
        ParallelSpreadMode::QueueOrder | ParallelSpreadMode::PreferCrossProvider => candidates.len(),
    }
}

/// 在启用并行前保留“至少两条仍有凭证的候选”的原有串行回退条件。
/// 只验证达到门槛所需的账号，不提前构造完整会话或轮转代理。
fn has_two_usable_candidates(
    service: &UpstreamService,
    candidates: &[ParallelCandidate],
    spread: ParallelSpreadMode,
) -> bool {
    if count_spread_capacity(candidates, spread) < 2 {
        return false;
    }
    crate::server::core::blocking::in_place(|| {
        let mut usable = 0;
        let mut providers = HashSet::new();
        for candidate in candidates {
            if spread == ParallelSpreadMode::CrossProviderOnly && providers.contains(&candidate.provider) {
                continue;
            }
            if service.store.has_route_credentials(&candidate.account_id) {
                providers.insert(candidate.provider.clone());
                usable += 1;
                if usable >= 2 {
                    return true;
                }
            }
        }
        false
    })
}

/// 按候选分布策略挑出下一个候选并原子占住账号并发连接额度。
fn pick_and_bind_candidate(
    service: &UpstreamService,
    candidates: &[ParallelCandidate],
    spread: ParallelSpreadMode,
    in_flight_keys: &HashSet<String>,
    tried_keys: &[String],
    in_flight_providers: &HashSet<String>,
    excluded_providers: &HashSet<String>,
) -> Option<(RouteTarget, ConnectionGuard)> {
    let ordered = order_candidates_by_spread(
        candidates,
        spread,
        in_flight_keys,
        tried_keys,
        in_flight_providers,
        excluded_providers,
    );
    for candidate in ordered {
        // 若已有更早的排队请求正在等这个账号，并发分支礼让不插队。
        if service
            .account_queue()
            .has_earlier_waiter_for(&candidate.account_id, None)
        {
            continue;
        }
        let limit = crate::server::core::routing::max_concurrent_of(&candidate.account);
        let rpm_limit = crate::server::core::routing::max_rpm_of(&candidate.account);
        let mut conn = ConnectionGuard::new(service.connections());
        if !conn.try_rebind(Some(candidate.account_id.clone()), limit) {
            continue;
        }
        // 只为有连接额度的候选解析当前会话/代理。若快照过期，Drop 归还连接，
        // 且尚未消耗 RPM 或补位预算，继续按原排序找下一位。
        let Some(target) = candidate.materialize(service) else {
            continue;
        };
        if service.rate_limiter().try_acquire(&candidate.account_id, rpm_limit).is_ok() {
            return Some((target, conn));
        }
    }
    None
}

/// 纯函数：根据分布策略与当前排除状态排好候选优先顺序。
fn order_candidates_by_spread<'a>(
    candidates: &'a [ParallelCandidate],
    spread: ParallelSpreadMode,
    in_flight_keys: &HashSet<String>,
    tried_keys: &[String],
    in_flight_providers: &HashSet<String>,
    excluded_providers: &HashSet<String>,
) -> Vec<&'a ParallelCandidate> {
    let base: Vec<&ParallelCandidate> = candidates
        .iter()
        .filter(|candidate| {
            let key = &candidate.attempt_key;
            !excluded_providers.contains(&candidate.provider)
                && (key.is_empty() || (!in_flight_keys.contains(key) && !tried_keys.iter().any(|t| t == key)))
        })
        .collect();

    match spread {
        ParallelSpreadMode::QueueOrder => base,
        ParallelSpreadMode::CrossProviderOnly => base
            .into_iter()
            .filter(|candidate| !in_flight_providers.contains(&candidate.provider))
            .collect(),
        ParallelSpreadMode::PreferCrossProvider => {
            let mut primary = Vec::new();
            let mut secondary = Vec::new();
            for candidate in base {
                if !in_flight_providers.contains(&candidate.provider) {
                    primary.push(candidate);
                } else {
                    secondary.push(candidate);
                }
            }
            primary.extend(secondary);
            primary
        }
    }
}

/// 真实上游失败优先级：优先把有明确语义的错误（400/401/402/429/5xx）留作最终错误，
/// 避免被泛化的连接超时覆盖。
fn failure_priority(error: &GatewayError) -> i32 {
    match error.status_code {
        400 | 401 | 402 | 403 | 413 | 422 => 40,
        429 => 30,
        500 | 502 | 503 | 504 => 20,
        _ => 10,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_target(id: &str, provider: &str) -> ParallelCandidate {
        ParallelCandidate::new(json!({ "id": id, "provider": provider }), id.into(), Arc::new(json!({})))
    }

    #[test]
    fn queue_order_spread_strictly_follows_route_order() {
        let candidates = vec![
            mock_target("wb-1", "workbuddy"),
            mock_target("wb-2", "workbuddy"),
            mock_target("tr-1", "trae"),
        ];
        let in_flight_keys = HashSet::from(["wb-1".to_string()]);
        let in_flight_providers = HashSet::from(["workbuddy".to_string()]);
        let ordered = order_candidates_by_spread(
            &candidates,
            ParallelSpreadMode::QueueOrder,
            &in_flight_keys,
            &[],
            &in_flight_providers,
            &HashSet::new(),
        );
        let ids: Vec<&str> = ordered.iter().map(|t| t.account_id.as_str()).collect();
        assert_eq!(ids, vec!["wb-2", "tr-1"]);
    }

    #[test]
    fn prefer_cross_provider_picks_other_provider_first_then_falls_back() {
        let candidates = vec![
            mock_target("wb-1", "workbuddy"),
            mock_target("wb-2", "workbuddy"),
            mock_target("tr-1", "trae"),
        ];
        let in_flight_keys = HashSet::from(["wb-1".to_string()]);
        let in_flight_providers = HashSet::from(["workbuddy".to_string()]);
        let ordered = order_candidates_by_spread(
            &candidates,
            ParallelSpreadMode::PreferCrossProvider,
            &in_flight_keys,
            &[],
            &in_flight_providers,
            &HashSet::new(),
        );
        let ids: Vec<&str> = ordered.iter().map(|t| t.account_id.as_str()).collect();
        assert_eq!(ids, vec!["tr-1", "wb-2"]);
    }

    #[test]
    fn cross_provider_only_skips_in_flight_provider() {
        let candidates = vec![
            mock_target("wb-1", "workbuddy"),
            mock_target("wb-2", "workbuddy"),
            mock_target("tr-1", "trae"),
        ];
        let in_flight_keys = HashSet::from(["wb-1".to_string()]);
        let in_flight_providers = HashSet::from(["workbuddy".to_string()]);
        let ordered = order_candidates_by_spread(
            &candidates,
            ParallelSpreadMode::CrossProviderOnly,
            &in_flight_keys,
            &[],
            &in_flight_providers,
            &HashSet::new(),
        );
        let ids: Vec<&str> = ordered.iter().map(|t| t.account_id.as_str()).collect();
        assert_eq!(ids, vec!["tr-1"]);
    }

    #[test]
    fn thousands_of_candidates_are_ordered_by_reference_and_keep_attempt_keys() {
        let decision = Arc::new(json!({"ordered": [{"id": "first"}]}));
        let candidates: Vec<_> = (0..5000).map(|i| {
            let id = format!("account-{i}");
            let provider = if i == 4999 { "trae" } else { "workbuddy" };
            ParallelCandidate::new(
                json!({"id": id, "provider": provider, "routingCandidateId": format!("member-{i}\0{id}")}),
                id, decision.clone(),
            )
        }).collect();
        let ordered = order_candidates_by_spread(
            &candidates, ParallelSpreadMode::PreferCrossProvider,
            &HashSet::from([candidates[0].attempt_key.clone()]),
            &[candidates[1].attempt_key.clone()],
            &HashSet::from(["workbuddy".to_string()]), &HashSet::new(),
        );
        assert_eq!(ordered.len(), 4998);
        assert!(std::ptr::eq(ordered[0], &candidates[4999]));
        assert!(std::ptr::eq(ordered[1], &candidates[2]));
        assert!(std::ptr::eq(ordered[4997], &candidates[4998]));
        assert_eq!(Arc::strong_count(&decision), 5001);
    }

    #[test]
    fn stale_candidate_is_skipped_without_consuming_connection_or_rpm() {
        use crate::server::core::auth::AuthService;
        let (_dir, store, id) = crate::server::db::test_temp::store_with_account("parallel-stale");
        let service = UpstreamService::new(store.clone(), AuthService::for_store(store));
        let decision = Arc::new(json!({"orderedTotal": 2, "picked": "original"}));
        let candidates = vec![
            ParallelCandidate::new(json!({"id": "missing", "provider": "workbuddy", "maxRpm": 1}),
                "missing".into(), decision.clone()),
            ParallelCandidate::new(json!({"id": id, "provider": "workbuddy", "maxRpm": 1}),
                id.clone(), decision.clone()),
        ];
        assert!(!has_two_usable_candidates(&service, &candidates, ParallelSpreadMode::QueueOrder));
        let (target, connection) = pick_and_bind_candidate(
            &service, &candidates, ParallelSpreadMode::QueueOrder, &HashSet::new(), &[],
            &HashSet::new(), &HashSet::new(),
        ).expect("失效快照后应继续选择可用账号");
        assert_eq!(target.account_id.as_deref(), Some(id.as_str()));
        assert_eq!(target.decision.as_ref().unwrap()["picked"], id.as_str());
        assert_eq!(decision["picked"], "original");
        assert_eq!(service.rate_limiter().used_snapshot().get("missing"), None);
        assert_eq!(service.rate_limiter().used_snapshot().get(&id), Some(&1));
        assert_eq!(service.connections().snapshot(), vec![(id, 1)]);
        drop(connection);
        assert!(service.connections().snapshot().is_empty());
    }
}
