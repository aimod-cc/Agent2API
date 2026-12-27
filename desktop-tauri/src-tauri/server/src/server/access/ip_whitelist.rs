//! 全局 IP 白名单（Issue #1146）：支持按管理面板 / 网关面 / 全局生效、IPv4/IPv6 CIDR、
//! 本机回环豁免、环境变量只读合并、应急开关解锁与防自锁校验。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::access::{kv_get, kv_put, now_ms};
use crate::server::logging;
use crate::server::trusted_proxies::{normalize_ip, Cidr};

pub const KV_IP_WHITELIST_KEY: &str = "panelIpWhitelist";
pub const ENV_IP_WHITELIST_DISABLE: &str = "AGENT2API_IP_WHITELIST_DISABLE";
pub const ENV_IP_WHITELIST: &str = "AGENT2API_IP_WHITELIST";

const MAX_ENTRIES: usize = 500;
const BLOCK_LOG_COOLDOWN_MS: i64 = 60_000;
const MAX_TRACKED_LOG_IPS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpWhitelistScope {
    All,
    Panel,
    Gateway,
}

impl Default for IpWhitelistScope {
    fn default() -> Self {
        Self::All
    }
}

impl IpWhitelistScope {
    pub fn covers_panel(self) -> bool {
        matches!(self, Self::All | Self::Panel)
    }

    pub fn covers_gateway(self) -> bool {
        matches!(self, Self::All | Self::Gateway)
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "panel" => Some(Self::Panel),
            "gateway" => Some(Self::Gateway),
            _ => None,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpWhitelistSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub scope: IpWhitelistScope,
    #[serde(default = "default_true")]
    pub exempt_loopback: bool,
}

impl Default for IpWhitelistSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            scope: IpWhitelistScope::All,
            exempt_loopback: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpWhitelistEntry {
    pub cidr: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    #[serde(default)]
    settings: IpWhitelistSettings,
    #[serde(default)]
    entries: Vec<IpWhitelistEntry>,
}

struct CompiledEntry {
    entry: IpWhitelistEntry,
    cidr: Cidr,
}

#[derive(Default)]
struct RuntimeState {
    settings: IpWhitelistSettings,
    entries: Vec<CompiledEntry>,
    env_entries: Vec<String>,
    env_cidrs: Vec<Cidr>,
    env_disabled: bool,
    last_logged_at: HashMap<IpAddr, i64>,
}

static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();

fn state() -> &'static Mutex<RuntimeState> {
    STATE.get_or_init(|| Mutex::new(RuntimeState::default()))
}

fn env_disable_flag(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("on")
    )
}

fn parse_env_entries(raw: &str) -> (Vec<String>, Vec<Cidr>, Vec<String>) {
    let mut labels = Vec::new();
    let mut cidrs = Vec::new();
    let mut invalid = Vec::new();
    for token in raw.split(|ch: char| ch == ',' || ch == ';' || ch.is_whitespace()) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        match normalize_cidr_token(trimmed) {
            Some((normalized, cidr)) => {
                if !cidrs.contains(&cidr) {
                    labels.push(normalized);
                    cidrs.push(cidr);
                }
            }
            None => invalid.push(trimmed.to_string()),
        }
    }
    (labels, cidrs, invalid)
}

fn normalize_cidr_token(raw: &str) -> Option<(String, Cidr)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cidr = Cidr::parse(trimmed)?;
    if trimmed.contains('/') {
        let (ip_part, prefix_part) = trimmed.split_once('/')?;
        let ip = normalize_ip(ip_part.trim().parse::<IpAddr>().ok()?);
        let prefix = prefix_part.trim().parse::<u8>().ok()?;
        Some((format!("{ip}/{prefix}"), cidr))
    } else {
        let ip = normalize_ip(trimmed.parse::<IpAddr>().ok()?);
        Some((ip.to_string(), cidr))
    }
}

fn persist(runtime: &RuntimeState) {
    let payload = PersistedState {
        settings: runtime.settings.clone(),
        entries: runtime.entries.iter().map(|item| item.entry.clone()).collect(),
    };
    if let Ok(text) = serde_json::to_string(&payload) {
        kv_put(KV_IP_WHITELIST_KEY, &text);
    }
}

fn allow_with(
    settings: &IpWhitelistSettings,
    entries: &[Cidr],
    env_cidrs: &[Cidr],
    env_disabled: bool,
    source: IpAddr,
    is_gateway_route: bool,
) -> bool {
    if env_disabled || !settings.enabled {
        return true;
    }
    if is_gateway_route {
        if !settings.scope.covers_gateway() {
            return true;
        }
    } else if !settings.scope.covers_panel() {
        return true;
    }
    let ip = normalize_ip(source);
    if settings.exempt_loopback && ip.is_loopback() {
        return true;
    }
    entries.iter().any(|cidr| cidr.contains(ip))
        || env_cidrs.iter().any(|cidr| cidr.contains(ip))
}

fn check_next_state_safe(
    next_settings: &IpWhitelistSettings,
    next_cidrs: &[Cidr],
    env_cidrs: &[Cidr],
    env_disabled: bool,
    requester_ip: Option<IpAddr>,
    is_local_session: bool,
) -> Result<(), String> {
    if next_settings.enabled && next_cidrs.is_empty() && env_cidrs.is_empty() {
        return Err(
            "启用 IP 白名单前请至少添加一条 IP 或 CIDR 规则（或通过 AGENT2API_IP_WHITELIST 环境变量配置）"
                .to_string(),
        );
    }
    if !is_local_session && !env_disabled && next_settings.enabled && next_settings.scope.covers_panel() {
        if let Some(ip) = requester_ip.map(normalize_ip) {
            if !allow_with(next_settings, next_cidrs, env_cidrs, env_disabled, ip, false) {
                return Err(format!(
                    "当前操作会拦截你正在使用的 IP（{ip}），请先将该 IP 或所属网段加入白名单，或开启「豁免本机回环」"
                ));
            }
        }
    }
    Ok(())
}

/// 启动或整库恢复时从 `kv` 与环境变量载入 IP 白名单配置。
pub fn load() {
    let parsed = kv_get(KV_IP_WHITELIST_KEY)
        .and_then(|text| serde_json::from_str::<PersistedState>(&text).ok());
    let env_disabled = env_disable_flag(std::env::var(ENV_IP_WHITELIST_DISABLE).ok().as_deref());
    let raw_env_list = std::env::var(ENV_IP_WHITELIST).unwrap_or_default();
    let (env_entries, env_cidrs, invalid) = parse_env_entries(&raw_env_list);
    for item in &invalid {
        logging::log(
            "[Security]",
            &format!("⚠️  {ENV_IP_WHITELIST} 包含无效 IP/CIDR，已忽略: {item}"),
        );
    }
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.env_disabled = env_disabled;
    runtime.env_entries = env_entries;
    runtime.env_cidrs = env_cidrs;
    runtime.last_logged_at.clear();
    runtime.entries.clear();
    if let Some(saved) = parsed {
        runtime.settings = saved.settings;
        for entry in saved.entries {
            if let Some((normalized, cidr)) = normalize_cidr_token(&entry.cidr) {
                if !runtime.entries.iter().any(|existing| existing.cidr == cidr) {
                    runtime.entries.push(CompiledEntry {
                        entry: IpWhitelistEntry {
                            cidr: normalized,
                            note: entry.note,
                            created_at: entry.created_at,
                        },
                        cidr,
                    });
                }
            }
        }
    } else {
        runtime.settings = IpWhitelistSettings::default();
    }
    if runtime.env_disabled {
        logging::log(
            "[Security]",
            &format!("⚠️  已设置 {ENV_IP_WHITELIST_DISABLE}，全局 IP 白名单临时旁路（应急解锁生效中）"),
        );
    }
}

/// 判断来源 IP 是否允许访问当前路由（`is_gateway_route = true` 表示网关转发面）。
pub fn is_allowed(source: IpAddr, is_gateway_route: bool) -> bool {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let entry_cidrs: Vec<Cidr> = runtime.entries.iter().map(|item| item.cidr).collect();
    allow_with(
        &runtime.settings,
        &entry_cidrs,
        &runtime.env_cidrs,
        runtime.env_disabled,
        source,
        is_gateway_route,
    )
}

/// 按来源 IP 限频记录白名单拦截日志，避免公网扫描刷爆日志表。
pub fn log_blocked(source: IpAddr, path: &str, is_gateway_route: bool) {
    let ip = normalize_ip(source);
    let now = now_ms();
    let should_log = {
        let mut runtime = match state().lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if runtime.last_logged_at.len() > MAX_TRACKED_LOG_IPS {
            runtime
                .last_logged_at
                .retain(|_, ts| now.saturating_sub(*ts) < BLOCK_LOG_COOLDOWN_MS);
        }
        match runtime.last_logged_at.get(&ip).copied() {
            Some(prev) if now.saturating_sub(prev) < BLOCK_LOG_COOLDOWN_MS => false,
            _ => {
                runtime.last_logged_at.insert(ip, now);
                true
            }
        }
    };
    if should_log {
        let target = if is_gateway_route { "网关接口" } else { "管理面" };
        logging::log(
            "[Security]",
            &format!("🛡️ 已拒绝非白名单 IP 访问{target}：{ip} {path}"),
        );
    }
}

fn snapshot_locked(runtime: &RuntimeState, client_ip: Option<IpAddr>) -> Value {
    let entries: Vec<IpWhitelistEntry> =
        runtime.entries.iter().map(|item| item.entry.clone()).collect();
    json!({
        "settings": runtime.settings,
        "entries": entries,
        "envEntries": runtime.env_entries,
        "envDisabled": runtime.env_disabled,
        "clientIp": client_ip.map(|ip| normalize_ip(ip).to_string()),
    })
}

pub fn snapshot(client_ip: Option<IpAddr>) -> Value {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    snapshot_locked(&runtime, client_ip)
}

pub fn update_settings(
    payload: &Value,
    requester_ip: Option<IpAddr>,
    is_local_session: bool,
) -> Result<Value, String> {
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut next = runtime.settings.clone();
    if let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) {
        next.enabled = enabled;
    }
    if let Some(scope_raw) = payload.get("scope").and_then(Value::as_str) {
        next.scope = IpWhitelistScope::parse(scope_raw)
            .ok_or_else(|| "白名单生效范围只能选择 all、panel 或 gateway".to_string())?;
    }
    if let Some(exempt) = payload.get("exemptLoopback").and_then(Value::as_bool) {
        next.exempt_loopback = exempt;
    }
    let cidrs: Vec<Cidr> = runtime.entries.iter().map(|item| item.cidr).collect();
    check_next_state_safe(
        &next,
        &cidrs,
        &runtime.env_cidrs,
        runtime.env_disabled,
        requester_ip,
        is_local_session,
    )?;
    runtime.settings = next;
    persist(&runtime);
    Ok(snapshot_locked(&runtime, requester_ip))
}

pub fn add_entry(cidr_raw: &str, note: Option<&str>) -> Result<IpWhitelistEntry, String> {
    let Some((normalized, cidr)) = normalize_cidr_token(cidr_raw) else {
        return Err("请输入有效的 IPv4、IPv6 地址或 CIDR 网段（如 192.168.1.0/24）".to_string());
    };
    let clean_note = note
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| text.chars().take(120).collect::<String>())
        .unwrap_or_default();
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if runtime.entries.len() >= MAX_ENTRIES {
        return Err(format!("IP 白名单最多支持 {MAX_ENTRIES} 条规则"));
    }
    if runtime.entries.iter().any(|existing| existing.cidr == cidr) {
        return Err("该 IP 或 CIDR 网段已在白名单中".to_string());
    }
    let entry = IpWhitelistEntry {
        cidr: normalized,
        note: clean_note,
        created_at: now_ms(),
    };
    runtime.entries.push(CompiledEntry {
        entry: entry.clone(),
        cidr,
    });
    persist(&runtime);
    Ok(entry)
}

pub fn remove_entry(
    cidr_raw: &str,
    requester_ip: Option<IpAddr>,
    is_local_session: bool,
) -> Result<bool, String> {
    let Some((_, target)) = normalize_cidr_token(cidr_raw) else {
        return Err("请输入有效的 IPv4、IPv6 地址或 CIDR 网段".to_string());
    };
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(pos) = runtime.entries.iter().position(|item| item.cidr == target) else {
        return Ok(false);
    };
    let remaining_cidrs: Vec<Cidr> = runtime
        .entries
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx != pos)
        .map(|(_, item)| item.cidr)
        .collect();
    check_next_state_safe(
        &runtime.settings,
        &remaining_cidrs,
        &runtime.env_cidrs,
        runtime.env_disabled,
        requester_ip,
        is_local_session,
    )?;
    runtime.entries.remove(pos);
    persist(&runtime);
    Ok(true)
}

pub fn clear_all(requester_ip: Option<IpAddr>, is_local_session: bool) -> Result<usize, String> {
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    check_next_state_safe(
        &runtime.settings,
        &[],
        &runtime.env_cidrs,
        runtime.env_disabled,
        requester_ip,
        is_local_session,
    )?;
    let count = runtime.entries.len();
    runtime.entries.clear();
    persist(&runtime);
    Ok(count)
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

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn cidr_ipv4_mapped_scope_and_loopback_matching() {
        let (_, cidr_v4) = normalize_cidr_token("192.168.10.5/24").unwrap();
        let (_, cidr_v6) = normalize_cidr_token("2001:db8::/32").unwrap();
        let entries = vec![cidr_v4, cidr_v6];

        let all = IpWhitelistSettings {
            enabled: true,
            scope: IpWhitelistScope::All,
            exempt_loopback: true,
        };
        assert!(allow_with(&all, &entries, &[], false, ip("192.168.10.99"), false));
        assert!(allow_with(&all, &entries, &[], false, ip("::ffff:192.168.10.99"), true));
        assert!(allow_with(&all, &entries, &[], false, ip("2001:db8:1::2"), true));
        assert!(allow_with(&all, &entries, &[], false, ip("127.0.0.1"), false));
        assert!(allow_with(&all, &entries, &[], false, ip("::1"), true));
        assert!(!allow_with(&all, &entries, &[], false, ip("203.0.113.5"), false));
        assert!(!allow_with(&all, &entries, &[], false, ip("203.0.113.5"), true));

        // 关闭本机回环豁免后，回环也受白名单约束
        let no_lo = IpWhitelistSettings {
            enabled: true,
            scope: IpWhitelistScope::All,
            exempt_loopback: false,
        };
        assert!(!allow_with(&no_lo, &entries, &[], false, ip("127.0.0.1"), false));

        // scope = panel 仅拦面板，放行网关
        let panel_only = IpWhitelistSettings {
            enabled: true,
            scope: IpWhitelistScope::Panel,
            exempt_loopback: true,
        };
        assert!(!allow_with(&panel_only, &entries, &[], false, ip("203.0.113.5"), false));
        assert!(allow_with(&panel_only, &entries, &[], false, ip("203.0.113.5"), true));

        // scope = gateway 仅拦网关，放行面板
        let gw_only = IpWhitelistSettings {
            enabled: true,
            scope: IpWhitelistScope::Gateway,
            exempt_loopback: true,
        };
        assert!(allow_with(&gw_only, &entries, &[], false, ip("203.0.113.5"), false));
        assert!(!allow_with(&gw_only, &entries, &[], false, ip("203.0.113.5"), true));
    }

    #[test]
    fn env_entries_and_emergency_disable_work() {
        let (labels, env_cidrs, invalid) =
            parse_env_entries("10.0.0.0/8, ::ffff:203.0.113.5, bad-ip");
        assert_eq!(labels, vec!["10.0.0.0/8", "203.0.113.5"]);
        assert_eq!(invalid, vec!["bad-ip"]);

        let settings = IpWhitelistSettings {
            enabled: true,
            scope: IpWhitelistScope::All,
            exempt_loopback: false,
        };
        assert!(allow_with(&settings, &[], &env_cidrs, false, ip("10.1.2.3"), true));
        assert!(allow_with(
            &settings,
            &[],
            &env_cidrs,
            false,
            IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xcb00, 0x7105)),
            false
        ));
        assert!(!allow_with(&settings, &[], &env_cidrs, false, ip("8.8.8.8"), false));
        assert!(allow_with(&settings, &[], &env_cidrs, true, ip("8.8.8.8"), false));
        assert!(env_disable_flag(Some("1")));
        assert!(env_disable_flag(Some("true")));
        assert!(!env_disable_flag(Some("0")));
        assert!(!env_disable_flag(None));
    }

    #[test]
    fn anti_lockout_blocks_empty_enable_and_self_removal() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        let me = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10));

        // 列表为空时禁止启用
        assert!(update_settings(&json!({ "enabled": true }), Some(me), false).is_err());

        // 添加其他 IP 后，远程管理员尝试启用应被防自锁拒绝；本机桌面会话允许
        add_entry("198.51.100.0/24", Some("办公室")).unwrap();
        assert!(update_settings(&json!({ "enabled": true }), Some(me), false).is_err());

        // 添加自身 IP 后可启用
        add_entry("203.0.113.10", Some("当前设备")).unwrap();
        assert!(update_settings(&json!({ "enabled": true }), Some(me), false).is_ok());
        assert!(!is_allowed(ip("8.8.8.8"), false));
        assert!(is_allowed(me, false));

        // 不能删除会导致自己被锁定的规则，也不能清空
        assert!(remove_entry("203.0.113.10", Some(me), false).is_err());
        assert!(clear_all(Some(me), false).is_err());

        // 关闭白名单后可清空
        assert!(update_settings(&json!({ "enabled": false }), Some(me), false).is_ok());
        assert_eq!(clear_all(Some(me), false).unwrap(), 2);
    }
}
