//! 自动余额查询的活跃度分级（热/冷队列）与同出口代理防风控错峰。
//!
//! 解决 Issue #791 反馈的两个高频探测问题，并通过 `config::usage_schedule_settings()`
//! 将四组策略参数全部开放为可配置项：
//! 1. 刚发生模型调用的账号存在未核对的新消耗，开启「调用后快速补查」时会按较短冷却
//!    （默认 60 秒 + 10 秒落账缓冲）定向补查一次；
//! 2. 长期无新调用的空闲账号开启「空闲自动降频」后进入长间隔队列（默认 10 分钟，
//!    同出口多账号默认 15 分钟）；已禁用账号支持按最低间隔降频（默认 20 分钟）/ 跟随账号间隔 / 跳过自动查询；
//! 3. 同一提供商下多个账号共用直连或同一代理节点时，开启「同出口错峰」后按出口串行错峰
//!    （默认间隔 ≥ 10 秒）；
//! 4. 单账号将 `usageQuery.scheduleMode` 设为 `"fixed"` 时，跳过全部全局补查、降频与错峰规则，
//!    严格按账号自身配置的间隔定时查询。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use crate::server::config::{
    usage_schedule_settings, DisabledAccountScheduleMode, UsageScheduleSettings,
};
use crate::server::core::usage_records::{
    query_schedule_mode_of, UsageScheduleMode, MIN_QUERY_INTERVAL_SECONDS,
};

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
/// 返回 `Option<(due_at_ms, priority)>`（`None` 表示跳过本轮自动查询）：
/// - priority 0：启用账号在最近一次余额查询后发生了新的模型调用（急需核对消耗）
/// - priority 1：从未查过余额的新账号（首查）
/// - priority 2：常规活跃、固定间隔或空闲到期账号
pub(super) fn effective_due_at(
    enabled: bool,
    configured_interval_secs: i64,
    last_attempt_at: i64,
    last_call_at: Option<i64>,
    shared_egress_count: usize,
    now_ms: i64,
    mode: UsageScheduleMode,
    settings: UsageScheduleSettings,
) -> Option<(i64, u8)> {
    // 单账号显式选择「严格按固定间隔」：跳过全局补查、空闲降频、禁用策略与错峰。
    if mode == UsageScheduleMode::Fixed {
        if last_attempt_at <= 0 {
            return Some((0, 1));
        }
        return Some((
            last_attempt_at.saturating_add(configured_interval_secs.saturating_mul(1000)),
            2,
        ));
    }

    // 已禁用账号：先按全局禁用策略处理（Skip 模式下即便从未查过也跳过自动轮询）。
    if !enabled {
        return match settings.disabled_mode {
            DisabledAccountScheduleMode::Skip => None,
            DisabledAccountScheduleMode::Throttle => {
                if last_attempt_at <= 0 {
                    return Some((0, 1));
                }
                let min_secs = settings.disabled_min_interval_minutes.saturating_mul(60);
                let interval = configured_interval_secs.max(min_secs);
                Some((last_attempt_at.saturating_add(interval.saturating_mul(1000)), 2))
            }
            DisabledAccountScheduleMode::FollowAccount => {
                if last_attempt_at <= 0 {
                    return Some((0, 1));
                }
                Some((
                    last_attempt_at.saturating_add(configured_interval_secs.saturating_mul(1000)),
                    2,
                ))
            }
        };
    }

    if last_attempt_at <= 0 {
        return Some((0, 1));
    }

    let active_window_ms = settings.active_window_minutes.saturating_mul(60_000);
    let recent_call =
        last_call_at.filter(|ts| *ts > 0 && now_ms.saturating_sub(*ts) <= active_window_ms);
    if let Some(call_ts) = recent_call {
        if settings.active_recheck_enabled && call_ts > last_attempt_at {
            // 上次查余额之后产生了真实模型调用：满足短冷却与上游落账缓冲即补查一次。
            let fast_secs = configured_interval_secs
                .min(settings.active_recheck_seconds)
                .max(MIN_QUERY_INTERVAL_SECONDS);
            let after_attempt = last_attempt_at.saturating_add(fast_secs.saturating_mul(1000));
            let after_call =
                call_ts.saturating_add(settings.active_settle_seconds.saturating_mul(1000));
            return Some((after_attempt.max(after_call), 0));
        }
        // 近期活跃且已核对过最近一次调用（或关闭了快速补查）：按账号配置间隔巡检。
        return Some((
            last_attempt_at.saturating_add(configured_interval_secs.saturating_mul(1000)),
            2,
        ));
    }

    // 长期无模型调用：开启空闲降频时纳入长间隔队列，否则直接按账号配置间隔。
    let interval = if settings.idle_throttle_enabled {
        let idle_floor_secs = if shared_egress_count >= 2 {
            settings.shared_egress_idle_min_minutes.saturating_mul(60)
        } else {
            settings.idle_min_interval_minutes.saturating_mul(60)
        };
        configured_interval_secs.max(idle_floor_secs)
    } else {
        configured_interval_secs
    };
    Some((last_attempt_at.saturating_add(interval.saturating_mul(1000)), 2))
}

/// 从候选列表中挑出本轮真正到期、且满足同出口错峰约束的账号集合。
pub(super) fn select_due(candidates: Vec<(Value, i64, i64)>, now_ms: i64) -> Vec<Value> {
    select_due_with_settings(candidates, now_ms, usage_schedule_settings())
}

pub(super) fn select_due_with_settings(
    candidates: Vec<(Value, i64, i64)>,
    now_ms: i64,
    settings: UsageScheduleSettings,
) -> Vec<Value> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut egress_counts: HashMap<(String, String), usize> = HashMap::new();
    let keyed: Vec<(Value, i64, i64, (String, String), UsageScheduleMode)> = candidates
        .into_iter()
        .filter(|(account, _, _)| {
            account.get("needsRelogin").and_then(Value::as_bool) != Some(true)
        })
        .map(|(account, interval, last_attempt)| {
            let key = (provider_of(&account), egress_identity(&account));
            let mode = query_schedule_mode_of(&account);
            *egress_counts.entry(key.clone()).or_default() += 1;
            (account, interval, last_attempt, key, mode)
        })
        .collect();

    let mut guard = state().lock().unwrap_or_else(|error| error.into_inner());
    let mut ready: Vec<(u8, i64, (String, String), usize, UsageScheduleMode, Value)> = Vec::new();
    for (account, configured_interval, last_attempt_at, egress_key, mode) in keyed {
        let Some(id) = account.get("id").and_then(Value::as_str) else {
            continue;
        };
        let enabled = !matches!(account.get("enabled"), Some(Value::Bool(false)));
        let last_call_at = guard.last_call_ms.get(id).copied();
        let shared_count = egress_counts.get(&egress_key).copied().unwrap_or(1);
        let Some((due_at, priority)) = effective_due_at(
            enabled,
            configured_interval,
            last_attempt_at,
            last_call_at,
            shared_count,
            now_ms,
            mode,
            settings,
        ) else {
            continue;
        };
        if due_at <= now_ms {
            ready.push((priority, due_at, egress_key, shared_count, mode, account));
        }
    }

    if ready.is_empty() {
        return Vec::new();
    }
    // 刚调用过的账号优先，其次按最久未刷顺序排队。
    ready.sort_by_key(|(priority, due_at, _, _, _, _)| (*priority, *due_at));

    let stagger_ms = settings.shared_egress_stagger_seconds.saturating_mul(1000);
    let mut picked = Vec::new();
    for (_, _, egress_key, shared_count, mode, account) in ready {
        if mode == UsageScheduleMode::Global
            && settings.shared_egress_stagger_enabled
            && shared_count >= 2
        {
            if let Some(last_dispatch) = guard.last_egress_dispatch_ms.get(&egress_key) {
                if now_ms.saturating_sub(*last_dispatch) < stagger_ms {
                    continue;
                }
            }
            guard.last_egress_dispatch_ms.insert(egress_key, now_ms);
        } else if settings.shared_egress_stagger_enabled && shared_count >= 2 {
            // Fixed 模式账号本身不被错峰阻挡，但仍记录出口派发时刻，让同出口其他全局账号顺延避峰。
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
    fn idle_and_disabled_accounts_enter_long_interval_queue_under_defaults() {
        let settings = UsageScheduleSettings::default();
        let now = 10_000_000i64;
        let last_attempt = now - 300_000; // 5 分钟前

        // 活跃且已核对过：按 5 分钟账号配置到期
        let (due_active, prio_active) = effective_due_at(
            true,
            300,
            last_attempt,
            Some(last_attempt - 5_000),
            1,
            now,
            UsageScheduleMode::Global,
            settings,
        )
        .unwrap();
        assert!(due_active <= now);
        assert_eq!(prio_active, 2);

        // 长期未调用（空闲，独享出口）：至少等 10 分钟
        let (due_idle, _) = effective_due_at(
            true,
            300,
            last_attempt,
            None,
            1,
            now,
            UsageScheduleMode::Global,
            settings,
        )
        .unwrap();
        assert_eq!(due_idle, last_attempt + 10 * 60 * 1000);
        assert!(due_idle > now);

        // 长期未调用且多账号共用同一代理/直连：至少等 15 分钟
        let (due_shared_idle, _) = effective_due_at(
            true,
            300,
            last_attempt,
            None,
            3,
            now,
            UsageScheduleMode::Global,
            settings,
        )
        .unwrap();
        assert_eq!(due_shared_idle, last_attempt + 15 * 60 * 1000);

        // 已禁用账号：默认至少等 20 分钟
        let (due_disabled, _) = effective_due_at(
            false,
            300,
            last_attempt,
            Some(now - 20_000),
            1,
            now,
            UsageScheduleMode::Global,
            settings,
        )
        .unwrap();
        assert_eq!(due_disabled, last_attempt + 20 * 60 * 1000);
    }

    #[test]
    fn recent_model_call_promotes_account_for_fast_recheck() {
        let settings = UsageScheduleSettings::default();
        let now = 20_000_000i64;
        let last_attempt = now - 90_000; // 90 秒前查过
        let call_ts = now - 15_000; // 15 秒前发生过真实调用

        let (due, prio) = effective_due_at(
            true,
            600,
            last_attempt,
            Some(call_ts),
            3,
            now,
            UsageScheduleMode::Global,
            settings,
        )
        .unwrap();
        assert_eq!(prio, 0);
        assert!(due <= now);

        // 如果刚调用完 3 秒，需等待 10 秒落账缓冲，不会立即打上游
        let (due_too_soon, prio_soon) = effective_due_at(
            true,
            600,
            last_attempt,
            Some(now - 3_000),
            3,
            now,
            UsageScheduleMode::Global,
            settings,
        )
        .unwrap();
        assert_eq!(prio_soon, 0);
        assert_eq!(due_too_soon, now + 7_000);
    }

    #[test]
    fn custom_global_settings_can_disable_recheck_throttle_and_skip_disabled() {
        let now = 25_000_000i64;
        let last_attempt = now - 120_000; // 2 分钟前

        // 关闭快速补查与空闲降频，禁用账号改为跳过
        let custom = UsageScheduleSettings {
            active_recheck_enabled: false,
            idle_throttle_enabled: false,
            disabled_mode: DisabledAccountScheduleMode::Skip,
            ..UsageScheduleSettings::default()
        };

        // 有新调用但关闭了补查：仍按账号配置的 600 秒走
        let (due_no_recheck, prio) = effective_due_at(
            true,
            600,
            last_attempt,
            Some(now - 20_000),
            1,
            now,
            UsageScheduleMode::Global,
            custom,
        )
        .unwrap();
        assert_eq!(prio, 2);
        assert_eq!(due_no_recheck, last_attempt + 600_000);

        // 空闲账号但关闭了空闲降频：按账号配置的 120 秒走（立即到期）
        let (due_no_idle, _) = effective_due_at(
            true,
            120,
            last_attempt,
            None,
            3,
            now,
            UsageScheduleMode::Global,
            custom,
        )
        .unwrap();
        assert_eq!(due_no_idle, last_attempt + 120_000);
        assert!(due_no_idle <= now);

        // 已禁用账号在 Skip 模式下直接跳过（即使从未查过）
        assert!(effective_due_at(
            false,
            600,
            0,
            None,
            1,
            now,
            UsageScheduleMode::Global,
            custom,
        )
        .is_none());

        // 已禁用账号在 FollowAccount 模式下直接按账号间隔
        let follow = UsageScheduleSettings {
            disabled_mode: DisabledAccountScheduleMode::FollowAccount,
            ..UsageScheduleSettings::default()
        };
        let (due_follow, _) = effective_due_at(
            false,
            120,
            last_attempt,
            None,
            1,
            now,
            UsageScheduleMode::Global,
            follow,
        )
        .unwrap();
        assert_eq!(due_follow, last_attempt + 120_000);
    }

    #[test]
    fn fixed_account_mode_overrides_global_throttle_skip_and_stagger() {
        let now = 35_000_000i64;
        let last_attempt = now - 60_000;
        let strict_global = UsageScheduleSettings {
            active_recheck_enabled: true,
            idle_throttle_enabled: true,
            disabled_mode: DisabledAccountScheduleMode::Skip,
            shared_egress_stagger_enabled: true,
            shared_egress_stagger_seconds: 120,
            ..UsageScheduleSettings::default()
        };

        // 即使空闲 + 已禁用 + 共享出口，Fixed 模式依然严格按账号设定的 60 秒到期
        let (due_fixed, prio) = effective_due_at(
            false,
            60,
            last_attempt,
            None,
            5,
            now,
            UsageScheduleMode::Fixed,
            strict_global,
        )
        .unwrap();
        assert_eq!(prio, 2);
        assert_eq!(due_fixed, last_attempt + 60_000);

        // 两个同直连 Fixed 账号在同轮中都直接派发，不被同出口错峰阻塞
        let old = now - 600_000;
        let f1 = json!({
            "id": "fixed-stagger-1",
            "provider": "provider-fixed-test",
            "enabled": true,
            "usageQuery": { "enabled": true, "interval": 60, "scheduleMode": "fixed" }
        });
        let f2 = json!({
            "id": "fixed-stagger-2",
            "provider": "provider-fixed-test",
            "enabled": true,
            "usageQuery": { "enabled": true, "interval": 60, "scheduleMode": "fixed" }
        });
        let picked = select_due_with_settings(vec![(f1, 60, old), (f2, 60, old)], now, strict_global);
        assert_eq!(picked.len(), 2);
    }

    #[test]
    fn shared_egress_accounts_are_staggered_and_respect_stagger_toggle() {
        let settings = UsageScheduleSettings::default();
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

        let first = select_due_with_settings(
            vec![(a1.clone(), 600, old), (a2.clone(), 600, old), (b1, 600, old)],
            now,
            settings,
        );
        let first_ids: Vec<&str> = first.iter().filter_map(|v| v["id"].as_str()).collect();
        // 同直连的 a1 / a2 本轮只派发 1 个，独立代理的 b1 不受影响同时派发
        assert_eq!(first_ids.len(), 2);
        assert!(first_ids.contains(&"glm-stagger-3"));
        assert!(first_ids.contains(&"glm-stagger-1") ^ first_ids.contains(&"glm-stagger-2"));

        // 5 秒后仍在 10 秒错峰期内，第二个直连账号暂不派发
        let too_soon = select_due_with_settings(
            vec![(a1.clone(), 600, now), (a2.clone(), 600, old)],
            now + 5_000,
            settings,
        );
        assert!(too_soon.is_empty());

        // 关闭同出口错峰后，即使仍在 5 秒内也立刻派发
        let no_stagger = UsageScheduleSettings {
            shared_egress_stagger_enabled: false,
            ..settings
        };
        let immediate = select_due_with_settings(
            vec![(a1.clone(), 600, now), (a2.clone(), 600, old)],
            now + 5_000,
            no_stagger,
        );
        assert_eq!(immediate.len(), 1);
        assert_eq!(immediate[0]["id"], "glm-stagger-2");

        // 12 秒后超过 10 秒错峰窗口，开启错峰时第二个直连账号也顺利派发
        let second = select_due_with_settings(
            vec![(a1, 600, now), (a2, 600, old)],
            now + 12_000,
            settings,
        );
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["id"], "glm-stagger-2");
    }

    #[test]
    fn needs_relogin_accounts_are_skipped_by_usage_schedule() {
        let settings = UsageScheduleSettings::default();
        let now = 40_000_000i64;
        let old = now - 7_200_000;
        let relogin_fixed = json!({
            "id": "wb-relogin-sched",
            "provider": "workbuddy",
            "enabled": true,
            "needsRelogin": true,
            "usageQuery": { "enabled": true, "interval": 60, "scheduleMode": "fixed" }
        });
        let healthy = json!({
            "id": "wb-healthy-sched",
            "provider": "workbuddy",
            "enabled": true,
            "needsRelogin": false
        });
        let picked = select_due_with_settings(
            vec![(relogin_fixed, 60, old), (healthy, 600, old)],
            now,
            settings,
        );
        let ids: Vec<&str> = picked.iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(ids, vec!["wb-healthy-sched"]);
    }
}
