//! 管理面板登录安全入口（Issue #1132）：
//! 类似 1Panel / 宝塔的安全入口门禁，开启后未通过专属入口路径访问管理面板或登录边界接口时
//! 一律返回中性 `404 Not Found`，不暴露面板指纹，也不进入密码校验与安全失败日志。
//!
//! ── 双通道放行 ──────────────────────────────────────────────────
//!   · 浏览器通道：访问 `/<安全入口>`（或 `/<安全入口>/m`、`<安全入口>/login`）后，
//!     校验通过即下发 HttpOnly 通行 Cookie（`agent2api-panel-entry`，值为派生摘要，
//!     不含明文入口名；修改安全入口后旧 Cookie 立即全部作废），并 302 跳转至登录页/面板；
//!   · 客户端通道：桌面端远端连接与手机端 App 通过请求头 `x-panel-entry` 携带入口路径，
//!     Turnstile iframe（`GET /api/panel/turnstile`）额外接受 `?entry=` 查询参数。
//!
//! ── 环境变量与应急解锁 ──────────────────────────────────────────
//!   · `AGENT2API_PANEL_ENTRY`：由部署环境指定安全入口（生效后界面只读展示）；
//!   · `AGENT2API_PANEL_ENTRY_DISABLE`：置 `1`/`true`/`on` 临时跳过安全入口检查（忘记入口自救）。

use std::sync::{Mutex, OnceLock};

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::access::{constant_time_eq, cookie_values, kv_get, kv_put, random_hex, sha256_hex};
use crate::server::logging;

pub const KV_SAFE_ENTRY_KEY: &str = "panelSafeEntry";
pub const ENV_PANEL_ENTRY: &str = "AGENT2API_PANEL_ENTRY";
pub const ENV_PANEL_ENTRY_DISABLE: &str = "AGENT2API_PANEL_ENTRY_DISABLE";

pub const ENTRY_COOKIE: &str = "agent2api-panel-entry";
pub const ENTRY_HEADER: &str = "x-panel-entry";
const ENTRY_COOKIE_MAX_AGE_SECS: u64 = 30 * 24 * 3600;

pub const MIN_PATH_LEN: usize = 6;
pub const MAX_PATH_LEN: usize = 64;

const RESERVED_SEGMENTS: &[&str] = &[
    "api",
    "v1",
    "v1beta",
    "openai",
    "claude-desktop",
    "hermes",
    "auth",
    "oauth-callback",
    "health",
    "login",
    "logout",
    "index",
    "m",
    "mobile",
    "plugins",
    "skill",
    "mcp",
    "islands",
    "assets",
    "i18n",
    "css",
    "js",
    "docs",
    "docs-images",
    "favicon",
    "manifest",
    "sw",
    "robots",
    "sitemap",
    "static",
    "well-known",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryNavigation {
    Root,
    Mobile,
    Login,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafeEntrySettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub path: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    path: String,
    #[serde(default)]
    token_secret: String,
}

#[derive(Default)]
struct RuntimeState {
    settings: SafeEntrySettings,
    token_secret: String,
    env_override: Option<String>,
    env_disabled: bool,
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

/// 规范化并校验安全入口路径段（不含前导 `/`）。
pub fn normalize_entry_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('/').trim();
    if trimmed.is_empty() {
        return Err("请输入安全入口路径".to_string());
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err("安全入口仅支持单段路径，不能包含斜杠".to_string());
    }
    if trimmed.len() < MIN_PATH_LEN || trimmed.len() > MAX_PATH_LEN {
        return Err(format!(
            "安全入口长度需在 {MIN_PATH_LEN}～{MAX_PATH_LEN} 个字符之间"
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("安全入口仅支持英文字母、数字、连字符（-）和下划线（_）".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if RESERVED_SEGMENTS.contains(&lower.as_str()) {
        return Err(format!("「{trimmed}」为系统保留路径，请换一个自定义安全入口"));
    }
    Ok(trimmed.to_string())
}

fn ensure_secret(runtime: &mut RuntimeState) -> bool {
    if !runtime.token_secret.is_empty() {
        return false;
    }
    runtime.token_secret = random_hex(32);
    true
}

fn persist(runtime: &RuntimeState) {
    let payload = PersistedState {
        enabled: runtime.settings.enabled,
        path: runtime.settings.path.clone(),
        token_secret: runtime.token_secret.clone(),
    };
    if let Ok(text) = serde_json::to_string(&payload) {
        kv_put(KV_SAFE_ENTRY_KEY, &text);
    }
}

fn effective_path_of(runtime: &RuntimeState) -> Option<&str> {
    if runtime.env_disabled {
        return None;
    }
    if let Some(ref env_path) = runtime.env_override {
        return Some(env_path.as_str());
    }
    if runtime.settings.enabled && !runtime.settings.path.is_empty() {
        return Some(runtime.settings.path.as_str());
    }
    None
}

fn derive_token(secret: &str, path: &str) -> String {
    sha256_hex(&format!("agent2api-panel-entry-v1:{secret}:{path}"))
}

fn issue_cookie_for(secret: &str, path: &str) -> String {
    let token = derive_token(secret, path);
    format!(
        "{ENTRY_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={ENTRY_COOKIE_MAX_AGE_SECS}"
    )
}

pub fn clear_cookie() -> String {
    format!("{ENTRY_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

/// 启动或整库恢复时从 `kv` 与环境变量载入安全入口配置。
pub fn load() {
    let parsed = kv_get(KV_SAFE_ENTRY_KEY)
        .and_then(|text| serde_json::from_str::<PersistedState>(&text).ok());
    let env_disabled = env_disable_flag(std::env::var(ENV_PANEL_ENTRY_DISABLE).ok().as_deref());
    let env_override = match std::env::var(ENV_PANEL_ENTRY) {
        Ok(raw) if !raw.trim().is_empty() => match normalize_entry_path(&raw) {
            Ok(valid) => Some(valid),
            Err(reason) => {
                logging::log(
                    "[Security]",
                    &format!("⚠️  环境变量 {ENV_PANEL_ENTRY} 配置无效，已忽略：{reason}"),
                );
                None
            }
        },
        _ => None,
    };

    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.env_disabled = env_disabled;
    runtime.env_override = env_override;
    runtime.settings = SafeEntrySettings::default();
    runtime.token_secret.clear();

    if let Some(persisted) = parsed {
        runtime.token_secret = persisted.token_secret;
        if let Ok(valid) = normalize_entry_path(&persisted.path) {
            runtime.settings.path = valid;
            runtime.settings.enabled = persisted.enabled;
        }
    }

    let need_persist_secret =
        effective_path_of(&runtime).is_some() && ensure_secret(&mut runtime);
    if need_persist_secret {
        persist(&runtime);
    }

    if runtime.env_disabled {
        logging::log(
            "[Security]",
            "⚠️  检测到 AGENT2API_PANEL_ENTRY_DISABLE 已开启，登录安全入口检查已被临时跳过",
        );
    } else if effective_path_of(&runtime).is_some() {
        let source = if runtime.env_override.is_some() {
            "环境变量"
        } else {
            "面板配置"
        };
        logging::log(
            "[Security]",
            &format!(
                "🔒 管理面板登录安全入口已启用（来源：{source}；忘记入口时可设置 {ENV_PANEL_ENTRY_DISABLE}=1 临时解锁）"
            ),
        );
    }
}

pub fn is_active() -> bool {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    effective_path_of(&runtime).is_some()
}

/// 若当前请求命中安全入口本身（`/<entry>`、`/<entry>/`、`/<entry>/m`、`/<entry>/login`），
/// 返回目标导航形态与应下发的 `Set-Cookie` 值。
pub fn match_entry_request(url_path: &str) -> Option<(EntryNavigation, String)> {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let expected = effective_path_of(&runtime)?;
    let trimmed = url_path.trim_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.contains('\\') {
        return None;
    }
    let mut parts = trimmed.split('/');
    let first = parts.next()?;
    if !constant_time_eq(first.as_bytes(), expected.as_bytes()) {
        return None;
    }
    let second = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let nav = match second {
        None => EntryNavigation::Root,
        Some("m") | Some("m.html") => EntryNavigation::Mobile,
        Some("login") | Some("login.html") => EntryNavigation::Login,
        Some(_) => return None,
    };
    let cookie = issue_cookie_for(&runtime.token_secret, expected);
    Some((nav, cookie))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' && idx + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[idx + 1..idx + 3]).ok();
            if let Some(byte) = hex.and_then(|s| u8::from_str_radix(s, 16).ok()) {
                out.push(byte);
                idx += 3;
                continue;
            }
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_entry_param(query: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == "entry" {
            let decoded = percent_decode(v);
            let trimmed = decoded.trim().trim_matches('/').trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    })
}

/// 校验当前请求是否携带有效的安全入口通行凭证（Cookie、请求头 `x-panel-entry`，
/// 或仅限 Turnstile iframe 的 `?entry=` 查询参数）。
pub fn has_valid_pass(headers: &HeaderMap, query: Option<&str>, allow_query_entry: bool) -> bool {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(expected_path) = effective_path_of(&runtime) else {
        return true;
    };
    let expected_token = derive_token(&runtime.token_secret, expected_path);

    if cookie_values(headers, ENTRY_COOKIE)
        .iter()
        .any(|val| constant_time_eq(val.as_bytes(), expected_token.as_bytes()))
    {
        return true;
    }

    for value in headers.get_all(ENTRY_HEADER) {
        if let Ok(raw) = value.to_str() {
            let trimmed = raw.trim().trim_matches('/').trim();
            if !trimmed.is_empty()
                && (constant_time_eq(trimmed.as_bytes(), expected_path.as_bytes())
                    || constant_time_eq(trimmed.as_bytes(), expected_token.as_bytes()))
            {
                return true;
            }
        }
    }

    if allow_query_entry {
        if let Some(candidate) = query.and_then(query_entry_param) {
            if constant_time_eq(candidate.as_bytes(), expected_path.as_bytes())
                || constant_time_eq(candidate.as_bytes(), expected_token.as_bytes())
            {
                return true;
            }
        }
    }

    false
}

fn snapshot_of(runtime: &RuntimeState) -> Value {
    let effective_path = effective_path_of(runtime).unwrap_or("");
    json!({
        "settings": {
            "enabled": runtime.settings.enabled,
            "path": runtime.settings.path,
        },
        "effectiveEnabled": !effective_path.is_empty(),
        "effectivePath": effective_path,
        "envOverride": runtime.env_override,
        "envDisabled": runtime.env_disabled,
    })
}

pub fn snapshot() -> Value {
    let runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    snapshot_of(&runtime)
}

/// 更新安全入口配置；同时返回应随响应下发的 `Set-Cookie`（防自锁：保存后当前浏览器立刻持证）。
pub fn update(payload: &Value) -> Result<(Value, Option<String>), String> {
    let Some(obj) = payload.as_object() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if runtime.env_override.is_some() {
        return Err(format!(
            "当前安全入口由环境变量 {ENV_PANEL_ENTRY} 控制，无法从界面修改"
        ));
    }

    let next_enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(runtime.settings.enabled);
    let next_path = match obj.get("path") {
        Some(Value::String(raw)) => {
            let trimmed = raw.trim().trim_matches('/').trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                normalize_entry_path(trimmed)?
            }
        }
        Some(Value::Null) => String::new(),
        Some(_) => return Err("安全入口路径必须是字符串".to_string()),
        None => runtime.settings.path.clone(),
    };

    if next_enabled && next_path.is_empty() {
        return Err("启用安全入口前请先填写或随机生成安全入口路径".to_string());
    }

    runtime.settings = SafeEntrySettings {
        enabled: next_enabled,
        path: next_path,
    };
    ensure_secret(&mut runtime);
    persist(&runtime);

    let set_cookie = match effective_path_of(&runtime) {
        Some(active_path) => Some(issue_cookie_for(&runtime.token_secret, active_path)),
        None => Some(clear_cookie()),
    };
    Ok((snapshot_of(&runtime), set_cookie))
}

#[cfg(test)]
pub(crate) fn reset_for_tests(env_override: Option<&str>, env_disabled: bool) {
    let mut runtime = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    runtime.settings = SafeEntrySettings::default();
    runtime.token_secret = "test-safe-entry-secret-0123456789abcdef".to_string();
    runtime.env_override = env_override.and_then(|v| normalize_entry_path(v).ok());
    runtime.env_disabled = env_disabled;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn normalize_entry_path_validates_format_length_and_reserved() {
        assert_eq!(
            normalize_entry_path(" /My_Entry-2026/ ").unwrap(),
            "My_Entry-2026"
        );
        assert!(normalize_entry_path("").is_err());
        assert!(normalize_entry_path("abc").is_err());
        assert!(normalize_entry_path("a/b/c123").is_err());
        assert!(normalize_entry_path("hello world").is_err());
        assert!(normalize_entry_path("secret.html").is_err());
        assert!(normalize_entry_path("plugins").is_err());
        assert!(normalize_entry_path("CLAUDE-DESKTOP").is_err());
        assert!(normalize_entry_path("oauth-callback").is_err());
        assert!(normalize_entry_path(&"a".repeat(65)).is_err());
    }

    #[test]
    fn entry_match_cookie_header_and_rotation_invalidate_old_tokens() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_for_tests(None, false);

        assert!(!is_active());
        assert!(has_valid_pass(&HeaderMap::new(), None, false));

        // 开启未填路径报错
        assert!(update(&json!({ "enabled": true, "path": "" })).is_err());

        // 开启并设置路径
        let (snap, cookie_opt) = update(&json!({ "enabled": true, "path": "/secret-8a3f9c" })).unwrap();
        assert_eq!(snap["effectiveEnabled"], true);
        assert_eq!(snap["effectivePath"], "secret-8a3f9c");
        let set_cookie = cookie_opt.expect("开启时应返回防自锁通行 Cookie");
        assert!(set_cookie.contains("HttpOnly"));
        assert!(!set_cookie.contains("secret-8a3f9c"), "Cookie 中不应暴露明文入口路径");

        // 入口导航匹配
        assert_eq!(
            match_entry_request("/secret-8a3f9c").map(|(nav, _)| nav),
            Some(EntryNavigation::Root)
        );
        assert_eq!(
            match_entry_request("/secret-8a3f9c/").map(|(nav, _)| nav),
            Some(EntryNavigation::Root)
        );
        assert_eq!(
            match_entry_request("/secret-8a3f9c/m").map(|(nav, _)| nav),
            Some(EntryNavigation::Mobile)
        );
        assert_eq!(
            match_entry_request("/secret-8a3f9c/login").map(|(nav, _)| nav),
            Some(EntryNavigation::Login)
        );
        assert!(match_entry_request("/secret-8a3f9c/other").is_none());
        assert!(match_entry_request("/SECRET-8a3f9c").is_none());

        // 无凭证被拦
        assert!(!has_valid_pass(&HeaderMap::new(), None, false));

        // Cookie 凭证放行
        let raw_pair = set_cookie.split(';').next().unwrap();
        let mut cookie_headers = HeaderMap::new();
        cookie_headers.insert("cookie", HeaderValue::from_str(raw_pair).unwrap());
        assert!(has_valid_pass(&cookie_headers, None, false));

        // x-panel-entry 请求头放行
        let mut header_pass = HeaderMap::new();
        header_pass.insert(ENTRY_HEADER, HeaderValue::from_static("/secret-8a3f9c"));
        assert!(has_valid_pass(&header_pass, None, false));

        // query 参数仅在允许时放行（Turnstile iframe）
        assert!(!has_valid_pass(&HeaderMap::new(), Some("entry=secret-8a3f9c"), false));
        assert!(has_valid_pass(&HeaderMap::new(), Some("entry=secret-8a3f9c"), true));

        // 更换安全入口后，旧 Cookie 与旧请求头立即全部失效
        let (_, next_cookie_opt) = update(&json!({ "enabled": true, "path": "new-entry-7788" })).unwrap();
        assert!(!has_valid_pass(&cookie_headers, None, false));
        assert!(!has_valid_pass(&header_pass, None, false));

        let next_pair = next_cookie_opt.unwrap();
        let mut next_cookie_headers = HeaderMap::new();
        next_cookie_headers.insert("cookie", HeaderValue::from_str(next_pair.split(';').next().unwrap()).unwrap());
        assert!(has_valid_pass(&next_cookie_headers, None, false));

        // 清理恢复
        reset_for_tests(None, false);
    }

    #[test]
    fn env_override_and_emergency_disable_behave_as_expected() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_for_tests(Some("env-secret-99"), false);

        assert!(is_active());
        assert!(update(&json!({ "enabled": false })).is_err());
        assert_eq!(
            match_entry_request("/env-secret-99").map(|(nav, _)| nav),
            Some(EntryNavigation::Root)
        );

        reset_for_tests(Some("env-secret-99"), true);
        assert!(!is_active());
        assert!(has_valid_pass(&HeaderMap::new(), None, false));
        reset_for_tests(None, false);
    }
}
