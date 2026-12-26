use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::{
    cancellation, connections::ConnectionGuard, rotate, route_context::RequestRouting,
    usage::RequestTelemetry, RouteTarget, UpstreamService,
};
use crate::server::core::routing;
use crate::server::errors::GatewayError;

/// 全部存活候选都因并发上限或本地 RPM 上限暂时满载时的汇总事实。
#[derive(Clone, Debug, Default)]
pub(super) struct BusySummary {
    pub all_busy: bool,
    pub any_concurrency_busy: bool,
    pub any_rpm_busy: bool,
    pub earliest_rpm_release: Option<std::time::Instant>,
    pub max_rpm_wait_seconds: u64,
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
    let base_conc_wait = crate::server::core::runtime_capacity::limits().queue_wait_seconds;
    let wait_started = Instant::now();
    let mut excluded = tried.to_vec();
    let mut last_snapshot: Option<Value> = None;
    let mut marked_queued_phase = false;
    let mut waited_concurrency = false;
    let mut waited_rpm = false;
    let mut round_concurrency_busy = false;
    let mut round_rpm_busy = false;
    let mut round_rpm_wait_budget: Option<u64> = None;
    let mut next_rpm_wake: Option<std::time::Instant> = None;
    let notify = service.connections().changed_notify();

    loop {
        let wake = notify.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        if telemetry.is_cancelled() {
            return Err(cancellation::cancelled_error());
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
        )
        .await;
        match selected {
            Ok(rotate::SelectOutcome::Target(target))
                if target.account_id.is_none() && excluded.len() > tried.len() => {}
            Ok(rotate::SelectOutcome::Target(mut target)) => {
                if let Some(decision) = &target.decision {
                    last_snapshot = Some(decision.clone());
                }
                let conc_limit = target.account.as_ref().map(routing::max_concurrent_of).unwrap_or(0);
                let rpm_limit = target.account.as_ref().map(routing::max_rpm_of).unwrap_or(0);
                if connection.try_rebind(target.account_id.clone(), conc_limit) {
                    let rpm_result = match target.account_id.as_deref() {
                        Some(id) if rpm_limit > 0 => service.rate_limiter().try_acquire(id, rpm_limit),
                        _ => Ok(()),
                    };
                    match rpm_result {
                        Ok(()) => {
                            if marked_queued_phase {
                                let waited_ms = wait_started.elapsed().as_millis() as u64;
                                let reason = queue_wait_reason(waited_concurrency, waited_rpm);
                                telemetry.note_local_queue_wait(reason, waited_ms);
                                if let Some(decision) =
                                    target.decision.as_mut().and_then(Value::as_object_mut)
                                {
                                    decision.insert("localQueueWaitMs".into(), Value::from(waited_ms));
                                    decision.insert("localQueueReason".into(), Value::String(reason.into()));
                                }
                                crate::server::logging::console_line(
                                    "[Upstream]",
                                    &format!("⏳ {reason}放行（等待 {waited_ms}ms）"),
                                );
                            }
                            return Ok(target);
                        }
                        Err(release_at) => {
                            connection.rebind(None);
                            round_rpm_busy = true;
                            waited_rpm = true;
                            let wait_secs = target
                                .account
                                .as_ref()
                                .map(routing::rpm_wait_seconds_of)
                                .unwrap_or(crate::server::core::account_store::store_crud::DEFAULT_RPM_WAIT_SECONDS);
                            round_rpm_wait_budget =
                                Some(round_rpm_wait_budget.unwrap_or(0).max(wait_secs));
                            next_rpm_wake = Some(next_rpm_wake.map_or(release_at, |prev| prev.min(release_at)));
                            if pinned.is_none() {
                                if let Some(key) = target.attempt_key() {
                                    excluded.push(key);
                                }
                                if excluded.len().saturating_sub(tried.len()) < super::MAX_ROUTE_ATTEMPTS {
                                    continue;
                                }
                            }
                        }
                    }
                } else {
                    round_concurrency_busy = true;
                    waited_concurrency = true;
                    if pinned.is_none() {
                        if let Some(key) = target.attempt_key() {
                            excluded.push(key);
                        }
                        if excluded.len().saturating_sub(tried.len()) < super::MAX_ROUTE_ATTEMPTS {
                            continue;
                        }
                    }
                }
            }
            Ok(rotate::SelectOutcome::Busy { summary, snapshot }) => {
                last_snapshot = Some(snapshot);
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
                if let Some(snapshot) = error.route_snapshot() {
                    last_snapshot = Some(snapshot.clone());
                }
                if excluded.len() <= tried.len() {
                    return Err(error);
                }
            }
        }

        connection.rebind(None);
        let effective_wait_seconds = if round_concurrency_busy {
            base_conc_wait.max(round_rpm_wait_budget.unwrap_or(0))
        } else if round_rpm_busy {
            round_rpm_wait_budget
                .unwrap_or(crate::server::core::account_store::store_crud::DEFAULT_RPM_WAIT_SECONDS)
        } else {
            base_conc_wait
        };
        let deadline = wait_started + Duration::from_secs(effective_wait_seconds);

        let timed_out = || {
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
                    wait_started.elapsed(),
                    effective_wait_seconds,
                    retry_after,
                )
            } else {
                busy_timeout(providers, tried.len(), wait_started.elapsed(), effective_wait_seconds)
            };
            if let Some(snapshot) = &last_snapshot {
                error = error.with_route_snapshot(snapshot.clone());
            }
            error
        };

        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        if !marked_queued_phase {
            marked_queued_phase = true;
            telemetry.note_phase(super::usage::LogPhase::Queued);
        }

        // 兜底 1 秒唤醒（兼顾冷却/熔断到期或用户调大 RPM 上限）；若已知 RPM 释放时刻则精准提前唤醒。
        let fallback_wake = Instant::now() + Duration::from_secs(1);
        let sleep_target = match next_rpm_wake {
            Some(at) => {
                let target = Instant::from_std(at) + Duration::from_millis(5);
                target.min(fallback_wake).min(deadline)
            }
            None => fallback_wake.min(deadline),
        };

        let token = telemetry.cancel_token();
        tokio::select! {
            biased;
            _ = async {
                match token {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            } => {
                return Err(cancellation::cancelled_error());
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Err(timed_out());
            }
            _ = &mut wake => {},
            _ = tokio::time::sleep_until(sleep_target) => {},
        }

        excluded.clear();
        excluded.extend_from_slice(tried);
        round_concurrency_busy = false;
        round_rpm_busy = false;
        round_rpm_wait_budget = None;
        next_rpm_wake = None;
    }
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cooling_account_does_not_count_as_spare_capacity() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = HashMap::from([("busy".to_string(), 1usize)]);
        let rpm = HashMap::new();
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "cool", "enabled": true, "hasCredentials": true, "maxConcurrent": 1,
                "routingCooldowns": {"@account": {"resetAt": now + 15_000}}}),
        ];
        let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
        assert!(summary.all_busy);
        assert!(summary.any_concurrency_busy);
        assert!(!summary.any_rpm_busy);
    }

    #[test]
    fn breaker_account_does_not_count_as_spare_capacity() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = HashMap::from([("busy".to_string(), 1usize)]);
        let rpm = HashMap::new();
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "broken", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        ];
        let open = HashSet::from(["broken".to_string()]);
        let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &open);
        assert!(summary.all_busy);
        assert!(summary.any_concurrency_busy);
    }

    #[test]
    fn account_with_free_slot_is_not_busy() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = HashMap::from([("busy".to_string(), 1usize)]);
        let rpm = HashMap::new();
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "free", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        ];
        let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
        assert!(!summary.all_busy);
    }

    #[test]
    fn rpm_limited_account_reports_earliest_release_and_wait_budget() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = HashMap::new();
        let t1 = std::time::Instant::now() + Duration::from_secs(20);
        let t2 = std::time::Instant::now() + Duration::from_secs(5);
        let rpm = HashMap::from([("a".to_string(), (2usize, t1)), ("b".to_string(), (1usize, t2))]);
        let accounts = vec![
            json!({"id": "a", "enabled": true, "hasCredentials": true, "maxRpm": 2, "rpmWaitSeconds": 30}),
            json!({"id": "b", "enabled": true, "hasCredentials": true, "maxRpm": 1, "rpmWaitSeconds": 45}),
        ];
        let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
        assert!(summary.all_busy);
        assert!(!summary.any_concurrency_busy);
        assert!(summary.any_rpm_busy);
        assert_eq!(summary.max_rpm_wait_seconds, 45);
        assert_eq!(summary.earliest_rpm_release, Some(t2));
    }

    #[test]
    fn rpm_limited_with_another_free_account_is_not_all_busy() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = HashMap::new();
        let t1 = std::time::Instant::now() + Duration::from_secs(10);
        let rpm = HashMap::from([("a".to_string(), (2usize, t1))]);
        let accounts = vec![
            json!({"id": "a", "enabled": true, "hasCredentials": true, "maxRpm": 2, "rpmWaitSeconds": 30}),
            json!({"id": "b", "enabled": true, "hasCredentials": true, "maxRpm": 2, "rpmWaitSeconds": 30}),
        ];
        let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
        assert!(!summary.all_busy);
    }

    fn test_service_with_window(
        name: &str,
        window: Duration,
    ) -> (
        crate::server::db::test_temp::TempDb,
        UpstreamService,
    ) {
        let (db, guard) = crate::server::db::test_temp::TempDb::open(name);
        let store = crate::server::core::account_store::AccountStore::with_db(Some(db));
        let auth = crate::server::core::auth::AuthService::new(store.clone());
        let service = UpstreamService::new(store, auth)
            .with_rate_limiter(super::super::rate_limiter::AccountRateLimiter::with_window(window));
        (guard, service)
    }

    const TEST_CUSTOM_PROVIDER: &str = "custom-rpm-test";

    fn add_rpm_account(
        service: &UpstreamService,
        uid: &str,
        max_rpm: u64,
        wait_secs: u64,
    ) -> String {
        let created = service
            .store
            .add_custom_account(
                TEST_CUSTOM_PROVIDER,
                &json!({ "noAuth": true }),
                Some(uid),
            )
            .expect("测试账号创建失败");
        let id = created.account["id"].as_str().expect("账号应带 id").to_string();
        service
            .store
            .update_account(&id, &json!({ "maxRpm": max_rpm, "rpmWaitSeconds": wait_secs }))
            .expect("更新 RPM 设置失败");
        id
    }

    #[test]
    fn rpm_wait_queues_until_window_releases_and_records_notice() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::rpm_wait_queues_until_window_releases_and_records_notice"
            ),
            || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-wait-queue", Duration::from_millis(120));
                let acc_id = add_rpm_account(&service, "rpm-wait-1", 2, 5);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                for _ in 0..2 {
                    let mut conn = ConnectionGuard::new(service.connections());
                    let tel = Arc::new(RequestTelemetry::new());
                    let target = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn, &tel)
                        .await
                        .expect("前 2 次请求应立即放行");
                    assert_eq!(target.account_id.as_deref(), Some(acc_id.as_str()));
                }

                // 第 3 次请求应排队等待滑窗释放，随后成功放行并记录排队耗时
                let started = std::time::Instant::now();
                let mut conn = ConnectionGuard::new(service.connections());
                let tel = Arc::new(RequestTelemetry::new());
                let target = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn, &tel)
                    .await
                    .expect("滑窗释放后第 3 次请求应排队成功");
                let elapsed = started.elapsed();
                assert_eq!(target.account_id.as_deref(), Some(acc_id.as_str()));
                assert!(elapsed >= Duration::from_millis(90), "应实际等待滑窗释放，实际耗时={elapsed:?}");
                let wait_ms = target
                    .decision
                    .as_ref()
                    .and_then(|d| d.get("localQueueWaitMs"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                assert!(wait_ms > 0, "路由决策快照应记录本地排队耗时");
                let notice = tel.take_pending_queue_notice().unwrap_or_default();
                assert!(notice.contains("RPM"), "尝试提示应说明本地 RPM 排队，实际：{notice}");
            });
        });
    }

    #[test]
    fn rpm_zero_wait_rejects_immediately_with_429_without_cooling_down() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::rpm_zero_wait_rejects_immediately_with_429_without_cooling_down"
            ),
            || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-zero-wait", Duration::from_secs(30));
                let acc_id = add_rpm_account(&service, "rpm-zero-1", 1, 0);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应立即放行");
                drop(conn1);

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let tel2 = Arc::new(RequestTelemetry::new());
                let err = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .err()
                    .expect("wait=0 时超速应立即返回 429");
                assert_eq!(err.status_code, 429);
                assert_eq!(err.code.as_deref(), Some("account_rate_limited"));
                assert!(started.elapsed() < Duration::from_millis(500), "wait=0 不应阻塞等待");
                // 本地限速绝不能写入账号冷却
                let saved = service.store.route_account(&acc_id).expect("账号应存在");
                assert!(saved.get("rateLimits").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
                assert!(saved.get("routingCooldowns").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
            });
        });
    }

    #[test]
    fn rpm_switches_to_spare_account_before_queuing() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::rpm_switches_to_spare_account_before_queuing"
            ),
            || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-multi-switch", Duration::from_secs(30));
                let acc_a = add_rpm_account(&service, "rpm-a", 1, 5);
                let acc_b = add_rpm_account(&service, "rpm-b", 1, 5);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                let t1 = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应选中账号 A");
                assert_eq!(t1.account_id.as_deref(), Some(acc_a.as_str()));

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let tel2 = Arc::new(RequestTelemetry::new());
                let t2 = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .expect("A 满额后第 2 次应立即切换到有配额的 B");
                assert_eq!(t2.account_id.as_deref(), Some(acc_b.as_str()));
                assert!(started.elapsed() < Duration::from_millis(500), "有空闲账号时不应排队等待");
            });
        });
    }

    #[test]
    fn rpm_queue_cancellation_exits_promptly_without_consuming_quota() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::rpm_queue_cancellation_exits_promptly_without_consuming_quota"
            ),
            || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-cancel", Duration::from_secs(10));
                let acc_id = add_rpm_account(&service, "rpm-cancel-1", 1, 10);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应放行");
                drop(conn1);

                let tel2 = Arc::new(RequestTelemetry::new());
                let cancel = Arc::new(cancellation::CancelToken::new());
                tel2.set_cancel_token(cancel.clone());
                let cancel_trigger = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    cancel_trigger.cancel();
                });

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let err = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .err()
                    .expect("排队中被取消应返回取消错误");
                assert_eq!(err.status_code, cancellation::MANUAL_TERMINATED_STATUS as i32);
                assert_eq!(err.message, cancellation::MANUAL_TERMINATED);
                assert!(started.elapsed() < Duration::from_secs(1), "取消后应立即退出排队");
                assert_eq!(service.rate_limiter().used_snapshot().get(&acc_id).copied(), Some(1));
            });
        });
    }

    #[test]
    fn rpm_wait_timeout_returns_429_with_retry_after_without_cooling_down() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::rpm_wait_timeout_returns_429_with_retry_after_without_cooling_down"
            ),
            || {
                crate::test_support::runtime().block_on(async {
                    let (_guard, service) =
                        test_service_with_window("rpm-wait-timeout", Duration::from_secs(30));
                    let acc_id = add_rpm_account(&service, "rpm-timeout-1", 1, 1);
                    let providers = [TEST_CUSTOM_PROVIDER];
                    let keys = rotate::CooldownKeys::new("test-model");
                    let routing_ctx = RequestRouting::capture_request(
                        "test-model",
                        &service.store,
                        &json!({}),
                        None,
                        true,
                    )
                    .expect("构造路由上下文失败");

                    let mut conn1 = ConnectionGuard::new(service.connections());
                    let tel1 = Arc::new(RequestTelemetry::new());
                    select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                        .await
                        .expect("第 1 次应立即放行");
                    drop(conn1);

                    let started = std::time::Instant::now();
                    let mut conn2 = ConnectionGuard::new(service.connections());
                    let tel2 = Arc::new(RequestTelemetry::new());
                    let err = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                        .await
                        .err()
                        .expect("超过最长等待时间后应返回 429");
                    let elapsed = started.elapsed();
                    assert_eq!(err.status_code, 429);
                    assert_eq!(err.code.as_deref(), Some("account_rate_limited"));
                    assert!(err.retry_after_secs.unwrap_or(0) >= 1, "应附带 Retry-After");
                    assert!(elapsed >= Duration::from_millis(900), "应实际等待约 1s，实际={elapsed:?}");
                    assert!(elapsed < Duration::from_secs(3), "不应超过等待上限太久，实际={elapsed:?}");
                    let saved = service.store.route_account(&acc_id).expect("账号应存在");
                    assert!(saved.get("rateLimits").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
                    assert!(saved.get("routingCooldowns").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
                });
            },
        );
    }
}
