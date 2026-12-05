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
    // 最后一轮选路拿到的决策快照：排队超时也要把「当时谁可试、谁被什么挡住」
    // 带回转发层落库，否则请求日志里只剩一句「账号均忙」，看不出是并发满还是
    // 冷却/熔断/模型权限把它挡掉的。
    let mut last_snapshot: Option<Value> = None;
    // 选路层已经把「并发已满」的账号排在队尾、不再当作可直接发送的目标：
    // 只要还有空位，一次排序就会挑到它；`try_rebind` 只在「挑中后瞬间被别的
    // 请求抢走」时失败，此时排除该号继续找下一个空位，直到候选池真的全满。
    // 上限沿用路由总尝试数，防止极端竞争下无限重排。
    const MAX_IMMEDIATE_REBINDS: usize = super::MAX_ROUTE_ATTEMPTS;
    let mut immediate_rebinds = 0usize;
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
                if let Some(decision) = &target.decision { last_snapshot = Some(decision.clone()); }
                let limit = target.account.as_ref().map(crate::server::core::routing::max_concurrent_of).unwrap_or(0);
                if connection.try_rebind(target.account_id.clone(), limit) { return Ok(target); }
                if pinned.is_none() {
                    if let Some(key) = target.attempt_key() { excluded.push(key); }
                    immediate_rebinds += 1;
                    if immediate_rebinds <= MAX_IMMEDIATE_REBINDS
                        && excluded.len().saturating_sub(tried.len()) < super::MAX_ROUTE_ATTEMPTS {
                        continue;
                    }
                }
            }
            Err(error) => {
                if let Some(snapshot) = error.route_snapshot() { last_snapshot = Some(snapshot.clone()); }
                if !(error.code.as_deref() == Some("account_busy") || excluded.len() > tried.len()) {
                    return Err(error);
                }
            }
        }
        connection.rebind(None);
        let timed_out = || {
            let mut error = busy_timeout(providers, tried.len(), wait_started.elapsed(), wait_seconds);
            if let Some(snapshot) = &last_snapshot { error = error.with_route_snapshot(snapshot.clone()); }
            error
        };
        if Instant::now() >= deadline { return Err(timed_out()); }
        let token = telemetry.cancel_token();
        // 兜底轮询用 3s：容量释放/新增都会 `Notify` 唤醒，所以正常情况槽位一空
        // 就立刻重排；3s 只覆盖「通知恰好 miss」的窗口，避免账号饱和时把每条
        // 排队请求变成高频重排。总时限仍由 `queue_wait_seconds` 控制，
        // 超过后才返回 503 account_busy。
        let fallback_poll = Duration::from_secs(3);
        tokio::select! {
            biased;
            _ = async { match token { Some(token) => token.cancelled().await, None => std::future::pending().await } } => {
                return Err(cancellation::cancelled_error());
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Err(timed_out());
            }
            _ = &mut wake => {},
            _ = tokio::time::sleep(fallback_poll) => {},
        }
        excluded.clear();
        excluded.extend_from_slice(tried);
        immediate_rebinds = 0;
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
        // 冷却中的账号不是「还有空位可用」，而是「暂时不可用」：它即使并发槽位空着，
        // 本轮也发不出去。把它当成空闲会让 `all_busy` 误判为「没全忙」，
        // 随后 `rotate` 把它的恢复时刻当成整条路由的冷却直接 429 ——
        // 明明其它账号只是并发满、排一会儿就能上，请求却被提前掐死。
        if crate::server::core::routing::rate_limit_reset_at(account, keys, now) > 0 {
            continue;
        }
        // 熔断同冷却：账号虽然并发槽位空着，但选路会把它挡在候选之外。若把
        // 它算成空闲，整组只剩「并发满」时 `all_busy` 会返回 false，请求直接
        // 503，而不是进准入队列等槽位。
        if open.contains(id) {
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
        let mut counts = std::collections::HashMap::new();
        counts.insert("busy".to_string(), 1usize);
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "cool", "enabled": true, "hasCredentials": true, "maxConcurrent": 1,
                   "routingCooldowns": {"@account": {"resetAt": now + 15_000}}}),
        ];
        // busy 已满、cool 冷却中：整组没有能立刻发的账号，应进入排队而不是
        // 因为 cool 的并发槽位空着就把它当成可用、随后报整条路由冷却。
        assert!(all_busy(&accounts, &counts, &[], &keys, now, &Default::default()));
    }

    #[test]
    fn breaker_account_does_not_count_as_spare_capacity() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let mut counts = std::collections::HashMap::new();
        counts.insert("busy".to_string(), 1usize);
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "broken", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        ];
        let open = std::collections::HashSet::from(["broken".to_string()]);
        // broken 熔断中、busy 并发满：没有能立刻发的账号，应排队等槽位。
        assert!(all_busy(&accounts, &counts, &[], &keys, now, &open));
    }

    #[test]
    fn account_with_free_slot_is_not_busy() {
        let now = 1_000_000_i64;
        let keys = rotate::CooldownKeys::new("m");
        let mut counts = std::collections::HashMap::new();
        counts.insert("busy".to_string(), 1usize);
        let accounts = vec![
            json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
            json!({"id": "free", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        ];
        assert!(!all_busy(&accounts, &counts, &[], &keys, now, &Default::default()));
    }
}
