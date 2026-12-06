//! 自动余额查询的活跃度分级（热/冷队列）与同出口代理防风控错峰。
//!
//! 解决 Issue #791 反馈的两个高频探测问题：
//! 1. 刚发生模型调用的账号存在未核对的新消耗，应尽快（冷却 60 秒后）定向补查一次，
//!    确保余额限制器准确；调用后长期无新调用的空闲账号（以及已禁用账号）自动降频
//!    进入长间隔队列，避免无意义轮询。
//! 2. 同一提供商下多个账号共用直连或同一代理节点时，后台自动查询按出口串行错峰
//!    （同出口每轮最多发起 1 条且间隔 ≥ 20 秒），并延长空闲期探测周期，降低风控风险。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

/// 认为账号处于「近期活跃」的时间窗口（30 分钟内有过模型调用）。
const ACTIVE_WINDOW_MS: i64 = 30 * 60 * 1000;
/// 活跃调用后定向补查的最小间隔（秒）：与旧版默认 60 秒对齐，兼顾限制器时效与防高频。
const ACTIVE_RECHECK_SECONDS: i64 = 60;
/// 模型调用结束后等待上游账单落账的最短缓冲（10 秒）。
const ACTIVE_SETTLE_MS: i64 = 10_000;
/// 长期无调用的空闲启用账号最短刷新间隔（30 分钟）。
const IDLE_MIN_INTERVAL_SECONDS: i64 = 1800;
/// 多账号共用同一代理或直连出口时，空闲账号的最短刷新间隔（60 分钟）。
const SHARED_EGRESS_IDLE_MIN_SECONDS: i64 = 3600;
/// 已禁用账号的最短刷新间隔（60 分钟）。
const DISABLED_MIN_INTERVAL_SECONDS: i64 = 3600;
/// 同提供商同出口多账号后台自动探测的最小错峰间隔（20 秒）。
const SHARED_EGRESS_STAGGER_MS: i64 = 20_000;

#[derive(Default)]
struct ScheduleState {
    /// 账号 ID → 最近一次模型请求完成时间戳（ms）
    last_call_ms: HashMap<String, i64>,
    /// (provider, egress_key) → 最近一次后台自动探测派发时间戳（ms）
    last_egress_dispatch_ms: HashMap<(String, String), i64>,
}

fn state() -> &'static Mutex<ScheduleState> {
    static STATE: OnceLock<Mutex<ScheduleState>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

/// 记录某账号刚完成了一次上游模型调用，唤醒其进入活跃核对队列。
pub(crate) fn note_account_activity(account_id: &str, now_ms: i64) {
    let id = account_id.trim();
    if id.is_empty() || now_ms <= 0 {
        return;
    }
    let mut guard = state().lock().unwrap_or_else(|error| error.into_inner());
    let entry = guard.last_call_ms.entry(id.to_string()).or_insert(now_ms);
    if now_ms > *entry {
        *entry = now_ms;
    }
}

/// 生成用于防风控分组的出口标识（同一提供商下相同出口视为共享 IP 风险组）。
fn egress_identity(account: &Value) -> String {
    let Some(proxy) = account.get("proxy").and_then(Value::as_object) else {
        return "direct".to_string();
    };
    let source = proxy
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    match source {
        "" | "direct" | "none" => "direct".to_string(),
        "system" => "system".to_string(),
        "clash" => {
            let uid = proxy.get("listenerUid").and_then(Value::as_str).unwrap_or("");
            if uid.is_empty() {
                "clash:default".to_string()
            } else {
                format!("clash:{uid}")
            }
        }
        "pool" => {
            let pid = proxy.get("proxyId").and_then(Value::as_str).unwrap_or("");
            if pid.is_empty() {
                "pool:default".to_string()
            } else {
                format!("pool:{pid}")
            }
        }
        "rotate" => {
            let mut ids: Vec<&str> = proxy
                .get("proxyIds")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            ids.sort_unstable();
            format!("rotate:{}", ids.join(","))
        }
        "custom" => {
            let protocol = proxy.get("protocol").and_then(Value::as_str).unwrap_or("http");
            let host = proxy.get("host").and_then(Value::as_str).unwrap_or("");
            let port = proxy.get("port").and_then(Value::as_u64).unwrap_or(0);
            format!("custom:{protocol}://{host}:{port}")
        }
        other => format!("other:{other}"),
    }
}

fn provider_of(account: &Value) -> String {
    account
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(crate::server::core::providers::DEFAULT_PROVIDER_ID)
        .to_string()
}

/// 计算单账号本轮后台自动查询的生效到期时刻与优先级（越小越优先）。
///
/// 返回 `(due_at_ms, priority)`：
/// - priority 0：启用账号在最近一次余额查询后发生了新的模型调用（急需核对消耗）
/// - priority 1：从未查过余额的新账号（首查）
/// - priority 2：常规活跃或空闲到期账号
pub(super) fn effective_due_at(
    enabled: bool,
    configured_interval_secs: i64,
    last_attempt_at: i64,
    last_call_at: Option<i64>,
    shared_egress_count: usize,
    now_ms: i64,
) -> (i64, u8) {
    if last_attempt_at <= 0 {
        return (0, 1);
    }
    if !enabled {
        let interval = configured_interval_secs.max(DISABLED_MIN_INTERVAL_SECONDS);
        return (last_attempt_at.saturating_add(interval.saturating_mul(1000)), 2);
    }

    let recent_call = last_call_at.filter(|ts| *ts > 0 && now_ms.saturating_sub(*ts) <= ACTIVE_WINDOW_MS);
    if let Some(call_ts) = recent_call {
        if call_ts > last_attempt_at {
            // 上次查余额之后产生了真实模型调用：满足短冷却与上游落账缓冲即补查一次。
            let fast_secs = configured_interval_secs.min(ACTIVE_RECHECK_SECONDS).max(30);
            let after_attempt = last_attempt_at.saturating_add(fast_secs.saturating_mul(1000));
            let after_call = call_ts.saturating_add(ACTIVE_SETTLE_MS);
            return (after_attempt.max(after_call), 0);
        }
        // 近期活跃且已核对过最近一次调用：按配置间隔（默认 10 分钟）常规巡检。
        return (
            last_attempt_at.saturating_add(configured_interval_secs.saturating_mul(1000)),
            2,
        );
    }

    // 长期无模型调用：纳入长间隔刷新队列；若多账号共享同一出口则进一步降低频次防风控。
    let idle_floor = if shared_egress_count >= 2 {
        SHARED_EGRESS_IDLE_MIN_SECONDS
    } else {
        IDLE_MIN_INTERVAL_SECONDS
    };
    let interval = configured_interval_secs.max(idle_floor);
    (last_attempt_at.saturating_add(interval.saturating_mul(1000)), 2)
}

/// 从候选列表中挑出本轮真正到期、且满足同出口错峰约束的账号集合。
pub(super) fn select_due(candidates: Vec<(Value, i64, i64)>, now_ms: i64) -> Vec<Value> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut egress_counts: HashMap<(String, String), usize> = HashMap::new();
    let keyed: Vec<(Value, i64, i64, (String, String))> = candidates
        .into_iter()
        .map(|(account, interval, last_attempt)| {
            let key = (provider_of(&account), egress_identity(&account));
            *egress_counts.entry(key.clone()).or_default() += 1;
            (account, interval, last_attempt, key)
        })
        .collect();

    let mut guard = state().lock().unwrap_or_else(|error| error.into_inner());
    let mut ready: Vec<(u8, i64, (String, String), usize, Value)> = Vec::new();
    for (account, configured_interval, last_attempt_at, egress_key) in keyed {
        let Some(id) = account.get("id").and_then(Value::as_str) else {
            continue;
        };
        let enabled = !matches!(account.get("enabled"), Some(Value::Bool(false)));
        let last_call_at = guard.last_call_ms.get(id).copied();
        let shared_count = egress_counts.get(&egress_key).copied().unwrap_or(1);
        let (due_at, priority) = effective_due_at(
            enabled,
            configured_interval,
            last_attempt_at,
            last_call_at,
            shared_count,
            now_ms,
        );
        if due_at <= now_ms {
            ready.push((priority, due_at, egress_key, shared_count, account));
        }
    }

    if ready.is_empty() {
        return Vec::new();
    }
    // 刚调用过的账号优先，其次按最久未刷顺序排队。
    ready.sort_by_key(|(priority, due_at, _, _, _)| (*priority, *due_at));

    let mut picked = Vec::new();
    for (_, _, egress_key, shared_count, account) in ready {
        if shared_count >= 2 {
            if let Some(last_dispatch) = guard.last_egress_dispatch_ms.get(&egress_key) {
                if now_ms.saturating_sub(*last_dispatch) < SHARED_EGRESS_STAGGER_MS {
                    continue;
                }
            }
            guard.last_egress_dispatch_ms.insert(egress_key, now_ms);
        }
        picked.push(account);
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn idle_and_disabled_accounts_enter_long_interval_queue() {
        let now = 10_000_000i64;
        let last_attempt = now - 600_000; // 10 分钟前

        // 活跃且已核对过：按 10 分钟默认配置到期
        let (due_active, prio_active) =
            effective_due_at(true, 600, last_attempt, Some(last_attempt - 5_000), 1, now);
        assert!(due_active <= now);
        assert_eq!(prio_active, 2);

        // 长期未调用（空闲，独享出口）：至少等 30 分钟
        let (due_idle, _) = effective_due_at(true, 600, last_attempt, None, 1, now);
        assert_eq!(due_idle, last_attempt + IDLE_MIN_INTERVAL_SECONDS * 1000);
        assert!(due_idle > now);

        // 长期未调用且多账号共用同一代理/直连：至少等 60 分钟
        let (due_shared_idle, _) = effective_due_at(true, 600, last_attempt, None, 3, now);
        assert_eq!(due_shared_idle, last_attempt + SHARED_EGRESS_IDLE_MIN_SECONDS * 1000);

        // 已禁用账号：至少等 60 分钟
        let (due_disabled, _) = effective_due_at(false, 600, last_attempt, Some(now - 20_000), 1, now);
        assert_eq!(due_disabled, last_attempt + DISABLED_MIN_INTERVAL_SECONDS * 1000);
    }

    #[test]
    fn recent_model_call_promotes_account_for_fast_recheck() {
        let now = 20_000_000i64;
        let last_attempt = now - 90_000; // 90 秒前查过
        let call_ts = now - 15_000; // 15 秒前发生过真实调用

        let (due, prio) = effective_due_at(true, 600, last_attempt, Some(call_ts), 3, now);
        assert_eq!(prio, 0);
        assert!(due <= now);

        // 如果刚调用完 3 秒，需等待 10 秒落账缓冲，不会立即打上游
        let (due_too_soon, prio_soon) =
            effective_due_at(true, 600, last_attempt, Some(now - 3_000), 3, now);
        assert_eq!(prio_soon, 0);
        assert_eq!(due_too_soon, now + 7_000);
    }

    #[test]
    fn shared_egress_accounts_are_staggered_while_distinct_proxies_run_in_parallel() {
        let now = 30_000_000i64;
        let old = now - 7_200_000; // 2 小时前
        let a1 = json!({ "id": "glm-stagger-1", "provider": "chatglm-test-stagger", "enabled": true });
        let a2 = json!({ "id": "glm-stagger-2", "provider": "chatglm-test-stagger", "enabled": true });
        let b1 = json!({
            "id": "glm-stagger-3",
            "provider": "chatglm-test-stagger",
            "enabled": true,
            "proxy": { "source": "pool", "proxyId": "node-hk" }
        });

        let first = select_due(vec![(a1.clone(), 600, old), (a2.clone(), 600, old), (b1, 600, old)], now);
        let first_ids: Vec<&str> = first.iter().filter_map(|v| v["id"].as_str()).collect();
        // 同直连的 a1 / a2 本轮只派发 1 个，独立代理的 b1 不受影响同时派发
        assert_eq!(first_ids.len(), 2);
        assert!(first_ids.contains(&"glm-stagger-3"));
        assert!(first_ids.contains(&"glm-stagger-1") ^ first_ids.contains(&"glm-stagger-2"));

        // 10 秒后仍在 20 秒错峰期内，第二个直连账号暂不派发
        let too_soon = select_due(vec![(a1.clone(), 600, now), (a2.clone(), 600, old)], now + 10_000);
        assert!(too_soon.is_empty());

        // 25 秒后超过错峰窗口，第二个直连账号顺利派发
        let second = select_due(vec![(a1, 600, now), (a2, 600, old)], now + 25_000);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["id"], "glm-stagger-2");
    }
}
