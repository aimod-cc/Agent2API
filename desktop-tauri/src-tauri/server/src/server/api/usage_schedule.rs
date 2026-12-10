//! 余额自动查询调度策略接口：`GET / PUT /api/usage-schedule`。
//!
//! 读写全局四组调度参数（调用后快速补查、空闲账号自动降频、已禁用账号策略、
//! 同出口防风控错峰），保存后下一轮心跳（最多 10 秒内）立即生效。

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde_json::{Map, Value};

use crate::server::config::parse::int_in_range;
use crate::server::config::usage_schedule::{
    DisabledAccountScheduleMode, UsageSchedulePatch, UsageScheduleSettings,
    MAX_ACTIVE_RECHECK_SECONDS, MAX_ACTIVE_SETTLE_SECONDS, MAX_ACTIVE_WINDOW_MINUTES,
    MAX_DISABLED_INTERVAL_MINUTES, MAX_IDLE_INTERVAL_MINUTES, MAX_SHARED_EGRESS_STAGGER_SECONDS,
    MIN_ACTIVE_RECHECK_SECONDS, MIN_ACTIVE_SETTLE_SECONDS, MIN_ACTIVE_WINDOW_MINUTES,
    MIN_DISABLED_INTERVAL_MINUTES, MIN_IDLE_INTERVAL_MINUTES, MIN_SHARED_EGRESS_STAGGER_SECONDS,
};
use crate::server::config;
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::ServerState;

/// GET /api/usage-schedule —— 返回当前全局余额自动查询调度策略。
pub async fn get_usage_schedule(State(_state): State<ServerState>) -> Response {
    ok_json(state_json(config::usage_schedule_settings()))
}

/// PUT /api/usage-schedule —— 允许部分字段或全量更新，全部校验通过后才落盘。
pub async fn put_usage_schedule(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let Some(object) = payload.as_object() else {
        return errors::management_error(400, "请求体必须是 JSON 对象");
    };
    let patch = match patch_from(object) {
        Ok(patch) => patch,
        Err(message) => return errors::management_error(400, message),
    };
    let current = config::usage_schedule_settings();
    if patch == UsageSchedulePatch::default() {
        return ok_json(state_json(current));
    }
    let next = current.apply(patch);
    if let Err(message) = next.validate() {
        return errors::management_error(400, message);
    }
    if !config::set_usage_schedule(patch) {
        logging::log("[Config]", "⚠️  余额自动查询调度策略写入失败，本次运行内仍生效");
    }
    logging::log("[Config]", &change_note(&patch));
    ok_json(state_json(config::usage_schedule_settings()))
}

fn patch_from(object: &Map<String, Value>) -> Result<UsageSchedulePatch, String> {
    let mut patch = UsageSchedulePatch::default();

    let parse_bool = |key: &str| -> Result<Option<bool>, String> {
        let Some(value) = object.get(key) else {
            return Ok(None);
        };
        value
            .as_bool()
            .map(Some)
            .ok_or_else(|| format!("{key} 必须是 true 或 false"))
    };
    let parse_int = |key: &str, min: i64, max: i64, label: &str, unit: &str| -> Result<Option<i64>, String> {
        let Some(value) = object.get(key) else {
            return Ok(None);
        };
        int_in_range(value, min, max)
            .map(Some)
            .ok_or_else(|| format!("{label}必须是 {min}~{max} {unit}的整数"))
    };

    patch.active_recheck_enabled = parse_bool("activeRecheckEnabled")?;
    patch.active_window_minutes = parse_int(
        "activeWindowMinutes",
        MIN_ACTIVE_WINDOW_MINUTES,
        MAX_ACTIVE_WINDOW_MINUTES,
        "活跃时间窗口",
        "分钟",
    )?;
    patch.active_recheck_seconds = parse_int(
        "activeRecheckSeconds",
        MIN_ACTIVE_RECHECK_SECONDS,
        MAX_ACTIVE_RECHECK_SECONDS,
        "调用后补查间隔",
        "秒",
    )?;
    patch.active_settle_seconds = parse_int(
        "activeSettleSeconds",
        MIN_ACTIVE_SETTLE_SECONDS,
        MAX_ACTIVE_SETTLE_SECONDS,
        "调用落账缓冲",
        "秒",
    )?;
    patch.idle_throttle_enabled = parse_bool("idleThrottleEnabled")?;
    patch.idle_min_interval_minutes = parse_int(
        "idleMinIntervalMinutes",
        MIN_IDLE_INTERVAL_MINUTES,
        MAX_IDLE_INTERVAL_MINUTES,
        "空闲最短刷新间隔",
        "分钟",
    )?;
    patch.shared_egress_idle_min_minutes = parse_int(
        "sharedEgressIdleMinMinutes",
        MIN_IDLE_INTERVAL_MINUTES,
        MAX_IDLE_INTERVAL_MINUTES,
        "同出口空闲最短间隔",
        "分钟",
    )?;
    if let Some(value) = object.get("disabledMode") {
        let Some(mode) = value.as_str().and_then(DisabledAccountScheduleMode::parse) else {
            return Err("disabledMode 必须是 throttle、followAccount 或 skip".to_string());
        };
        patch.disabled_mode = Some(mode);
    }
    patch.disabled_min_interval_minutes = parse_int(
        "disabledMinIntervalMinutes",
        MIN_DISABLED_INTERVAL_MINUTES,
        MAX_DISABLED_INTERVAL_MINUTES,
        "已禁用账号最短间隔",
        "分钟",
    )?;
    patch.shared_egress_stagger_enabled = parse_bool("sharedEgressStaggerEnabled")?;
    patch.shared_egress_stagger_seconds = parse_int(
        "sharedEgressStaggerSeconds",
        MIN_SHARED_EGRESS_STAGGER_SECONDS,
        MAX_SHARED_EGRESS_STAGGER_SECONDS,
        "同出口错峰间隔",
        "秒",
    )?;

    Ok(patch)
}

fn change_note(patch: &UsageSchedulePatch) -> String {
    let mut parts = Vec::new();
    if let Some(enabled) = patch.active_recheck_enabled {
        parts.push(format!("调用后补查→{}", if enabled { "开启" } else { "关闭" }));
    }
    if let Some(value) = patch.active_window_minutes {
        parts.push(format!("活跃窗口→{value}分钟"));
    }
    if let Some(value) = patch.active_recheck_seconds {
        parts.push(format!("补查间隔→{value}秒"));
    }
    if let Some(value) = patch.active_settle_seconds {
        parts.push(format!("落账缓冲→{value}秒"));
    }
    if let Some(enabled) = patch.idle_throttle_enabled {
        parts.push(format!("空闲降频→{}", if enabled { "开启" } else { "关闭" }));
    }
    if let Some(value) = patch.idle_min_interval_minutes {
        parts.push(format!("空闲下限→{value}分钟"));
    }
    if let Some(value) = patch.shared_egress_idle_min_minutes {
        parts.push(format!("同出口空闲下限→{value}分钟"));
    }
    if let Some(mode) = patch.disabled_mode {
        let label = match mode {
            DisabledAccountScheduleMode::Throttle => "降频轮询",
            DisabledAccountScheduleMode::FollowAccount => "按账号间隔",
            DisabledAccountScheduleMode::Skip => "跳过自动查询",
        };
        parts.push(format!("已禁用账号→{label}"));
    }
    if let Some(value) = patch.disabled_min_interval_minutes {
        parts.push(format!("禁用下限→{value}分钟"));
    }
    if let Some(enabled) = patch.shared_egress_stagger_enabled {
        parts.push(format!("同出口错峰→{}", if enabled { "开启" } else { "关闭" }));
    }
    if let Some(value) = patch.shared_egress_stagger_seconds {
        parts.push(format!("错峰间隔→{value}秒"));
    }
    if parts.is_empty() {
        "余额自动查询调度策略未变".to_string()
    } else {
        format!("余额自动查询调度策略已更新：{}", parts.join(" / "))
    }
}

fn state_json(settings: UsageScheduleSettings) -> Value {
    serde_json::to_value(settings).unwrap_or_else(|_| serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn patch_from_accepts_valid_partial_and_rejects_out_of_range() {
        let ok = json!({
            "activeRecheckEnabled": false,
            "disabledMode": "skip",
            "sharedEgressStaggerSeconds": 45
        });
        let patch = patch_from(ok.as_object().unwrap()).expect("valid patch");
        assert_eq!(patch.active_recheck_enabled, Some(false));
        assert_eq!(patch.disabled_mode, Some(DisabledAccountScheduleMode::Skip));
        assert_eq!(patch.shared_egress_stagger_seconds, Some(45));
        assert_eq!(patch.idle_min_interval_minutes, None);

        let bad_mode = json!({ "disabledMode": "unknown" });
        assert!(patch_from(bad_mode.as_object().unwrap()).is_err());

        let bad_range = json!({ "activeRecheckSeconds": 10 });
        assert!(patch_from(bad_range.as_object().unwrap()).is_err());
    }
}
