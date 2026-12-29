use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::{
    account_queue::QueueTicket, cancellation, connections::ConnectionGuard, rotate,
    route_context::RequestRouting, usage::RequestTelemetry, RouteTarget, UpstreamService,
};
use crate::server::core::routing;
use crate::server::errors::GatewayError;

/// 全部存活候选（或启用「优先主力排队」时的主力家族）都因并发或本地 RPM 上限暂时满载时的汇总事实。
#[derive(Clone, Debug, Default)]
pub(super) struct BusySummary {
    pub all_busy: bool,
    pub primary_queue_only: bool,
    pub any_concurrency_busy: bool,
    pub any_rpm_busy: bool,
    pub earliest_rpm_release: Option<std::time::Instant>,
    pub max_rpm_wait_seconds: u64,
    pub busy_account_ids: HashSet<String>,
}

/// 本轮选路中已被判定暂时满载或被更早等待者占位的账号（不记入 `tried`，以免误判为失败跳过排队）。
#[derive(Clone, Debug, Default)]
pub(super) struct TransientBusy {
    pub concurrency_ids: HashSet<String>,
    pub rpm_releases: HashMap<String, std::time::Instant>,
}

impl TransientBusy {
    fn len(&self) -> usize {
        self.concurrency_ids.len() + self.rpm_releases.len()
    }

    fn clear(&mut self) {
        self.concurrency_ids.clear();
        self.rpm_releases.clear();
    }
}

fn overflow_reason_text(outcome: &str) -> &'static str {
    if outcome == "overflow_queue_full" {
        "主力排队已满，已溢流至备用"
    } else {
        "主力排队超时，已溢流至备用"
    }
}

pub(super) async fn select(
    service: &UpstreamService,
    providers: &[&str],
    keys: &rotate::CooldownKeys<'_>,
    tried: &[String],
    pinned: Option<&str>,
    conversation: &str,
    routing_ctx: &RequestRouting,
    context_failover_floor: Option<u64>,
    connection: &mut ConnectionGuard,
    telemetry: &Arc<RequestTelemetry>,
) -> Result<RouteTarget, GatewayError> {
    let wait_started = Instant::now();
    let excluded = tried.to_vec();
    let mut transient_busy = TransientBusy::default();
    let mut allow_overflow = false;
    let mut overflow_reason: Option<&'static str> = None;
    let mut overflow_waited_ms: u64 = 0;
    let mut last_snapshot: Option<Value> = None;
    let mut ticket: Option<QueueTicket> = None;
    let mut waited_concurrency = false;
    let mut waited_rpm = false;
    let mut round_concurrency_busy = false;
    let mut round_rpm_busy = false;
    let mut round_primary_queue_only = false;
    let mut round_rpm_wait_budget: Option<u64> = None;
    let mut next_rpm_wake: Option<std::time::Instant> = None;
    let mut round_busy_accounts: HashSet<String> = HashSet::new();
    let account_queue = service.account_queue();
    let shutdown = service.shutdown_token();

    loop {
        if telemetry.is_cancelled() {
            if let Some(t) = ticket.take() {
                let waited_ms = t.waited_ms();
                let reason = queue_wait_reason(waited_concurrency, waited_rpm);
                drop(t);
                telemetry.note_local_queue_finished(reason, waited_ms, "cancelled");
            } else if let Some(ov_outcome) = overflow_reason {
                telemetry.note_local_queue_finished(
                    overflow_reason_text(ov_outcome),
                    overflow_waited_ms,
                    "cancelled",
                );
            }
            return Err(cancellation::cancelled_error());
        }
        if shutdown.is_cancelled() {
            if let Some(t) = ticket.take() {
                let waited_ms = t.waited_ms();
                let reason = queue_wait_reason(waited_concurrency, waited_rpm);
                drop(t);
                telemetry.note_local_queue_finished(reason, waited_ms, "shutdown");
            } else if let Some(ov_outcome) = overflow_reason {
                telemetry.note_local_queue_finished(
                    overflow_reason_text(ov_outcome),
                    overflow_waited_ms,
                    "shutdown",
                );
            }
            return Err(shutting_down_error(last_snapshot.as_ref()));
        }

        // 先挂好定向唤醒再执行选路，避免「选路看忙 → 槽位释放 → 睡眠」窗口丢唤醒。
        // 克隆 Arc<Notify> 而非直接借用 ticket，确保后续离队时可自由消费 ticket。
        let ticket_notify_arc = ticket.as_ref().map(QueueTicket::notify_handle);
        let ticket_notify = ticket_notify_arc.as_ref().map(|n| n.notified());
        tokio::pin!(ticket_notify);
        if let Some(notified) = ticket_notify.as_mut().as_pin_mut() {
            notified.enable();
        }

        let selected = rotate::select_target_account(
            service,
            providers,
            keys,
            &excluded,
            pinned,
            conversation,
            routing_ctx,
            context_failover_floor,
            &transient_busy,
            allow_overflow,
        )
        .await;

        match selected {
            Ok(rotate::SelectOutcome::Target(target))
                if target.account_id.is_none() && transient_busy.len() > 0 => {}
            Ok(rotate::SelectOutcome::Target(mut target)) => {
                if let Some(decision) = &target.decision {
                    last_snapshot = Some(decision.clone());
                }
                let conc_limit = target.account.as_ref().map(routing::max_concurrent_of).unwrap_or(0);
                let rpm_limit = target.account.as_ref().map(routing::max_rpm_of).unwrap_or(0);
                let my_seq = ticket.as_ref().map(QueueTicket::seq);
                let blocked_by_earlier = target
                    .account_id
                    .as_deref()
                    .is_some_and(|id| account_queue.has_earlier_waiter_for(id, my_seq));

                if blocked_by_earlier {
                    round_concurrency_busy = true;
                    waited_concurrency = true;
                    if let Some(id) = target.account_id.as_deref() {
                        round_busy_accounts.insert(id.to_string());
                        transient_busy.concurrency_ids.insert(id.to_string());
                    }
                    if pinned.is_none() && transient_busy.len() < super::MAX_ROUTE_ATTEMPTS {
                        continue;
                    }
                } else if connection.try_rebind(target.account_id.clone(), conc_limit) {
                    let rpm_result = match target.account_id.as_deref() {
                        Some(id) if rpm_limit > 0 => service.rate_limiter().try_acquire(id, rpm_limit),
                        _ => Ok(()),
                    };
                    match rpm_result {
                        Ok(()) => {
                            if let Some(t) = ticket.take() {
                                let claimed_id = target.account_id.as_deref();
                                let has_more_slots = match claimed_id {
                                    Some(id) if conc_limit > 0 => {
                                        service.connections().active_count(id) < conc_limit as usize
                                    }
                                    _ => true,
                                };
                                let waited_ms = t.finish_claimed(claimed_id, has_more_slots);
                                let reason = queue_wait_reason(waited_concurrency, waited_rpm);
                                telemetry.note_local_queue_finished(reason, waited_ms, "admitted");
                                if let Some(decision) =
                                    target.decision.as_mut().and_then(Value::as_object_mut)
                                {
                                    decision.insert("localQueueWaitMs".into(), Value::from(waited_ms));
                                    decision.insert("localQueueReason".into(), Value::String(reason.into()));
                                    decision.insert("localQueueOutcome".into(), Value::String("admitted".into()));
                                }
                                crate::server::logging::console_line(
                                    "[Upstream]",
                                    &format!("⏳ {reason}放行（等待 {waited_ms}ms）"),
                                );
                            } else if let Some(ov_outcome) = overflow_reason {
                                let ov_reason_text = overflow_reason_text(ov_outcome);
                                telemetry.note_local_queue_finished(
                                    ov_reason_text,
                                    overflow_waited_ms,
                                    ov_outcome,
                                );
                                if let Some(decision) =
                                    target.decision.as_mut().and_then(Value::as_object_mut)
                                {
                                    if overflow_waited_ms > 0 {
                                        decision.insert(
                                            "localQueueWaitMs".into(),
                                            Value::from(overflow_waited_ms),
                                        );
                                    }
                                    decision.insert(
                                        "localQueueReason".into(),
                                        Value::String(ov_reason_text.into()),
                                    );
                                    decision.insert(
                                        "localQueueOutcome".into(),
                                        Value::String(ov_outcome.into()),
                                    );
                                }
                                crate::server::logging::console_line(
                                    "[Upstream]",
                                    &format!(
                                        "↪ {ov_reason_text}（等待 {overflow_waited_ms}ms）"
                                    ),
                                );
                            }
                            return Ok(target);
                        }
                        Err(release_at) => {
                            connection.rebind(None);
                            round_rpm_busy = true;
                            waited_rpm = true;
                            if let Some(id) = target.account_id.as_deref() {
                                round_busy_accounts.insert(id.to_string());
                                transient_busy
                                    .rpm_releases
                                    .entry(id.to_string())
                                    .and_modify(|prev| *prev = (*prev).min(release_at))
                                    .or_insert(release_at);
                            }
                            let wait_secs = target
                                .account
                                .as_ref()
                                .map(routing::rpm_wait_seconds_of)
                                .unwrap_or(crate::server::core::account_store::store_crud::DEFAULT_RPM_WAIT_SECONDS);
                            round_rpm_wait_budget =
                                Some(round_rpm_wait_budget.unwrap_or(0).max(wait_secs));
                            next_rpm_wake = Some(next_rpm_wake.map_or(release_at, |prev| prev.min(release_at)));
                            if pinned.is_none() && transient_busy.len() < super::MAX_ROUTE_ATTEMPTS {
                                continue;
                            }
                        }
                    }
                } else {
                    round_concurrency_busy = true;
                    waited_concurrency = true;
                    if let Some(id) = target.account_id.as_deref() {
                        round_busy_accounts.insert(id.to_string());
                        transient_busy.concurrency_ids.insert(id.to_string());
                    }
                    if pinned.is_none() && transient_busy.len() < super::MAX_ROUTE_ATTEMPTS {
                        continue;
                    }
                }
            }
            Ok(rotate::SelectOutcome::Busy { summary, snapshot }) => {
                last_snapshot = Some(snapshot);
                round_primary_queue_only |= summary.primary_queue_only;
                round_busy_accounts.extend(summary.busy_account_ids);
                if summary.any_concurrency_busy {
                    round_concurrency_busy = true;
                    waited_concurrency = true;
                }
                if summary.any_rpm_busy {
                    round_rpm_busy = true;
                    waited_rpm = true;
                    round_rpm_wait_budget = Some(
                        round_rpm_wait_budget
                            .unwrap_or(0)
                            .max(summary.max_rpm_wait_seconds),
                    );
                    if let Some(release_at) = summary.earliest_rpm_release {
                        next_rpm_wake = Some(next_rpm_wake.map_or(release_at, |prev| prev.min(release_at)));
                    }
                }
            }
            Err(error) => {
                if let Some(t) = ticket.take() {
                    let waited_ms = t.waited_ms();
                    let reason = queue_wait_reason(waited_concurrency, waited_rpm);
                    drop(t);
                    telemetry.note_local_queue_finished(reason, waited_ms, "failed");
                } else if let Some(ov_outcome) = overflow_reason {
                    telemetry.note_local_queue_finished(
                        overflow_reason_text(ov_outcome),
                        overflow_waited_ms,
                        "failed",
                    );
                }
                return Err(error);
            }
        }

        connection.rebind(None);
        let queue_cfg = crate::server::config::queue_settings();
        let account_wait_budget = queue_cfg.account_wait_budget();
        let account_max_queue = queue_cfg.account_max_queue();
        let (deadline, effective_wait_seconds): (Option<Instant>, u64) = if round_concurrency_busy {
            match account_wait_budget {
                None => (None, 0),
                Some(conc_secs) => {
                    let secs = conc_secs.max(round_rpm_wait_budget.unwrap_or(0));
                    (Some(wait_started + Duration::from_secs(secs)), secs)
                }
            }
        } else if round_rpm_busy {
            let secs = round_rpm_wait_budget
                .unwrap_or(crate::server::core::account_store::store_crud::DEFAULT_RPM_WAIT_SECONDS);
            (Some(wait_started + Duration::from_secs(secs)), secs)
        } else {
            match account_wait_budget {
                None => (None, 0),
                Some(secs) => (Some(wait_started + Duration::from_secs(secs)), secs),
            }
        };

        let reason = queue_wait_reason(waited_concurrency, waited_rpm);
        let build_timeout = |waited: Duration| -> GatewayError {
            let mut error = if round_rpm_busy && !round_concurrency_busy {
                let retry_after = next_rpm_wake
                    .map(|at| {
                        let rem = at.saturating_duration_since(std::time::Instant::now());
                        rem.as_secs().saturating_add(u64::from(rem.subsec_nanos() > 0)).max(1)
                    })
                    .unwrap_or(1);
                rpm_timeout(
                    providers,
                    tried.len(),
                    waited,
                    effective_wait_seconds,
                    retry_after,
                )
            } else {
                busy_timeout(providers, tried.len(), waited, effective_wait_seconds)
            };
            if let Some(snapshot) = attach_queue_snapshot(
                last_snapshot.as_ref(),
                waited.as_millis() as u64,
                reason,
                "timeout",
            ) {
                error = error.with_route_snapshot(snapshot);
            }
            error
        };

        if deadline.is_some_and(|d| Instant::now() >= d) {
            let waited = ticket
                .take()
                .map(|t| {
                    let ms = t.waited_ms();
                    drop(t);
                    Duration::from_millis(ms)
                })
                .unwrap_or_else(|| wait_started.elapsed());
            if !allow_overflow && round_primary_queue_only {
                allow_overflow = true;
                overflow_reason = Some("overflow_timeout");
                overflow_waited_ms = waited.as_millis() as u64;
                transient_busy.clear();
                round_concurrency_busy = false;
                round_rpm_busy = false;
                round_primary_queue_only = false;
                round_rpm_wait_budget = None;
                next_rpm_wake = None;
                round_busy_accounts.clear();
                continue;
            }
            let final_waited = waited.max(Duration::from_millis(overflow_waited_ms));
            telemetry.note_local_queue_finished(reason, final_waited.as_millis() as u64, "timeout");
            return Err(build_timeout(final_waited));
        }

        // 首次需要排队时登记进 FIFO 队列；纯 RPM 等待在并发排队关闭（max=0）时保留基础排队名额。
        if ticket.is_none() {
            let effective_max_queue = if round_concurrency_busy {
                account_max_queue
            } else {
                account_max_queue.max(crate::server::config::DEFAULT_ACCOUNT_QUEUE_MAX_REQUESTS as usize)
            };
            match account_queue.enqueue(
                telemetry.id(),
                round_busy_accounts.clone(),
                reason,
                effective_max_queue,
            ) {
                Ok(new_ticket) => {
                    ticket = Some(new_ticket);
                    telemetry.note_local_queue_started(reason);
                    // 入队后立即再探一次（此时顶部已 armed notify），彻底消除「查忙 → 释放 → 入队」丢唤醒窗口。
                    transient_busy.clear();
                    round_concurrency_busy = false;
                    round_rpm_busy = false;
                    round_primary_queue_only = false;
                    round_rpm_wait_budget = None;
                    next_rpm_wake = None;
                    round_busy_accounts.clear();
                    continue;
                }
                Err(queued_count) => {
                    if !allow_overflow && round_primary_queue_only {
                        allow_overflow = true;
                        overflow_reason = Some("overflow_queue_full");
                        overflow_waited_ms = 0;
                        transient_busy.clear();
                        round_concurrency_busy = false;
                        round_rpm_busy = false;
                        round_primary_queue_only = false;
                        round_rpm_wait_budget = None;
                        next_rpm_wake = None;
                        round_busy_accounts.clear();
                        continue;
                    }
                    let outcome = if effective_max_queue == 0 {
                        "queue_disabled"
                    } else {
                        "queue_full"
                    };
                    telemetry.note_local_queue_finished(reason, 0, outcome);
                    let mut error = queue_rejected_error(
                        providers,
                        tried.len(),
                        queued_count,
                        effective_max_queue,
                    );
                    if let Some(snapshot) =
                        attach_queue_snapshot(last_snapshot.as_ref(), 0, reason, outcome)
                    {
                        error = error.with_route_snapshot(snapshot);
                    }
                    return Err(error);
                }
            }
        }

        if let Some(t) = ticket.as_ref() {
            t.update(&round_busy_accounts, reason);
        }

        // 兜底 1 秒唤醒（兼顾新启用账号、调大并发/RPM 上限或冷却/熔断到期）；若已知 RPM 释放时刻则精准提前唤醒。
        let fallback_wake = Instant::now() + Duration::from_secs(1);
        let sleep_target = match next_rpm_wake {
            Some(at) => {
                let target = Instant::from_std(at) + Duration::from_millis(5);
                match deadline {
                    Some(d) => target.min(fallback_wake).min(d),
                    None => target.min(fallback_wake),
                }
            }
            None => match deadline {
                Some(d) => fallback_wake.min(d),
                None => fallback_wake,
            },
        };

        let token = telemetry.cancel_token();
        let mut overflow_now = false;
        tokio::select! {
            biased;
            _ = async {
                match token {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(t) = ticket.take() {
                    let waited_ms = t.waited_ms();
                    drop(t);
                    telemetry.note_local_queue_finished(reason, waited_ms, "cancelled");
                } else if let Some(ov_outcome) = overflow_reason {
                    telemetry.note_local_queue_finished(
                        overflow_reason_text(ov_outcome),
                        overflow_waited_ms,
                        "cancelled",
                    );
                }
                return Err(cancellation::cancelled_error());
            }
            _ = shutdown.cancelled() => {
                if let Some(t) = ticket.take() {
                    let waited_ms = t.waited_ms();
                    drop(t);
                    telemetry.note_local_queue_finished(reason, waited_ms, "shutdown");
                } else if let Some(ov_outcome) = overflow_reason {
                    telemetry.note_local_queue_finished(
                        overflow_reason_text(ov_outcome),
                        overflow_waited_ms,
                        "shutdown",
                    );
                }
                return Err(shutting_down_error(last_snapshot.as_ref()));
            }
            _ = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            } => {
                let waited = ticket
                    .take()
                    .map(|t| {
                        let ms = t.waited_ms();
                        drop(t);
                        Duration::from_millis(ms)
                    })
                    .unwrap_or_else(|| wait_started.elapsed());
                if !allow_overflow && round_primary_queue_only {
                    allow_overflow = true;
                    overflow_reason = Some("overflow_timeout");
                    overflow_waited_ms = waited.as_millis() as u64;
                    overflow_now = true;
                } else {
                    let final_waited = waited.max(Duration::from_millis(overflow_waited_ms));
                    telemetry.note_local_queue_finished(reason, final_waited.as_millis() as u64, "timeout");
                    return Err(build_timeout(final_waited));
                }
            }
            _ = async {
                match ticket_notify.as_mut().as_pin_mut() {
                    Some(notified) => notified.await,
                    None => std::future::pending().await,
                }
            } => {},
            _ = tokio::time::sleep_until(sleep_target) => {},
        }

        if overflow_now {
            transient_busy.clear();
            round_concurrency_busy = false;
            round_rpm_busy = false;
            round_primary_queue_only = false;
            round_rpm_wait_budget = None;
            next_rpm_wake = None;
            round_busy_accounts.clear();
            continue;
        }

        transient_busy.clear();
        round_concurrency_busy = false;
        round_rpm_busy = false;
        round_primary_queue_only = false;
        round_rpm_wait_budget = None;
        next_rpm_wake = None;
        round_busy_accounts.clear();
    }
}

fn attach_queue_snapshot(
    base: Option<&Value>,
    waited_ms: u64,
    reason: &str,
    outcome: &str,
) -> Option<Value> {
    let mut snapshot = base.cloned()?;
    if let Some(obj) = snapshot.as_object_mut() {
        if waited_ms > 0 {
            obj.insert("localQueueWaitMs".into(), Value::from(waited_ms));
        }
        if !reason.is_empty() {
            obj.insert("localQueueReason".into(), Value::String(reason.to_string()));
        }
        if !outcome.is_empty() {
            obj.insert("localQueueOutcome".into(), Value::String(outcome.to_string()));
        }
    }
    Some(snapshot)
}

fn queue_rejected_error(
    providers: &[&str],
    tried_count: usize,
    queued_count: usize,
    max_queue: usize,
) -> GatewayError {
    if max_queue == 0 {
        crate::server::logging::log_with_level(
            "[Upstream]",
            &format!(
                "⚠️ 路由内可用账号均忙且已关闭并发排队 (503 account_busy): 提供商=[{}] 已尝试排除={}",
                format_provider_labels(providers),
                tried_count,
            ),
            "warn",
        );
        return GatewayError::with_status(
            503,
            "当前路由内的账号并发已满且已关闭并发排队，请稍后重试",
        )
        .with_code("account_busy")
        .with_reason("account_busy")
        .with_retry_after_seconds(1);
    }
    crate::server::logging::log_with_level(
        "[Upstream]",
        &format!(
            "⚠️ 账号并发排队人数已达上限 (503 account_queue_full): 提供商=[{}] 当前排队={}/{} 已尝试排除={}",
            format_provider_labels(providers),
            queued_count,
            max_queue,
            tried_count,
        ),
        "warn",
    );
    GatewayError::with_status(
        503,
        format!("当前账号并发排队人数已达上限（{max_queue}），请稍后重试"),
    )
    .with_code("account_queue_full")
    .with_reason("account_queue_full")
    .with_retry_after_seconds(2)
}

fn shutting_down_error(snapshot: Option<&Value>) -> GatewayError {
    let mut error = GatewayError::with_status(503, "网关正在重启或停机，排队请求已中止")
        .with_code("gateway_shutting_down")
        .with_reason("gateway_shutting_down")
        .with_retry_after_seconds(3);
    if let Some(snapshot) = snapshot {
        error = error.with_route_snapshot(snapshot.clone());
    }
    error
}

fn queue_wait_reason(waited_concurrency: bool, waited_rpm: bool) -> &'static str {
    match (waited_concurrency, waited_rpm) {
        (true, true) => "本地并发与请求速率（RPM）排队",
        (false, true) => "本地请求速率（RPM）排队",
        _ => "本地并发排队",
    }
}

fn format_provider_labels(providers: &[&str]) -> String {
    providers
        .iter()
        .map(|provider| crate::server::core::providers::label_of(provider))
        .collect::<Vec<_>>()
        .join(", ")
}

fn busy_timeout(
    providers: &[&str],
    tried_count: usize,
    waited: Duration,
    wait_seconds: u64,
) -> GatewayError {
    crate::server::logging::log_with_level(
        "[Upstream]",
        &format!(
            "⚠️ 路由内可用账号均忙，排队超时 (503 account_busy): 提供商=[{}] 已尝试排除={} 等待={}ms 上限={}s",
            format_provider_labels(providers),
            tried_count,
            waited.as_millis(),
            wait_seconds,
        ),
        "warn",
    );
    busy()
}

fn busy() -> GatewayError {
    GatewayError::with_status(503, "当前路由内的账号均忙，排队等待超时，请稍后重试")
        .with_code("account_busy")
        .with_reason("account_busy")
        .with_retry_after_seconds(1)
}

fn rpm_timeout(
    providers: &[&str],
    tried_count: usize,
    waited: Duration,
    wait_seconds: u64,
    retry_after_secs: u64,
) -> GatewayError {
    crate::server::logging::log_with_level(
        "[Upstream]",
        &format!(
            "⚠️ 路由内可用账号均已达本地请求速率上限（RPM），{} (429 account_rate_limited): 提供商=[{}] 已尝试排除={} 等待={}ms 上限={}s",
            if wait_seconds == 0 { "未开启等待直接拒绝" } else { "排队等待超时" },
            format_provider_labels(providers),
            tried_count,
            waited.as_millis(),
            wait_seconds,
        ),
        "warn",
    );
    let message = if wait_seconds == 0 {
        "当前路由内的账号已达本地请求速率上限（RPM），请稍后重试"
    } else {
        "当前路由内的账号已达本地请求速率上限（RPM），排队等待超时，请稍后重试"
    };
    GatewayError::with_status(429, message)
        .with_code("account_rate_limited")
        .with_reason("account_rate_limited")
        .with_retry_after_seconds(retry_after_secs.max(1))
}

pub(super) fn inspect_busy(
    accounts: &[Value],
    counts: &HashMap<String, usize>,
    rpm_snapshot: &HashMap<String, (usize, std::time::Instant)>,
    tried: &[String],
    keys: &rotate::CooldownKeys<'_>,
    now: i64,
    open: &HashSet<String>,
) -> BusySummary {
    let mut found = false;
    let mut summary = BusySummary::default();
    for account in accounts {
        let Some(id) = routing::account_id(account) else {
            continue;
        };
        if account["enabled"] == false
            || account["hasCredentials"] == false
            || account["needsRelogin"] == true
            || tried.contains(&crate::server::core::routing_groups::attempt_key(account))
        {
            continue;
        }
        // 冷却、熔断或无当前模型权限的账号即便并发/速率槽位空着也无法立即转发，
        // 不能算作可用余量，否则整组仅剩满载账号时会误判为未全忙而提前报 429/503。
        if routing::rate_limit_reset_at(account, keys, now) > 0 {
            continue;
        }
        if open.contains(id) {
            continue;
        }
        if crate::server::core::plugin_host::wasm::catalog::route_allowed(
            account,
            &keys.for_account(account),
        ) == Some(false)
        {
            continue;
        }
        let conc_limit = routing::max_concurrent_of(account);
        let conc_busy = conc_limit > 0 && counts.get(id).copied().unwrap_or(0) >= conc_limit as usize;
        let rpm_limit = routing::max_rpm_of(account);
        let rpm_entry = rpm_snapshot.get(id);
        let rpm_busy = rpm_limit > 0 && rpm_entry.is_some_and(|(used, _)| *used >= rpm_limit as usize);
        if !conc_busy && !rpm_busy {
            return BusySummary::default();
        }
        found = true;
        summary.busy_account_ids.insert(id.to_string());
        if conc_busy {
            summary.any_concurrency_busy = true;
        }
        if rpm_busy {
            summary.any_rpm_busy = true;
            summary.max_rpm_wait_seconds = summary
                .max_rpm_wait_seconds
                .max(routing::rpm_wait_seconds_of(account));
            if let Some((_, expire)) = rpm_entry {
                summary.earliest_rpm_release = Some(
                    summary
                        .earliest_rpm_release
                        .map_or(*expire, |prev| prev.min(*expire)),
                );
            }
        }
    }
    summary.all_busy = found;
    summary
}

#[cfg(test)]
#[path = "account_admission_tests.rs"]
mod tests;
