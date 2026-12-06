use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use chrono::{Datelike, Local, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::{access, logging};

pub const CONFIG_KV_KEY: &str = "accountWarmup";
pub const STATE_KV_KEY: &str = "accountWarmupState";
pub const DEFAULT_PROMPT: &str = "你好";
pub const MAX_PROMPT_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarmupScheduleMode {
    Weekly,
    Daily,
    Hourly,
    OnReset,
}

impl Default for WarmupScheduleMode {
    fn default() -> Self {
        Self::Weekly
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WarmupWindowTarget {
    #[serde(rename = "weekly")]
    Weekly,
    #[serde(rename = "5h")]
    FiveHour,
    #[serde(rename = "either")]
    Either,
}

impl Default for WarmupWindowTarget {
    fn default() -> Self {
        Self::Weekly
    }
}

impl WarmupWindowTarget {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Weekly => "每周窗口",
            Self::FiveHour => "5 小时窗口",
            Self::Either => "每周或 5 小时",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderWarmupRule {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_account_scope")]
    pub account_scope: String,
    #[serde(default)]
    pub account_ids: Vec<String>,
    /// 配额组 ID -> 预热使用的模型 ID
    #[serde(default)]
    pub targets: HashMap<String, String>,
}

fn default_account_scope() -> String {
    "all_enabled".to_string()
}

impl Default for ProviderWarmupRule {
    fn default() -> Self {
        Self {
            enabled: false,
            account_scope: default_account_scope(),
            account_ids: Vec::new(),
            targets: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmupConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub window_target: WarmupWindowTarget,
    #[serde(default)]
    pub schedule_mode: WarmupScheduleMode,
    /// 按周：选中的星期（0=周日, 1=周一 ... 6=周六）
    #[serde(default = "default_weekly_days")]
    pub weekly_days: Vec<u8>,
    /// 按周/按天执行时间（HH:mm）
    #[serde(default = "default_run_time")]
    pub run_time: String,
    /// 按天间隔（1..=30，1=每天）
    #[serde(default = "default_every_days")]
    pub every_days: u32,
    /// 按小时间隔（1..=168，默认 5）
    #[serde(default = "default_every_hours")]
    pub every_hours: u32,
    /// 满额自动触发的防重复冷却小时数（1..=168，默认 4）
    #[serde(default = "default_cooldown_hours")]
    pub cooldown_hours: u32,
    /// 按周期执行时是否仅预热满额（100%）未计时的窗口
    #[serde(default = "default_true")]
    pub only_full_window: bool,
    /// 预热提示词（默认「你好」）
    #[serde(default = "default_prompt")]
    pub prompt: String,
    /// provider_id -> 规则
    #[serde(default)]
    pub providers: HashMap<String, ProviderWarmupRule>,
}

fn default_weekly_days() -> Vec<u8> {
    vec![1]
}
fn default_run_time() -> String {
    "08:00".to_string()
}
fn default_every_days() -> u32 {
    1
}
fn default_every_hours() -> u32 {
    5
}
fn default_cooldown_hours() -> u32 {
    4
}
fn default_true() -> bool {
    true
}
fn default_prompt() -> String {
    DEFAULT_PROMPT.to_string()
}

impl Default for WarmupConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            window_target: WarmupWindowTarget::Weekly,
            schedule_mode: WarmupScheduleMode::Weekly,
            weekly_days: default_weekly_days(),
            run_time: default_run_time(),
            every_days: default_every_days(),
            every_hours: default_every_hours(),
            cooldown_hours: default_cooldown_hours(),
            only_full_window: true,
            prompt: default_prompt(),
            providers: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmupState {
    #[serde(default)]
    pub last_run_at: i64,
    #[serde(default)]
    pub last_auto_run_at: i64,
    #[serde(default)]
    pub last_scan_at: i64,
    #[serde(default)]
    pub next_run_at: i64,
    #[serde(default)]
    pub last_result: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    /// `"{accountId}:{groupId}"` -> 上次成功预热时间戳（毫秒）
    #[serde(default)]
    pub cooldowns: HashMap<String, i64>,
}

fn state_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub fn normalize_prompt(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return DEFAULT_PROMPT.to_string();
    }
    trimmed.chars().take(MAX_PROMPT_CHARS).collect()
}

pub fn parse_hhmm(raw: &str) -> Option<(u32, u32)> {
    let mut parts = raw.trim().split(':');
    let hour = parts.next()?.parse::<u32>().ok()?;
    let minute = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

pub fn normalize_config(mut config: WarmupConfig) -> Result<WarmupConfig, String> {
    config.prompt = normalize_prompt(&config.prompt);
    let (h, m) = parse_hhmm(&config.run_time)
        .ok_or_else(|| "执行时间格式须为 HH:mm（例如 08:00）".to_string())?;
    config.run_time = format!("{h:02}:{m:02}");

    let mut days: Vec<u8> = config
        .weekly_days
        .into_iter()
        .filter(|d| *d <= 6)
        .collect();
    days.sort_unstable();
    days.dedup();
    if days.is_empty() && config.schedule_mode == WarmupScheduleMode::Weekly {
        if config.enabled {
            return Err("按周执行时请至少选择一个星期".to_string());
        }
        days.push(1);
    }
    config.weekly_days = days;
    config.every_days = config.every_days.clamp(1, 30);
    config.every_hours = config.every_hours.clamp(1, 168);
    config.cooldown_hours = config.cooldown_hours.clamp(1, 168);

    for rule in config.providers.values_mut() {
        if rule.account_scope != "selected" {
            rule.account_scope = "all_enabled".to_string();
        }
        rule.account_ids.retain(|id| !id.trim().is_empty());
        rule.account_ids.sort();
        rule.account_ids.dedup();
        rule.targets.retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
    }
    Ok(config)
}

pub fn load_config() -> WarmupConfig {
    access::kv_get(CONFIG_KV_KEY)
        .and_then(|text| serde_json::from_str::<WarmupConfig>(&text).ok())
        .and_then(|cfg| normalize_config(cfg).ok())
        .unwrap_or_default()
}

pub fn save_config(config: WarmupConfig) -> Result<WarmupConfig, String> {
    let normalized = normalize_config(config)?;
    let text = serde_json::to_string(&normalized)
        .map_err(|error| format!("账号预热配置序列化失败：{error}"))?;
    access::kv_put(CONFIG_KV_KEY, &text);
    // 重算排期并写回状态
    update_state(|state| {
        let now = logging::now_ms();
        state.next_run_at = compute_next_run_at(&normalized, state.last_auto_run_at, now).unwrap_or(0);
    });
    crate::server::core::cloud_sync::auto_sync::notify_change();
    Ok(normalized)
}

pub fn set_enabled(enabled: bool) -> Result<WarmupConfig, String> {
    let mut cfg = load_config();
    cfg.enabled = enabled;
    save_config(cfg)
}

pub fn load_state() -> WarmupState {
    let _guard = state_lock().lock().ok();
    access::kv_get(STATE_KV_KEY)
        .and_then(|text| serde_json::from_str::<WarmupState>(&text).ok())
        .unwrap_or_default()
}

pub fn update_state<F: FnOnce(&mut WarmupState)>(f: F) -> WarmupState {
    let _guard = state_lock().lock().ok();
    let mut state = access::kv_get(STATE_KV_KEY)
        .and_then(|text| serde_json::from_str::<WarmupState>(&text).ok())
        .unwrap_or_default();
    f(&mut state);
    // 清理超过 30 天的旧冷却项
    let cutoff = logging::now_ms().saturating_sub(30 * 86_400_000);
    state.cooldowns.retain(|_, ts| *ts >= cutoff);
    if let Ok(text) = serde_json::to_string(&state) {
        access::kv_put(STATE_KV_KEY, &text);
    }
    state
}

fn weekday_label(day: u8) -> &'static str {
    match day {
        1 => "周一",
        2 => "周二",
        3 => "周三",
        4 => "周四",
        5 => "周五",
        6 => "周六",
        0 => "周日",
        _ => "",
    }
}

pub fn schedule_summary(cfg: &WarmupConfig) -> String {
    if !cfg.enabled {
        return "自动预热已关闭".to_string();
    }
    let win = cfg.window_target.label();
    match cfg.schedule_mode {
        WarmupScheduleMode::OnReset => {
            format!("满额自动触发（{win} · 冷却 {}h）", cfg.cooldown_hours)
        }
        WarmupScheduleMode::Weekly => {
            let days = cfg
                .weekly_days
                .iter()
                .map(|d| weekday_label(*d))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("、");
            if days.is_empty() {
                format!("按周 {} · {win}", cfg.run_time)
            } else {
                format!("每{days} {} · {win}", cfg.run_time)
            }
        }
        WarmupScheduleMode::Daily => {
            if cfg.every_days <= 1 {
                format!("每天 {} · {win}", cfg.run_time)
            } else {
                format!("每 {} 天 {} · {win}", cfg.every_days, cfg.run_time)
            }
        }
        WarmupScheduleMode::Hourly => {
            format!("每 {} 小时 · {win}", cfg.every_hours)
        }
    }
}

/// 计算下一次定时执行时间戳（毫秒）。`OnReset` 模式由 5 分钟后台巡检驱动，返回 None。
pub fn compute_next_run_at(cfg: &WarmupConfig, last_auto_run_at: i64, now_ms: i64) -> Option<i64> {
    if !cfg.enabled {
        return None;
    }
    match cfg.schedule_mode {
        WarmupScheduleMode::OnReset => None,
        WarmupScheduleMode::Hourly => {
            let step_ms = i64::from(cfg.every_hours.max(1)) * 3_600_000;
            if last_auto_run_at > 0 {
                let candidate = last_auto_run_at.saturating_add(step_ms);
                Some(if candidate > now_ms { candidate } else { now_ms })
            } else {
                Some(now_ms.saturating_add(step_ms))
            }
        }
        WarmupScheduleMode::Daily => {
            let (hour, minute) = parse_hhmm(&cfg.run_time).unwrap_or((8, 0));
            let target_time = NaiveTime::from_hms_opt(hour, minute, 0)?;
            let now_dt = Local.timestamp_millis_opt(now_ms).single()?;
            let step_days = i64::from(cfg.every_days.max(1));
            let base_date = if last_auto_run_at > 0 {
                let last_dt = Local.timestamp_millis_opt(last_auto_run_at).single()?;
                let next_date = last_dt.date_naive() + chrono::Duration::days(step_days);
                if next_date > now_dt.date_naive() {
                    next_date
                } else {
                    now_dt.date_naive()
                }
            } else {
                now_dt.date_naive()
            };
            let mut candidate_date = base_date;
            for _ in 0..=32 {
                let naive = candidate_date.and_time(target_time);
                if let Some(local_dt) = Local.from_local_datetime(&naive).earliest() {
                    let ts = local_dt.timestamp_millis();
                    if ts > now_ms {
                        return Some(ts);
                    }
                }
                candidate_date += chrono::Duration::days(1);
            }
            None
        }
        WarmupScheduleMode::Weekly => {
            if cfg.weekly_days.is_empty() {
                return None;
            }
            let (hour, minute) = parse_hhmm(&cfg.run_time).unwrap_or((8, 0));
            let target_time = NaiveTime::from_hms_opt(hour, minute, 0)?;
            let now_dt = Local.timestamp_millis_opt(now_ms).single()?;
            let mut date = now_dt.date_naive();
            for _ in 0..=14 {
                let dow = date.weekday().num_days_from_sunday() as u8;
                if cfg.weekly_days.contains(&dow) {
                    let naive = date.and_time(target_time);
                    if let Some(local_dt) = Local.from_local_datetime(&naive).earliest() {
                        let ts = local_dt.timestamp_millis();
                        if ts > now_ms {
                            return Some(ts);
                        }
                    }
                }
                date += chrono::Duration::days(1);
            }
            None
        }
    }
}

pub fn task_card_json(running: bool) -> Value {
    let cfg = load_config();
    let state = load_state();
    let now = logging::now_ms();
    let next_run_at = if cfg.enabled {
        let stored = state.next_run_at;
        let computed = if stored > now {
            Some(stored)
        } else {
            compute_next_run_at(&cfg, state.last_auto_run_at, now)
        };
        computed.map(|ts| json!(ts)).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let ts_or_null = |v: i64| if v > 0 { json!(v) } else { Value::Null };
    json!({
        "id": super::TASK_ID,
        "label": "账号预热",
        "description": "按周期或满额状态发送极简对话，提前启动每周或 5 小时重置倒计时。",
        "unit": "minutes",
        "runner": "backend",
        "enabled": cfg.enabled,
        "interval": i64::from(cfg.every_hours) * 60,
        "min": 60,
        "max": 10080,
        "defaultInterval": 300,
        "running": running,
        "lastRunAt": ts_or_null(state.last_run_at),
        "lastAttemptAt": ts_or_null(state.last_run_at),
        "lastSuccessAt": ts_or_null(state.last_run_at),
        "lastResult": state.last_result,
        "lastError": state.last_error,
        "retryAt": Value::Null,
        "nextRunAt": next_run_at,
        "canRun": true,
        "scheduleSummary": schedule_summary(&cfg),
        "warmupConfig": cfg,
    })
}
