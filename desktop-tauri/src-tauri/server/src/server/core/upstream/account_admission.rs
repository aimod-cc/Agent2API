use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::{cancellation, connections::ConnectionGuard, rotate, route_context::RequestRouting,
    usage::RequestTelemetry, RouteTarget, UpstreamService};
use crate::server::errors::GatewayError;

pub(super) async fn select(service: &UpstreamService, providers: &[&str], keys: &rotate::CooldownKeys<'_>,
    tried: &[String], pinned: Option<&str>, conversation: &str, routing: &RequestRouting,
    connection: &mut ConnectionGuard, telemetry: &Arc<RequestTelemetry>,
) -> Result<RouteTarget, GatewayError> {
    let wait_seconds = crate::server::core::runtime_capacity::limits().queue_wait_seconds;
    let wait_started = Instant::now();
    let deadline = wait_started + Duration::from_secs(wait_seconds);
    let mut excluded = tried.to_vec();
    let mut last_snapshot: Option<Value> = None;
    let notify = service.connections().changed_notify();
    loop {
        let wake = notify.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        if telemetry.is_cancelled() { return Err(cancellation::cancelled_error()); }
        let selected = rotate::select_target_account(service, providers, keys, &excluded, pinned, conversation, routing).await;
        match selected {
            Ok(target) if target.account_id.is_none() && excluded.len() > tried.len() => {},
            Ok(target) => {
                if let Some(decision) = &target.decision {
                    last_snapshot = Some(decision.clone());
                }
                let limit = target.account.as_ref().map(crate::server::core::routing::max_concurrent_of).unwrap_or(0);
                if connection.try_rebind(target.account_id.clone(), limit) { return Ok(target); }
                if pinned.is_none() {
                    if let Some(key) = target.attempt_key() { excluded.push(key); }
                    if excluded.len().saturating_sub(tried.len()) < super::MAX_ROUTE_ATTEMPTS { continue; }
                }
            }
            Err(error) => {
                if let Some(snapshot) = error.route_snapshot() {
                    last_snapshot = Some(snapshot.clone());
                }
                if !(error.code.as_deref() == Some("account_busy") || excluded.len() > tried.len()) {
                    return Err(error);
                }
            }
        }
        connection.rebind(None);
        let timed_out = || {
            let mut error = busy_timeout(providers, tried.len(), wait_started.elapsed(), wait_seconds);
            if let Some(snapshot) = &last_snapshot {
                error = error.with_route_snapshot(snapshot.clone());
            }
            error
        };
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let token = telemetry.cancel_token();
        tokio::select! {
            biased;
            _ = async { match token { Some(token) => token.cancelled().await, None => std::future::pending().await } } => {
                return Err(cancellation::cancelled_error());
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Err(timed_out());
            }
            _ = &mut wake => {},
            // 槽位释放会通过 Notify 即时唤醒；兜底轮询放宽到 1 秒，减少高并发排队空转，同时兼顾冷却/熔断到期。
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
        }
        excluded.clear();
        excluded.extend_from_slice(tried);
    }
}

fn busy_timeout(providers: &[&str], tried_count: usize, waited: Duration, wait_seconds: u64) -> GatewayError {
    crate::server::logging::log_with_level(
        "[Upstream]",
        &format!(
            "⚠️ 路由内可用账号均忙，排队超时 (503 account_busy): 提供商=[{}] 已尝试排除={} 等待={}ms 上限={}s",
            providers.join(","),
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
        .with_code("account_busy").with_reason("account_busy").with_retry_after_seconds(1)
}

pub(super) fn all_busy(
    accounts: &[Value],
    counts: &std::collections::HashMap<String, usize>,
    tried: &[String],
    keys: &rotate::CooldownKeys<'_>,
    now: i64,
    open: &std::collections::HashSet<String>,
) -> bool {
    let mut found = false;
    for account in accounts {
        let Some(id) = crate::server::core::routing::account_id(account) else { continue; };
        if account["enabled"] == false || account["hasCredentials"] == false
            || tried.contains(&crate::server::core::routing_groups::attempt_key(account)) { continue; }
        // 冷却、熔断或无当前模型权限的账号即便并发槽位空着也无法立即转发，
        // 不能算作可用并发余量，否则整组仅剩并发满账号时会误判为未全忙而提前报 429/503。
        if crate::server::core::routing::rate_limit_reset_at(account, keys, now) > 0 { continue; }
        if open.contains(id) { continue; }
        if crate::server::core::plugin_host::wasm::catalog::route_allowed(account, &keys.for_account(account)) == Some(false) {
            continue;
        }
        let limit = crate::server::core::routing::max_concurrent_of(account);
        if limit == 0 || counts.get(id).copied().unwrap_or(0) < limit as usize { return false; }
        found = true;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cooling_account_does_not_count_as_spare_capacity() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = std::collections::HashMap::from([("busy".to_string(), 1usize)]);
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "cool", "enabled": true, "hasCredentials": true, "maxConcurrent": 1,
                "routingCooldowns": {"@account": {"resetAt": now + 15_000}}}),
        ];
        assert!(all_busy(&accounts, &counts, &[], &keys, now, &Default::default()));
    }

    #[test]
    fn breaker_account_does_not_count_as_spare_capacity() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = std::collections::HashMap::from([("busy".to_string(), 1usize)]);
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "broken", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        ];
        let open = std::collections::HashSet::from(["broken".to_string()]);
        assert!(all_busy(&accounts, &counts, &[], &keys, now, &open));
    }

    #[test]
    fn account_with_free_slot_is_not_busy() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let counts = std::collections::HashMap::from([("busy".to_string(), 1usize)]);
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "free", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        ];
        assert!(!all_busy(&accounts, &counts, &[], &keys, now, &Default::default()));
    }
}
