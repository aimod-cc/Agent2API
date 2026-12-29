//! 面板登录防爆破与 IP 黑名单（Fail2ban 风格，支持递增封禁与落库持久化）。
//!
//! ── 设计要点 ──────────────────────────────────────────────────
//!   · 默认开启：同一来源 IP 连续登录失败 5 次自动封禁 5 分钟；
//!   · 递增封禁（默认开启）：24 小时窗口内反复触发自动封禁时按 3 倍递增
//!     （5 分钟 → 15 分钟 → 45 分钟 → 135 分钟… 封顶 24 小时）；
//!   · 封禁范围可配：默认仅拦截管理面板登录与管理接口（不影响 `/v1/*`
//!     模型转发），也可按需切换为连同 `/v1/*` 一起拦截；
//!   · 本机回环豁免（默认开启）：`127.0.0.1` / `::1` 不参与自动封禁，
//!     避免反向代理未配置 `AGENT2API_TRUSTED_PROXIES` 时把管理员自己锁死；
//!   · 落库持久化：配置、当前封禁列表与递增次数记录统一存进 `kv` 保留键
//!     `panelIpBlacklist`（重启不丢失，过期条目自动清理）。

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::access::{kv_get, kv_put, now_ms};
use crate::server::trusted_proxies::normalize_ip;

pub const KV_IP_BLACKLIST_KEY: &str = "panelIpBlacklist";

pub const DEFAULT_MAX_FAILURES: u32 = 5;
pub const MIN_MAX_FAILURES: u32 = 1;
pub const MAX_MAX_FAILURES: u32 = 100;

pub const DEFAULT_BAN_MINUTES: u64 = 5;
pub const MIN_BAN_MINUTES: u64 = 1;
pub const MAX_BAN_MINUTES: u64 = 43_200; // 30 天

pub const DEFAULT_GATEWAY_MAX_FAILURES: u32 = 20;
pub const MIN_GATEWAY_MAX_FAILURES: u32 = 3;
pub const MAX_GATEWAY_MAX_FAILURES: u32 = 500;

pub const DEFAULT_GATEWAY_WINDOW_SECONDS: u64 = 300;
pub const MIN_GATEWAY_WINDOW_SECONDS: u64 = 60;
pub const MAX_GATEWAY_WINDOW_SECONDS: u64 = 3600;

pub const DEFAULT_GATEWAY_BAN_MINUTES: u64 = 15;
pub const MIN_GATEWAY_BAN_MINUTES: u64 = 1;
pub const MAX_GATEWAY_BAN_MINUTES: u64 = 10_080; // 7 天

const MAX_TRACKED_GATEWAY_IPS: usize = 4096;

/// 递增封禁的最高自动封禁时长（分钟；若用户将基础时长设得更高，则以基础时长为上限）。
pub const PROGRESSIVE_CAP_MINUTES: u64 = 24 * 60;
/// 递增计数的观察窗口（24 小时内再次触发才递增，否则从第 1 次重新计算）。
const STRIKE_WINDOW_MS: i64 = 24 * 3600 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpBanScope {
    Panel,
    All,
}

impl Default for IpBanScope {
    fn default() -> Self {
        Self::Panel
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpBanSource {
    Auto,
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpBlacklistSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_max_failures")]
    pub max_failures: u32,
    #[serde(default = "default_ban_minutes")]
    pub ban_minutes: u64,
    #[serde(default = "default_true")]
    pub progressive: bool,
    #[serde(default)]
    pub scope: IpBanScope,
    #[serde(default = "default_true")]
    pub exempt_loopback: bool,
    #[serde(default = "default_true")]
    pub gateway_auth_enabled: bool,
    #[serde(default = "default_gateway_max_failures")]
    pub gateway_max_failures: u32,
    #[serde(default = "default_gateway_window_seconds")]
    pub gateway_window_seconds: u64,
    #[serde(default = "default_gateway_ban_minutes")]
    pub gateway_ban_minutes: u64,
}

fn default_true() -> bool {
    true
}

fn default_max_failures() -> u32 {
    DEFAULT_MAX_FAILURES
}

fn default_ban_minutes() -> u64 {
    DEFAULT_BAN_MINUTES
}

fn default_gateway_max_failures() -> u32 {
    DEFAULT_GATEWAY_MAX_FAILURES
}

fn default_gateway_window_seconds() -> u64 {
    DEFAULT_GATEWAY_WINDOW_SECONDS
}

fn default_gateway_ban_minutes() -> u64 {
    DEFAULT_GATEWAY_BAN_MINUTES
}

impl Default for IpBlacklistSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_failures: DEFAULT_MAX_FAILURES,
            ban_minutes: DEFAULT_BAN_MINUTES,
            progressive: true,
            scope: IpBanScope::Panel,
            exempt_loopback: true,
            gateway_auth_enabled: true,
            gateway_max_failures: DEFAULT_GATEWAY_MAX_FAILURES,
            gateway_window_seconds: DEFAULT_GATEWAY_WINDOW_SECONDS,
            gateway_ban_minutes: DEFAULT_GATEWAY_BAN_MINUTES,
        }
    }
}

impl IpBlacklistSettings {
    pub fn normalized(mut self) -> Self {
        self.max_failures = self.max_failures.clamp(MIN_MAX_FAILURES, MAX_MAX_FAILURES);
        self.ban_minutes = self.ban_minutes.clamp(MIN_BAN_MINUTES, MAX_BAN_MINUTES);
        self.gateway_max_failures = self
            .gateway_max_failures
            .clamp(MIN_GATEWAY_MAX_FAILURES, MAX_GATEWAY_MAX_FAILURES);
        self.gateway_window_seconds = self
            .gateway_window_seconds
            .clamp(MIN_GATEWAY_WINDOW_SECONDS, MAX_GATEWAY_WINDOW_SECONDS);
        self.gateway_ban_minutes = self
            .gateway_ban_minutes
            .clamp(MIN_GATEWAY_BAN_MINUTES, MAX_GATEWAY_BAN_MINUTES);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpBlacklistEntry {
    pub ip: String,
    pub source: IpBanSource,
    pub reason: String,
    pub banned_at: i64,
    /// `None` 表示永久封禁；`Some(ms)` 表示到期时间戳（毫秒）。
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub strikes: u32,
    /// 由网关 401 爆破触发的封禁置 `true`，即使全局 `scope == panel` 也会拦截网关面。
    #[serde(default)]
    pub block_gateway: bool,
    /// 是否拦截管理面板路由（默认 `true`；仅网关 401 自动封禁时为 `false`，避免 API Key 报错连坐管理面板）。
    #[serde(default = "default_true")]
    pub block_panel: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StrikeRecord {
    strikes: u32,
    last_banned_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    #[serde(default)]
    settings: IpBlacklistSettings,
    #[serde(default)]
    entries: Vec<IpBlacklistEntry>,
    #[serde(default)]
    strikes: HashMap<String, StrikeRecord>,
}

#[derive(Default)]
struct RuntimeState {
    settings: IpBlacklistSettings,
    entries: HashMap<IpAddr, IpBlacklistEntry>,
    strikes: HashMap<IpAddr, StrikeRecord>,
    /// 连续失败计数（纯内存，登录成功 / 触发封禁 / 手动解封后清零）。
    failures: HashMap<IpAddr, u32>,
    /// 网关 401 滑动窗口失败时间戳（纯内存，认证成功 / 触发封禁 / 解封后清零）。
    gateway_failures: HashMap<IpAddr, VecDeque<i64>>,
}

static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();

fn state() -> &'static Mutex<RuntimeState> {
    STATE.get_or_init(|| Mutex::new(RuntimeState::default()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedInfo {
    pub ip: IpAddr,
    pub source: IpBanSource,
    pub reason: String,
    pub banned_at: i64,
    pub expires_at: Option<i64>,
    pub remaining_seconds: Option<u64>,
    pub total_seconds: Option<u64>,
    pub strikes: u32,
}

/// 判断识别到的客户端 IP 是否属于内网/网桥/回环地址（用于前端提醒 Docker 反向代理透传真实 IP）。
pub fn is_private_or_internal_ip(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
            v4.is_private() || v4.is_loopback() || v4.is_link_local() || is_cgnat
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            let is_ula = (first & 0xfe00) == 0xfc00;
            let is_link_local = (first & 0xffc0) == 0xfe80;
            v6.is_loopback() || is_ula || is_link_local
        }
    }
}

/// 构造给前端全屏封禁遮罩展示的结构化封禁详情。
pub fn blocked_detail_json(info: &BlockedInfo) -> Value {
    json!({
        "ip": info.ip.to_string(),
        "source": info.source,
        "reason": info.reason,
        "permanent": info.expires_at.is_none(),
        "bannedAt": info.banned_at,
        "expiresAt": info.expires_at,
        "remainingSeconds": info.remaining_seconds,
        "totalSeconds": info.total_seconds,
        "strikes": info.strikes,
        "isPrivateIp": is_private_or_internal_ip(info.ip),
    })
}

fn merge_expires_at(existing: Option<i64>, next: Option<i64>) -> Option<i64> {
    match (existing, next) {
        (None, _) | (_, None) => None,
        (Some(a), Some(b)) => Some(a.max(b)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureOutcome {
    Disabled,
    ExemptLoopback,
    Recorded { failures: u32, remaining: u32 },
    Banned { duration_minutes: u64, strikes: u32 },
}

/// 按基础时长与触发次数计算本次封禁时长（分钟）。
/// 递增模式按 3^(strikes - 1) 倍增长，上限 24 小时（或用户设定的更高基础时长）。
pub fn compute_ban_minutes(base_minutes: u64, progressive: bool, strikes: u32) -> u64 {
    let base = base_minutes.clamp(MIN_BAN_MINUTES, MAX_BAN_MINUTES);
    if !progressive || strikes <= 1 {
        return base;
    }
    let exp = strikes.saturating_sub(1).min(12);
    let factor = 3u64.saturating_pow(exp);
    let cap = base.max(PROGRESSIVE_CAP_MINUTES);
    base.saturating_mul(factor).min(cap)
}

pub fn format_blocked_message(info: &BlockedInfo) -> String {
    match info.remaining_seconds {
        None => "当前 IP 已被管理员永久封禁".to_string(),
        Some(secs) if secs < 60 => format!("当前 IP 已被封禁，请 {} 秒后再试", secs.max(1)),
        Some(secs) => {
            let mins = secs.div_ceil(60);
            format!("当前 IP 已被封禁，请 {mins} 分钟后再试")
        }
    }
}

fn prune_expired(runtime: &mut RuntimeState, now: i64) -> bool {
    let before_entries = runtime.entries.len();
    runtime
        .entries
        .retain(|_, entry| entry.expires_at.is_none_or(|until| until > now));
    let before_strikes = runtime.strikes.len();
    runtime
        .strikes
        .retain(|_, record| now.saturating_sub(record.last_banned_at) <= STRIKE_WINDOW_MS);
    if runtime.gateway_failures.len() > MAX_TRACKED_GATEWAY_IPS {
        let window_ms = (runtime.settings.gateway_window_seconds as i64).saturating_mul(1000);
        runtime.gateway_failures.retain(|_, queue| {
            while queue
                .front()
                .is_some_and(|ts| now.saturating_sub(*ts) > window_ms)
            {
                queue.pop_front();
            }
            !queue.is_empty()
        });
    }
    runtime.entries.len() != before_entries || runtime.strikes.len() != before_strikes
}

fn persist(runtime: &RuntimeState) {
    let mut entries: Vec<IpBlacklistEntry> = runtime.entries.values().cloned().collect();
    entries.sort_by(|a, b| b.banned_at.cmp(&a.banned_at).then_with(|| a.ip.cmp(&b.ip)));
    let strikes: HashMap<String, StrikeRecord> = runtime
        .strikes
        .iter()
        .map(|(ip, rec)| (ip.to_string(), rec.clone()))
        .collect();
    let payload = PersistedState {
        settings: runtime.settings.clone(),
        entries,
        strikes,
    };
    if let Ok(text) = serde_json::to_string(&payload) {
        kv_put(KV_IP_BLACKLIST_KEY, &text);
    }
}

/// 启动或整库恢复时从 `kv` 载入配置与封禁记录。
pub fn load() {
    let now = now_ms();
    let parsed = kv_get(KV_IP_BLACKLIST_KEY)
        .and_then(|text| serde_json::from_str::<PersistedState>(&text).ok());
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.failures.clear();
    runtime.gateway_failures.clear();
    runtime.entries.clear();
    runtime.strikes.clear();
    if let Some(saved) = parsed {
        runtime.settings = saved.settings.normalized();
        for entry in saved.entries {
            if let Ok(ip) = entry.ip.parse::<IpAddr>() {
                let ip = normalize_ip(ip);
                if entry.expires_at.is_none_or(|until| until > now) {
                    runtime.entries.insert(
                        ip,
                        IpBlacklistEntry {
                            ip: ip.to_string(),
                            ..entry
                        },
                    );
                }
            }
        }
        for (ip_text, rec) in saved.strikes {
            if let Ok(ip) = ip_text.parse::<IpAddr>() {
                if now.saturating_sub(rec.last_banned_at) <= STRIKE_WINDOW_MS {
                    runtime.strikes.insert(normalize_ip(ip), rec);
                }
            }
        }
    } else {
        runtime.settings = IpBlacklistSettings::default();
    }
}

pub fn get_settings() -> IpBlacklistSettings {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.settings.clone()
}

pub fn update_settings(payload: &Value) -> Result<IpBlacklistSettings, String> {
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut next = runtime.settings.clone();
    if let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) {
        next.enabled = enabled;
    }
    if let Some(max_failures) = payload.get("maxFailures").and_then(Value::as_u64) {
        if !(MIN_MAX_FAILURES as u64..=MAX_MAX_FAILURES as u64).contains(&max_failures) {
            return Err(format!(
                "连续失败次数必须在 {MIN_MAX_FAILURES}–{MAX_MAX_FAILURES} 之间"
            ));
        }
        next.max_failures = max_failures as u32;
    }
    if let Some(ban_minutes) = payload.get("banMinutes").and_then(Value::as_u64) {
        if !(MIN_BAN_MINUTES..=MAX_BAN_MINUTES).contains(&ban_minutes) {
            return Err(format!(
                "基础封禁时长必须在 {MIN_BAN_MINUTES}–{MAX_BAN_MINUTES} 分钟之间"
            ));
        }
        next.ban_minutes = ban_minutes;
    }
    if let Some(progressive) = payload.get("progressive").and_then(Value::as_bool) {
        next.progressive = progressive;
    }
    if let Some(scope) = payload.get("scope").and_then(Value::as_str) {
        next.scope = match scope.trim().to_ascii_lowercase().as_str() {
            "panel" => IpBanScope::Panel,
            "all" => IpBanScope::All,
            _ => return Err("封禁范围只能选择 panel 或 all".to_string()),
        };
    }
    if let Some(exempt) = payload.get("exemptLoopback").and_then(Value::as_bool) {
        next.exempt_loopback = exempt;
    }
    if let Some(enabled) = payload.get("gatewayAuthEnabled").and_then(Value::as_bool) {
        next.gateway_auth_enabled = enabled;
    }
    if let Some(max_failures) = payload.get("gatewayMaxFailures").and_then(Value::as_u64) {
        if !(MIN_GATEWAY_MAX_FAILURES as u64..=MAX_GATEWAY_MAX_FAILURES as u64)
            .contains(&max_failures)
        {
            return Err(format!(
                "网关认证失败阈值必须在 {MIN_GATEWAY_MAX_FAILURES}–{MAX_GATEWAY_MAX_FAILURES} 之间"
            ));
        }
        next.gateway_max_failures = max_failures as u32;
    }
    if let Some(window_secs) = payload.get("gatewayWindowSeconds").and_then(Value::as_u64) {
        if !(MIN_GATEWAY_WINDOW_SECONDS..=MAX_GATEWAY_WINDOW_SECONDS).contains(&window_secs) {
            return Err(format!(
                "网关统计窗口必须在 {MIN_GATEWAY_WINDOW_SECONDS}–{MAX_GATEWAY_WINDOW_SECONDS} 秒之间"
            ));
        }
        next.gateway_window_seconds = window_secs;
    }
    if let Some(ban_minutes) = payload.get("gatewayBanMinutes").and_then(Value::as_u64) {
        if !(MIN_GATEWAY_BAN_MINUTES..=MAX_GATEWAY_BAN_MINUTES).contains(&ban_minutes) {
            return Err(format!(
                "网关封禁时长必须在 {MIN_GATEWAY_BAN_MINUTES}–{MAX_GATEWAY_BAN_MINUTES} 分钟之间"
            ));
        }
        next.gateway_ban_minutes = ban_minutes;
    }
    runtime.settings = next.normalized();
    persist(&runtime);
    Ok(runtime.settings.clone())
}

/// 检查来源 IP 是否应被当前路由拦截。
/// `is_gateway_route = true` 表示 `/v1/*` 等模型转发路由；`false` 表示管理面板路由。
pub fn check_blocked(source: IpAddr, is_gateway_route: bool) -> Option<BlockedInfo> {
    let ip = normalize_ip(source);
    let now = now_ms();
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if prune_expired(&mut runtime, now) {
        persist(&runtime);
    }
    let entry = runtime.entries.get(&ip)?;
    if is_gateway_route {
        if !entry.block_gateway && runtime.settings.scope == IpBanScope::Panel {
            return None;
        }
    } else if !entry.block_panel {
        return None;
    }
    let remaining_seconds = entry
        .expires_at
        .map(|until| ((until - now).max(1) as u64).div_ceil(1000));
    let total_seconds = entry
        .expires_at
        .map(|until| ((until - entry.banned_at).max(1) as u64).div_ceil(1000));
    Some(BlockedInfo {
        ip,
        source: entry.source,
        reason: entry.reason.clone(),
        banned_at: entry.banned_at,
        expires_at: entry.expires_at,
        remaining_seconds,
        total_seconds,
        strikes: entry.strikes,
    })
}

/// 记录一次面板登录失败；达到阈值时按配置自动加入黑名单（支持递增封禁）。
pub fn record_login_failure(source: IpAddr) -> FailureOutcome {
    let ip = normalize_ip(source);
    let now = now_ms();
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    prune_expired(&mut runtime, now);

    if !runtime.settings.enabled {
        return FailureOutcome::Disabled;
    }
    if runtime.settings.exempt_loopback && ip.is_loopback() {
        return FailureOutcome::ExemptLoopback;
    }

    let threshold = runtime.settings.max_failures.max(MIN_MAX_FAILURES);
    let failures = {
        let count = runtime.failures.entry(ip).or_insert(0);
        *count = count.saturating_add(1);
        *count
    };

    if failures >= threshold {
        runtime.failures.remove(&ip);
        let strikes = if runtime.settings.progressive {
            runtime
                .strikes
                .get(&ip)
                .filter(|rec| now.saturating_sub(rec.last_banned_at) <= STRIKE_WINDOW_MS)
                .map(|rec| rec.strikes.saturating_add(1))
                .unwrap_or(1)
        } else {
            1
        };
        let duration_minutes = compute_ban_minutes(
            runtime.settings.ban_minutes,
            runtime.settings.progressive,
            strikes,
        );
        let expires_at = now.saturating_add((duration_minutes as i64).saturating_mul(60_000));
        let reason = if runtime.settings.progressive && strikes > 1 {
            format!("连续登录失败 {threshold} 次（第 {strikes} 次递增封禁）")
        } else {
            format!("连续登录失败 {threshold} 次")
        };
        runtime.strikes.insert(
            ip,
            StrikeRecord {
                strikes,
                last_banned_at: now,
            },
        );
        let existing = runtime.entries.get(&ip).cloned();
        let merged_source = match existing.as_ref().map(|e| e.source) {
            Some(IpBanSource::Manual) => IpBanSource::Manual,
            _ => IpBanSource::Auto,
        };
        let merged_expires_at = match &existing {
            Some(prev) => merge_expires_at(prev.expires_at, Some(expires_at)),
            None => Some(expires_at),
        };
        let merged_reason = match &existing {
            Some(prev) if prev.source == IpBanSource::Manual => prev.reason.clone(),
            _ => reason,
        };
        runtime.entries.insert(
            ip,
            IpBlacklistEntry {
                ip: ip.to_string(),
                source: merged_source,
                reason: merged_reason,
                banned_at: existing.as_ref().map_or(now, |prev| {
                    if prev.source == IpBanSource::Manual {
                        prev.banned_at
                    } else {
                        now
                    }
                }),
                expires_at: merged_expires_at,
                strikes,
                block_gateway: existing.as_ref().is_some_and(|prev| prev.block_gateway),
                block_panel: true,
            },
        );
        persist(&runtime);
        FailureOutcome::Banned {
            duration_minutes,
            strikes,
        }
    } else {
        FailureOutcome::Recorded {
            failures,
            remaining: threshold.saturating_sub(failures),
        }
    }
}

/// 登录成功：清空该来源的失败计数与递增封禁记录。
pub fn clear_login_failures(source: IpAddr) {
    let ip = normalize_ip(source);
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.failures.remove(&ip);
    if runtime.strikes.remove(&ip).is_some() {
        persist(&runtime);
    }
}

/// 记录一次网关 API Key 认证 401 失败；在滑动窗口内达到阈值时自动封禁该 IP 的网关访问。
/// 绝不用于 403/429 等已认证但权限/额度受限的响应。
pub fn record_gateway_auth_failure(source: IpAddr) -> FailureOutcome {
    let ip = normalize_ip(source);
    let now = now_ms();
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    prune_expired(&mut runtime, now);

    if !runtime.settings.gateway_auth_enabled {
        return FailureOutcome::Disabled;
    }
    if runtime.settings.exempt_loopback && ip.is_loopback() {
        return FailureOutcome::ExemptLoopback;
    }

    let threshold = runtime
        .settings
        .gateway_max_failures
        .clamp(MIN_GATEWAY_MAX_FAILURES, MAX_GATEWAY_MAX_FAILURES);
    let window_secs = runtime
        .settings
        .gateway_window_seconds
        .clamp(MIN_GATEWAY_WINDOW_SECONDS, MAX_GATEWAY_WINDOW_SECONDS);
    let window_ms = (window_secs as i64).saturating_mul(1000);
    let ban_minutes = runtime
        .settings
        .gateway_ban_minutes
        .clamp(MIN_GATEWAY_BAN_MINUTES, MAX_GATEWAY_BAN_MINUTES);

    let failures = {
        let queue = runtime.gateway_failures.entry(ip).or_default();
        while queue
            .front()
            .is_some_and(|ts| now.saturating_sub(*ts) > window_ms)
        {
            queue.pop_front();
        }
        queue.push_back(now);
        queue.len() as u32
    };

    if failures >= threshold {
        runtime.gateway_failures.remove(&ip);
        let expires_at = now.saturating_add((ban_minutes as i64).saturating_mul(60_000));
        let reason = format!("{window_secs} 秒内网关认证失败 {threshold} 次");
        let existing = runtime.entries.get(&ip).cloned();
        // 规则 1：仅网关 API Key 401 触发的自动封禁只拦截网关面（`block_panel: false`），
        // 不连坐管理面板；若该 IP 本身已有未到期的面板封禁或手动封禁，则保留原有面板封禁并叠加网关封禁。
        let next_entry = match existing {
            Some(prev) if prev.block_panel => IpBlacklistEntry {
                ip: ip.to_string(),
                source: prev.source,
                reason: prev.reason,
                banned_at: prev.banned_at,
                expires_at: merge_expires_at(prev.expires_at, Some(expires_at)),
                strikes: prev.strikes,
                block_gateway: true,
                block_panel: true,
            },
            _ => IpBlacklistEntry {
                ip: ip.to_string(),
                source: IpBanSource::Auto,
                reason,
                banned_at: now,
                expires_at: Some(expires_at),
                strikes: 1,
                block_gateway: true,
                block_panel: false,
            },
        };
        runtime.entries.insert(ip, next_entry);
        persist(&runtime);
        FailureOutcome::Banned {
            duration_minutes: ban_minutes,
            strikes: 1,
        }
    } else {
        FailureOutcome::Recorded {
            failures,
            remaining: threshold.saturating_sub(failures),
        }
    }
}

/// 网关认证成功一次即清零该来源的 401 滑动窗口计数。
pub fn clear_gateway_auth_failures(source: IpAddr) {
    let ip = normalize_ip(source);
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.gateway_failures.remove(&ip);
}

/// 手动将指定 IP 加入黑名单。`duration_minutes` 为 `None` 或 `Some(0)` 表示永久封禁。
pub fn ban_ip(
    ip_text: &str,
    duration_minutes: Option<u64>,
    reason: Option<&str>,
    requester_ip: Option<IpAddr>,
) -> Result<IpBlacklistEntry, String> {
    let parsed: IpAddr = ip_text
        .trim()
        .parse()
        .map_err(|_| "请输入有效的 IPv4 或 IPv6 地址".to_string())?;
    let ip = normalize_ip(parsed);
    if let Some(self_ip) = requester_ip.map(normalize_ip) {
        if self_ip == ip {
            return Err("不能封禁当前正在使用的 IP 地址".to_string());
        }
    }
    let now = now_ms();
    let expires_at = match duration_minutes {
        None | Some(0) => None,
        Some(mins) => {
            if mins > MAX_BAN_MINUTES {
                return Err(format!("封禁时长不能超过 {MAX_BAN_MINUTES} 分钟"));
            }
            Some(now.saturating_add((mins as i64).saturating_mul(60_000)))
        }
    };
    let clean_reason = reason
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| text.chars().take(120).collect::<String>())
        .unwrap_or_else(|| "管理员手动封禁".to_string());

    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let keep_gateway_block = runtime
        .entries
        .get(&ip)
        .is_some_and(|prev| prev.block_gateway && prev.expires_at.is_none_or(|until| until > now));
    let entry = IpBlacklistEntry {
        ip: ip.to_string(),
        source: IpBanSource::Manual,
        reason: clean_reason,
        banned_at: now,
        expires_at,
        strikes: 0,
        block_gateway: keep_gateway_block,
        block_panel: true,
    };
    runtime.entries.insert(ip, entry.clone());
    runtime.failures.remove(&ip);
    runtime.gateway_failures.remove(&ip);
    persist(&runtime);
    Ok(entry)
}

/// 解除指定 IP 的封禁，并清空其失败与递增计数。
pub fn unban_ip(ip_text: &str) -> Result<bool, String> {
    let parsed: IpAddr = ip_text
        .trim()
        .parse()
        .map_err(|_| "请输入有效的 IPv4 或 IPv6 地址".to_string())?;
    let ip = normalize_ip(parsed);
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let removed = runtime.entries.remove(&ip).is_some();
    runtime.failures.remove(&ip);
    runtime.gateway_failures.remove(&ip);
    let strike_removed = runtime.strikes.remove(&ip).is_some();
    if removed || strike_removed {
        persist(&runtime);
    }
    Ok(removed)
}

/// 清空全部封禁记录与递增计数。
pub fn clear_all() -> usize {
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let count = runtime.entries.len();
    runtime.entries.clear();
    runtime.failures.clear();
    runtime.gateway_failures.clear();
    runtime.strikes.clear();
    persist(&runtime);
    count
}

/// 生成供设置页展示的完整快照。
pub fn snapshot(client_ip: Option<IpAddr>) -> Value {
    let now = now_ms();
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if prune_expired(&mut runtime, now) {
        persist(&runtime);
    }
    let mut entries: Vec<Value> = runtime
        .entries
        .values()
        .map(|entry| {
            let remaining_seconds = entry
                .expires_at
                .map(|until| ((until - now).max(1) as u64).div_ceil(1000));
            json!({
                "ip": entry.ip,
                "source": entry.source,
                "reason": entry.reason,
                "bannedAt": entry.banned_at,
                "expiresAt": entry.expires_at,
                "remainingSeconds": remaining_seconds,
                "strikes": entry.strikes,
                "blockGateway": entry.block_gateway,
                "blockPanel": entry.block_panel,
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        let ta = a.get("bannedAt").and_then(Value::as_i64).unwrap_or(0);
        let tb = b.get("bannedAt").and_then(Value::as_i64).unwrap_or(0);
        tb.cmp(&ta)
    });
    json!({
        "settings": runtime.settings,
        "entries": entries,
        "clientIp": client_ip.map(|ip| normalize_ip(ip).to_string()),
        "progressiveCapMinutes": PROGRESSIVE_CAP_MINUTES,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_state() {
        let mut runtime = state().lock().unwrap_or_else(|e| e.into_inner());
        *runtime = RuntimeState::default();
    }

    #[test]
    fn progressive_duration_scales_and_caps_at_24h() {
        assert_eq!(compute_ban_minutes(5, true, 1), 5);
        assert_eq!(compute_ban_minutes(5, true, 2), 15);
        assert_eq!(compute_ban_minutes(5, true, 3), 45);
        assert_eq!(compute_ban_minutes(5, true, 4), 135);
        assert_eq!(compute_ban_minutes(5, true, 5), 405);
        assert_eq!(compute_ban_minutes(5, true, 6), 1215);
        assert_eq!(compute_ban_minutes(5, true, 7), 1440);
        // 关闭递增时恒定为基础时长
        assert_eq!(compute_ban_minutes(5, false, 3), 5);
    }

    #[test]
    fn loopback_is_exempt_by_default_and_can_be_toggled() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..10 {
            assert_eq!(record_login_failure(lo), FailureOutcome::ExemptLoopback);
        }
        assert!(check_blocked(lo, false).is_none());

        update_settings(&json!({ "exemptLoopback": false, "maxFailures": 2 })).unwrap();
        assert_eq!(
            record_login_failure(lo),
            FailureOutcome::Recorded {
                failures: 1,
                remaining: 1
            }
        );
        assert_eq!(
            record_login_failure(lo),
            FailureOutcome::Banned {
                duration_minutes: 5,
                strikes: 1
            }
        );
        assert!(check_blocked(lo, false).is_some());
    }

    #[test]
    fn auto_ban_progressive_strikes_and_scope_behavior() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        update_settings(&json!({ "maxFailures": 2, "banMinutes": 5, "progressive": true }))
            .unwrap();
        let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10));

        assert_eq!(
            record_login_failure(ip),
            FailureOutcome::Recorded {
                failures: 1,
                remaining: 1
            }
        );
        assert_eq!(
            record_login_failure(ip),
            FailureOutcome::Banned {
                duration_minutes: 5,
                strikes: 1
            }
        );
        // 默认 scope = panel：拦截面板，放行网关 /v1/*
        assert!(check_blocked(ip, false).is_some());
        assert!(check_blocked(ip, true).is_none());

        // 切换为 all：网关也一并拦截
        update_settings(&json!({ "scope": "all" })).unwrap();
        assert!(check_blocked(ip, true).is_some());

        // 模拟第一次封禁到期，再次触发应递增为 15 分钟（第 2 次）
        {
            let mut runtime = state().lock().unwrap_or_else(|e| e.into_inner());
            runtime.entries.remove(&ip);
        }
        record_login_failure(ip);
        assert_eq!(
            record_login_failure(ip),
            FailureOutcome::Banned {
                duration_minutes: 15,
                strikes: 2
            }
        );

        // 手动解封会同时清除封禁和递增计数
        assert!(unban_ip("203.0.113.10").unwrap());
        assert!(check_blocked(ip, false).is_none());
        record_login_failure(ip);
        assert_eq!(
            record_login_failure(ip),
            FailureOutcome::Banned {
                duration_minutes: 5,
                strikes: 1
            }
        );
    }

    #[test]
    fn manual_ban_prevents_self_lockout_and_supports_permanent() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        let me = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2));
        assert!(ban_ip("198.51.100.2", None, None, Some(me)).is_err());

        let entry = ban_ip("::ffff:198.51.100.9", None, Some("扫描器"), Some(me)).unwrap();
        assert_eq!(entry.ip, "198.51.100.9");
        assert!(entry.expires_at.is_none());
        let blocked = check_blocked(
            IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xc633, 0x6409)),
            false,
        )
        .unwrap();
        assert!(blocked.remaining_seconds.is_none());
        assert_eq!(format_blocked_message(&blocked), "当前 IP 已被管理员永久封禁");
        assert_eq!(clear_all(), 1);
        assert!(check_blocked(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9)), false).is_none());
    }

    #[test]
    fn gateway_auth_failure_blocks_gateway_even_with_panel_scope_and_resets_on_success() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        update_settings(&json!({
            "scope": "panel",
            "gatewayAuthEnabled": true,
            "gatewayMaxFailures": 3,
            "gatewayWindowSeconds": 120,
            "gatewayBanMinutes": 10
        }))
        .unwrap();
        let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42));
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);

        // 回环默认豁免
        assert_eq!(record_gateway_auth_failure(lo), FailureOutcome::ExemptLoopback);

        // 成功一次应清零计数
        assert_eq!(
            record_gateway_auth_failure(ip),
            FailureOutcome::Recorded { failures: 1, remaining: 2 }
        );
        assert_eq!(
            record_gateway_auth_failure(ip),
            FailureOutcome::Recorded { failures: 2, remaining: 1 }
        );
        clear_gateway_auth_failures(ip);
        assert_eq!(
            record_gateway_auth_failure(ip),
            FailureOutcome::Recorded { failures: 1, remaining: 2 }
        );
        assert_eq!(
            record_gateway_auth_failure(ip),
            FailureOutcome::Recorded { failures: 2, remaining: 1 }
        );
        assert_eq!(
            record_gateway_auth_failure(ip),
            FailureOutcome::Banned { duration_minutes: 10, strikes: 1 }
        );
        // 规则 1：即使 scope == panel，网关 401 爆破封禁也拦截网关面，且不连坐管理面板
        assert!(check_blocked(ip, true).is_some());
        assert!(check_blocked(ip, false).is_none());

        // 即便全局 scope 切为 all，纯网关 401 自动封禁也不连坐管理面板
        update_settings(&json!({ "scope": "all" })).unwrap();
        assert!(check_blocked(ip, true).is_some());
        assert!(check_blocked(ip, false).is_none());

        // 若该 IP 同时触发面板登录爆破，则叠加面板拦截并保留网关拦截
        update_settings(&json!({ "maxFailures": 1, "banMinutes": 5 })).unwrap();
        assert!(matches!(
            record_login_failure(ip),
            FailureOutcome::Banned { .. }
        ));
        assert!(check_blocked(ip, true).is_some());
        let panel_blocked = check_blocked(ip, false).unwrap();
        assert_eq!(panel_blocked.source, IpBanSource::Auto);
        assert!(panel_blocked.total_seconds.unwrap_or(0) >= 600);
    }

    #[test]
    fn blocked_detail_json_flags_private_and_public_ips() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        assert!(is_private_or_internal_ip(IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1))));
        assert!(is_private_or_internal_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(is_private_or_internal_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))));
        assert!(is_private_or_internal_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(is_private_or_internal_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_private_or_internal_ip(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42))));

        ban_ip("172.17.0.1", Some(15), Some("测试反代网桥"), None).unwrap();
        let blocked = check_blocked(IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1)), false).unwrap();
        let detail = blocked_detail_json(&blocked);
        assert_eq!(detail["ip"], "172.17.0.1");
        assert_eq!(detail["source"], "manual");
        assert_eq!(detail["permanent"], false);
        assert_eq!(detail["isPrivateIp"], true);
        assert!(detail["totalSeconds"].as_u64().unwrap_or(0) >= 899);
    }
}
