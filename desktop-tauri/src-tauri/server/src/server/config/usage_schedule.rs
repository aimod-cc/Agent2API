//! 余额自动查询调度策略配置（配置键 `usageQuerySchedule`）。
//!
//! 统一控制 `core::usage_query::schedule` 的四组调度参数：
//! 1. **活跃调用后快速补查**：近期发生真实模型调用后缩短冷却补查，兼顾余额限制器时效；
//! 2. **空闲账号自动降频**：长期无模型调用的启用账号进入长间隔队列，减少无意义探测；
//! 3. **已禁用账号策略**：按最低间隔降频、跟随账号间隔或跳过自动查询；
//! 4. **同出口防风控错峰**：同提供商多账号共用直连或同一代理时按出口串行错峰。
//!
//! 单账号可在 `usageQuery.scheduleMode = "fixed"` 下跳过上述全局策略，严格按其设定间隔执行。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const KEY_USAGE_SCHEDULE: &str = "usageQuerySchedule";

pub const DEFAULT_ACTIVE_RECHECK_ENABLED: bool = true;
pub const DEFAULT_ACTIVE_WINDOW_MINUTES: i64 = 10;
pub const DEFAULT_ACTIVE_RECHECK_SECONDS: i64 = 60;
pub const DEFAULT_ACTIVE_SETTLE_SECONDS: i64 = 10;

pub const DEFAULT_IDLE_THROTTLE_ENABLED: bool = true;
pub const DEFAULT_IDLE_MIN_INTERVAL_MINUTES: i64 = 10;
pub const DEFAULT_SHARED_EGRESS_IDLE_MIN_MINUTES: i64 = 15;

pub const DEFAULT_DISABLED_MIN_INTERVAL_MINUTES: i64 = 20;

pub const DEFAULT_SHARED_EGRESS_STAGGER_ENABLED: bool = true;
pub const DEFAULT_SHARED_EGRESS_STAGGER_SECONDS: i64 = 10;

pub const MIN_ACTIVE_WINDOW_MINUTES: i64 = 1;
pub const MAX_ACTIVE_WINDOW_MINUTES: i64 = 1440;
pub const MIN_ACTIVE_RECHECK_SECONDS: i64 = 30;
pub const MAX_ACTIVE_RECHECK_SECONDS: i64 = 3600;
pub const MIN_ACTIVE_SETTLE_SECONDS: i64 = 0;
pub const MAX_ACTIVE_SETTLE_SECONDS: i64 = 300;
pub const MIN_IDLE_INTERVAL_MINUTES: i64 = 1;
pub const MAX_IDLE_INTERVAL_MINUTES: i64 = 1440;
pub const MIN_DISABLED_INTERVAL_MINUTES: i64 = 1;
pub const MAX_DISABLED_INTERVAL_MINUTES: i64 = 1440;
pub const MIN_SHARED_EGRESS_STAGGER_SECONDS: i64 = 5;
pub const MAX_SHARED_EGRESS_STAGGER_SECONDS: i64 = 600;

/// 已禁用账号在自动余额查询中的调度策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DisabledAccountScheduleMode {
    /// 按最低间隔降频轮询（默认 20 分钟）。
    #[default]
    Throttle,
    /// 不施加禁用降频，跟随账号自身配置的查询间隔。
    FollowAccount,
    /// 跳过自动查询（手动查询余额不受影响）。
    Skip,
}

impl DisabledAccountScheduleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Throttle => "throttle",
            Self::FollowAccount => "followAccount",
            Self::Skip => "skip",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "throttle" => Some(Self::Throttle),
            "followAccount" => Some(Self::FollowAccount),
            "skip" => Some(Self::Skip),
            _ => None,
        }
    }
}

/// 全局余额自动查询调度策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageScheduleSettings {
    #[serde(default = "default_active_recheck_enabled")]
    pub active_recheck_enabled: bool,
    #[serde(default = "default_active_window_minutes")]
    pub active_window_minutes: i64,
    #[serde(default = "default_active_recheck_seconds")]
    pub active_recheck_seconds: i64,
    #[serde(default = "default_active_settle_seconds")]
    pub active_settle_seconds: i64,
    #[serde(default = "default_idle_throttle_enabled")]
    pub idle_throttle_enabled: bool,
    #[serde(default = "default_idle_min_interval_minutes")]
    pub idle_min_interval_minutes: i64,
    #[serde(default = "default_shared_egress_idle_min_minutes")]
    pub shared_egress_idle_min_minutes: i64,
    #[serde(default)]
    pub disabled_mode: DisabledAccountScheduleMode,
    #[serde(default = "default_disabled_min_interval_minutes")]
    pub disabled_min_interval_minutes: i64,
    #[serde(default = "default_shared_egress_stagger_enabled")]
    pub shared_egress_stagger_enabled: bool,
    #[serde(default = "default_shared_egress_stagger_seconds")]
    pub shared_egress_stagger_seconds: i64,
}

fn default_active_recheck_enabled() -> bool { DEFAULT_ACTIVE_RECHECK_ENABLED }
fn default_active_window_minutes() -> i64 { DEFAULT_ACTIVE_WINDOW_MINUTES }
fn default_active_recheck_seconds() -> i64 { DEFAULT_ACTIVE_RECHECK_SECONDS }
fn default_active_settle_seconds() -> i64 { DEFAULT_ACTIVE_SETTLE_SECONDS }
fn default_idle_throttle_enabled() -> bool { DEFAULT_IDLE_THROTTLE_ENABLED }
fn default_idle_min_interval_minutes() -> i64 { DEFAULT_IDLE_MIN_INTERVAL_MINUTES }
fn default_shared_egress_idle_min_minutes() -> i64 { DEFAULT_SHARED_EGRESS_IDLE_MIN_MINUTES }
fn default_disabled_min_interval_minutes() -> i64 { DEFAULT_DISABLED_MIN_INTERVAL_MINUTES }
fn default_shared_egress_stagger_enabled() -> bool { DEFAULT_SHARED_EGRESS_STAGGER_ENABLED }
fn default_shared_egress_stagger_seconds() -> i64 { DEFAULT_SHARED_EGRESS_STAGGER_SECONDS }

impl Default for UsageScheduleSettings {
    fn default() -> Self {
        Self {
            active_recheck_enabled: DEFAULT_ACTIVE_RECHECK_ENABLED,
            active_window_minutes: DEFAULT_ACTIVE_WINDOW_MINUTES,
            active_recheck_seconds: DEFAULT_ACTIVE_RECHECK_SECONDS,
            active_settle_seconds: DEFAULT_ACTIVE_SETTLE_SECONDS,
            idle_throttle_enabled: DEFAULT_IDLE_THROTTLE_ENABLED,
            idle_min_interval_minutes: DEFAULT_IDLE_MIN_INTERVAL_MINUTES,
            shared_egress_idle_min_minutes: DEFAULT_SHARED_EGRESS_IDLE_MIN_MINUTES,
            disabled_mode: DisabledAccountScheduleMode::Throttle,
            disabled_min_interval_minutes: DEFAULT_DISABLED_MIN_INTERVAL_MINUTES,
            shared_egress_stagger_enabled: DEFAULT_SHARED_EGRESS_STAGGER_ENABLED,
            shared_egress_stagger_seconds: DEFAULT_SHARED_EGRESS_STAGGER_SECONDS,
        }
    }
}

/// PUT /api/usage-schedule 的部分更新补丁（`None` = 保持当前值）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageSchedulePatch {
    pub active_recheck_enabled: Option<bool>,
    pub active_window_minutes: Option<i64>,
    pub active_recheck_seconds: Option<i64>,
    pub active_settle_seconds: Option<i64>,
    pub idle_throttle_enabled: Option<bool>,
    pub idle_min_interval_minutes: Option<i64>,
    pub shared_egress_idle_min_minutes: Option<i64>,
    pub disabled_mode: Option<DisabledAccountScheduleMode>,
    pub disabled_min_interval_minutes: Option<i64>,
    pub shared_egress_stagger_enabled: Option<bool>,
    pub shared_egress_stagger_seconds: Option<i64>,
}

impl UsageScheduleSettings {
    pub fn apply(mut self, patch: UsageSchedulePatch) -> Self {
        if let Some(value) = patch.active_recheck_enabled { self.active_recheck_enabled = value; }
        if let Some(value) = patch.active_window_minutes { self.active_window_minutes = value; }
        if let Some(value) = patch.active_recheck_seconds { self.active_recheck_seconds = value; }
        if let Some(value) = patch.active_settle_seconds { self.active_settle_seconds = value; }
        if let Some(value) = patch.idle_throttle_enabled { self.idle_throttle_enabled = value; }
        if let Some(value) = patch.idle_min_interval_minutes { self.idle_min_interval_minutes = value; }
        if let Some(value) = patch.shared_egress_idle_min_minutes { self.shared_egress_idle_min_minutes = value; }
        if let Some(value) = patch.disabled_mode { self.disabled_mode = value; }
        if let Some(value) = patch.disabled_min_interval_minutes { self.disabled_min_interval_minutes = value; }
        if let Some(value) = patch.shared_egress_stagger_enabled { self.shared_egress_stagger_enabled = value; }
        if let Some(value) = patch.shared_egress_stagger_seconds { self.shared_egress_stagger_seconds = value; }
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_ACTIVE_WINDOW_MINUTES..=MAX_ACTIVE_WINDOW_MINUTES).contains(&self.active_window_minutes) {
            return Err(format!(
                "活跃时间窗口必须是 {MIN_ACTIVE_WINDOW_MINUTES}~{MAX_ACTIVE_WINDOW_MINUTES} 分钟的整数"
            ));
        }
        if !(MIN_ACTIVE_RECHECK_SECONDS..=MAX_ACTIVE_RECHECK_SECONDS).contains(&self.active_recheck_seconds) {
            return Err(format!(
                "调用后补查间隔必须是 {MIN_ACTIVE_RECHECK_SECONDS}~{MAX_ACTIVE_RECHECK_SECONDS} 秒的整数"
            ));
        }
        if !(MIN_ACTIVE_SETTLE_SECONDS..=MAX_ACTIVE_SETTLE_SECONDS).contains(&self.active_settle_seconds) {
            return Err(format!(
                "调用落账缓冲必须是 {MIN_ACTIVE_SETTLE_SECONDS}~{MAX_ACTIVE_SETTLE_SECONDS} 秒的整数"
            ));
        }
        if !(MIN_IDLE_INTERVAL_MINUTES..=MAX_IDLE_INTERVAL_MINUTES).contains(&self.idle_min_interval_minutes) {
            return Err(format!(
                "空闲最短刷新间隔必须是 {MIN_IDLE_INTERVAL_MINUTES}~{MAX_IDLE_INTERVAL_MINUTES} 分钟的整数"
            ));
        }
        if !(MIN_IDLE_INTERVAL_MINUTES..=MAX_IDLE_INTERVAL_MINUTES).contains(&self.shared_egress_idle_min_minutes) {
            return Err(format!(
                "同出口空闲最短间隔必须是 {MIN_IDLE_INTERVAL_MINUTES}~{MAX_IDLE_INTERVAL_MINUTES} 分钟的整数"
            ));
        }
        if !(MIN_DISABLED_INTERVAL_MINUTES..=MAX_DISABLED_INTERVAL_MINUTES).contains(&self.disabled_min_interval_minutes) {
            return Err(format!(
                "已禁用账号最短间隔必须是 {MIN_DISABLED_INTERVAL_MINUTES}~{MAX_DISABLED_INTERVAL_MINUTES} 分钟的整数"
            ));
        }
        if !(MIN_SHARED_EGRESS_STAGGER_SECONDS..=MAX_SHARED_EGRESS_STAGGER_SECONDS).contains(&self.shared_egress_stagger_seconds) {
            return Err(format!(
                "同出口错峰间隔必须是 {MIN_SHARED_EGRESS_STAGGER_SECONDS}~{MAX_SHARED_EGRESS_STAGGER_SECONDS} 秒的整数"
            ));
        }
        Ok(())
    }
}

fn int_or_default(obj: &Map<String, Value>, key: &str, min: i64, max: i64, default: i64) -> i64 {
    obj.get(key)
        .and_then(|value| super::parse::int_in_range(value, min, max))
        .unwrap_or(default)
}

fn bool_or_default(obj: &Map<String, Value>, key: &str, default: bool) -> bool {
    obj.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// 从 `raw` 容错读取调度策略（缺项或越界逐项回落默认，避免单个坏字段拖垮整个调度）。
pub(crate) fn from_raw(raw: &Map<String, Value>) -> UsageScheduleSettings {
    let Some(obj) = raw.get(KEY_USAGE_SCHEDULE).and_then(Value::as_object) else {
        return UsageScheduleSettings::default();
    };
    let disabled_mode = obj
        .get("disabledMode")
        .and_then(Value::as_str)
        .and_then(DisabledAccountScheduleMode::parse)
        .unwrap_or(DisabledAccountScheduleMode::Throttle);
    UsageScheduleSettings {
        active_recheck_enabled: bool_or_default(obj, "activeRecheckEnabled", DEFAULT_ACTIVE_RECHECK_ENABLED),
        active_window_minutes: int_or_default(
            obj,
            "activeWindowMinutes",
            MIN_ACTIVE_WINDOW_MINUTES,
            MAX_ACTIVE_WINDOW_MINUTES,
            DEFAULT_ACTIVE_WINDOW_MINUTES,
        ),
        active_recheck_seconds: int_or_default(
            obj,
            "activeRecheckSeconds",
            MIN_ACTIVE_RECHECK_SECONDS,
            MAX_ACTIVE_RECHECK_SECONDS,
            DEFAULT_ACTIVE_RECHECK_SECONDS,
        ),
        active_settle_seconds: int_or_default(
            obj,
            "activeSettleSeconds",
            MIN_ACTIVE_SETTLE_SECONDS,
            MAX_ACTIVE_SETTLE_SECONDS,
            DEFAULT_ACTIVE_SETTLE_SECONDS,
        ),
        idle_throttle_enabled: bool_or_default(obj, "idleThrottleEnabled", DEFAULT_IDLE_THROTTLE_ENABLED),
        idle_min_interval_minutes: int_or_default(
            obj,
            "idleMinIntervalMinutes",
            MIN_IDLE_INTERVAL_MINUTES,
            MAX_IDLE_INTERVAL_MINUTES,
            DEFAULT_IDLE_MIN_INTERVAL_MINUTES,
        ),
        shared_egress_idle_min_minutes: int_or_default(
            obj,
            "sharedEgressIdleMinMinutes",
            MIN_IDLE_INTERVAL_MINUTES,
            MAX_IDLE_INTERVAL_MINUTES,
            DEFAULT_SHARED_EGRESS_IDLE_MIN_MINUTES,
        ),
        disabled_mode,
        disabled_min_interval_minutes: int_or_default(
            obj,
            "disabledMinIntervalMinutes",
            MIN_DISABLED_INTERVAL_MINUTES,
            MAX_DISABLED_INTERVAL_MINUTES,
            DEFAULT_DISABLED_MIN_INTERVAL_MINUTES,
        ),
        shared_egress_stagger_enabled: bool_or_default(
            obj,
            "sharedEgressStaggerEnabled",
            DEFAULT_SHARED_EGRESS_STAGGER_ENABLED,
        ),
        shared_egress_stagger_seconds: int_or_default(
            obj,
            "sharedEgressStaggerSeconds",
            MIN_SHARED_EGRESS_STAGGER_SECONDS,
            MAX_SHARED_EGRESS_STAGGER_SECONDS,
            DEFAULT_SHARED_EGRESS_STAGGER_SECONDS,
        ),
    }
}

pub fn usage_schedule_settings() -> UsageScheduleSettings {
    if let Ok(guard) = super::CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.usage_schedule;
        }
    }
    UsageScheduleSettings::default()
}

/// 应用已校验的部分更新并写盘，返回是否落库成功（内存快照始终更新）。
pub fn set_usage_schedule(patch: UsageSchedulePatch) -> bool {
    super::update(|config| {
        let next = config.usage_schedule.apply(patch);
        if let Ok(value) = serde_json::to_value(next) {
            config.raw.insert(KEY_USAGE_SCHEDULE.to_string(), value);
        }
        config.usage_schedule = next;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn from_raw_falls_back_per_field_on_invalid_values() {
        let mut raw = Map::new();
        raw.insert(
            KEY_USAGE_SCHEDULE.to_string(),
            json!({
                "activeRecheckEnabled": false,
                "activeWindowMinutes": 0,
                "activeRecheckSeconds": 120,
                "activeSettleSeconds": 999,
                "idleThrottleEnabled": false,
                "idleMinIntervalMinutes": 45,
                "sharedEgressIdleMinMinutes": -5,
                "disabledMode": "skip",
                "disabledMinIntervalMinutes": 90,
                "sharedEgressStaggerEnabled": false,
                "sharedEgressStaggerSeconds": 1
            }),
        );
        let parsed = from_raw(&raw);
        assert!(!parsed.active_recheck_enabled);
        assert_eq!(parsed.active_window_minutes, DEFAULT_ACTIVE_WINDOW_MINUTES);
        assert_eq!(parsed.active_recheck_seconds, 120);
        assert_eq!(parsed.active_settle_seconds, DEFAULT_ACTIVE_SETTLE_SECONDS);
        assert!(!parsed.idle_throttle_enabled);
        assert_eq!(parsed.idle_min_interval_minutes, 45);
        assert_eq!(parsed.shared_egress_idle_min_minutes, DEFAULT_SHARED_EGRESS_IDLE_MIN_MINUTES);
        assert_eq!(parsed.disabled_mode, DisabledAccountScheduleMode::Skip);
        assert_eq!(parsed.disabled_min_interval_minutes, 90);
        assert!(!parsed.shared_egress_stagger_enabled);
        assert_eq!(parsed.shared_egress_stagger_seconds, DEFAULT_SHARED_EGRESS_STAGGER_SECONDS);
    }

    #[test]
    fn default_settings_pass_validation() {
        assert!(UsageScheduleSettings::default().validate().is_ok());
    }
}
