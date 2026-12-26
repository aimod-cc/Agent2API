//! 桌面端内置浏览器声明式网页抓登录执行器（`login.webview-capture.v1`）。
//! 仅按宿主校验过的目标来源、同站 Cookie 范围与精确 localStorage 键名做只读读取，
//! 不执行任何插件脚本，也不在第三方 SSO 页面上读取状态。

use std::time::Duration;

use agent2api_server::server::core::plugin_host::WebviewCaptureRule;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tauri::WebviewWindow;
use tokio::time::Instant;

const MAX_RAW_COOKIES: usize = 2048;
const MAX_OUTPUT_COOKIES: usize = 512;
const MAX_COOKIE_BYTES: usize = 64 * 1024;
const MAX_SINGLE_COOKIE_BYTES: usize = 16 * 1024;
const MAX_STORAGE_VALUE_BYTES: usize = 32 * 1024;
const MAX_USER_AGENT_BYTES: usize = 1024;

#[derive(Default)]
pub(super) struct CaptureState {
    pub(super) submitted: bool,
    last_fingerprint: Option<String>,
    since: Option<Instant>,
}

impl CaptureState {
    pub(super) fn reset_stability(&mut self) {
        self.last_fingerprint = None;
        self.since = None;
    }

    fn observe_stable(&mut self, payload: &str, stable_ms: u64) -> bool {
        if stable_ms == 0 {
            return true;
        }
        let fingerprint = format!("{:x}", Sha256::digest(payload.as_bytes()));
        match (&self.last_fingerprint, self.since) {
            (Some(previous), Some(since)) if previous == &fingerprint => {
                since.elapsed() >= Duration::from_millis(stable_ms)
            }
            _ => {
                self.last_fingerprint = Some(fingerprint);
                self.since = Some(Instant::now());
                false
            }
        }
    }
}

fn build_storage_script(
    expected_origin: &str,
    keys: &[String],
    include_user_agent: bool,
) -> Result<String, String> {
    let origin_json = serde_json::to_string(expected_origin)
        .map_err(|_| "网页登录目标来源序列化失败".to_string())?;
    let keys_json = serde_json::to_string(keys)
        .map_err(|_| "网页登录键名列表序列化失败".to_string())?;
    let include_ua = if include_user_agent { "true" } else { "false" };
    Ok(format!(
        r#"(() => {{
  const expectedOrigin = {origin_json};
  if (location.origin !== expectedOrigin) return null;
  const keys = {keys_json};
  const storage = {{}};
  for (const key of keys) {{
    try {{
      const value = window.localStorage.getItem(key);
      if (typeof value === 'string' && value.length > 0 && value.length <= {MAX_STORAGE_VALUE_BYTES}) {{
        storage[key] = value;
      }}
    }} catch (_) {{}}
  }}
  return {{
    origin: location.origin,
    localStorage: storage,
    userAgent: {include_ua} ? (typeof navigator.userAgent === 'string' ? navigator.userAgent : '') : null
  }};
}})()"#
    ))
}

fn sanitize_user_agent(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > MAX_USER_AGENT_BYTES
        || !raw.bytes().all(|byte| (32..=126).contains(&byte))
    {
        return None;
    }
    Some(raw.to_string())
}

async fn read_page_storage(
    window: &WebviewWindow,
    expected_origin: &str,
    keys: &[String],
    include_user_agent: bool,
) -> Result<Option<(Map<String, Value>, Option<String>)>, String> {
    let script = build_storage_script(expected_origin, keys, include_user_agent)?;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    window
        .eval_with_callback(&script, move |result| {
            let _ = sender.try_send(result);
        })
        .map_err(|_| "读取网页登录窗口页面状态失败".to_string())?;
    let raw = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .map_err(|_| "读取网页登录窗口页面状态超时".to_string())?
        .ok_or_else(|| "网页登录窗口已关闭".to_string())?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|_| "网页登录窗口页面状态格式无效".to_string())?;
    if parsed.is_null() {
        return Ok(None);
    }
    if parsed.get("origin").and_then(Value::as_str) != Some(expected_origin) {
        return Ok(None);
    }
    let mut storage = Map::new();
    if let Some(obj) = parsed.get("localStorage").and_then(Value::as_object) {
        for key in keys {
            if let Some(value) = obj.get(key).and_then(Value::as_str) {
                if !value.is_empty()
                    && value.len() <= MAX_STORAGE_VALUE_BYTES
                    && !value.contains('\0')
                {
                    storage.insert(key.clone(), Value::String(value.to_string()));
                }
            }
        }
    }
    let user_agent = if include_user_agent {
        parsed
            .get("userAgent")
            .and_then(Value::as_str)
            .and_then(sanitize_user_agent)
    } else {
        None
    };
    Ok(Some((storage, user_agent)))
}

fn filter_cookies(
    cookies: &[tauri::webview::Cookie<'static>],
    rule: &WebviewCaptureRule,
    now_unix: i64,
) -> Result<Vec<Value>, String> {
    if cookies.len() > MAX_RAW_COOKIES {
        return Err("网页登录窗口 Cookie 数量超过读取上限".into());
    }
    let mut rows = Vec::new();
    let mut total_bytes = 0usize;
    for cookie in cookies {
        let Some(domain_raw) = cookie.domain() else {
            continue;
        };
        let domain = domain_raw.trim_start_matches('.').to_ascii_lowercase();
        let allowed_domain = rule.cookie_domains.iter().any(|allowed| {
            let clean = allowed.trim_start_matches('.');
            domain == clean || domain.ends_with(&format!(".{clean}"))
        });
        if !allowed_domain {
            continue;
        }
        let path = cookie.path().unwrap_or("/");
        if !rule.cookie_all_paths && path != "/" {
            continue;
        }
        let name = cookie.name();
        if !rule.cookie_names.is_empty()
            && !rule.cookie_names.iter().any(|allowed| allowed == name)
        {
            continue;
        }
        let value = cookie.value();
        if value.is_empty()
            || value.len() > MAX_SINGLE_COOKIE_BYTES
            || value.chars().any(char::is_control)
        {
            continue;
        }
        if cookie
            .expires_datetime()
            .is_some_and(|expiry| expiry.unix_timestamp() <= now_unix)
        {
            continue;
        }
        total_bytes = total_bytes
            .checked_add(name.len() + value.len())
            .ok_or_else(|| "网页登录窗口 Cookie 体积异常".to_string())?;
        if total_bytes > MAX_COOKIE_BYTES || rows.len() >= MAX_OUTPUT_COOKIES {
            return Err("网页登录窗口 Cookie 数量异常".into());
        }
        let mut row = json!({
            "name": name,
            "value": value,
            "domain": domain,
            "path": path
        });
        if let Some(expiry) = cookie.expires_datetime() {
            row["expirationDate"] = json!(expiry.unix_timestamp());
        }
        rows.push(row);
    }
    Ok(rows)
}

fn has_all_required_cookies(rows: &[Value], required: &[String]) -> bool {
    required.iter().all(|name| {
        rows.iter().any(|row| {
            row.get("name").and_then(Value::as_str) == Some(name.as_str())
                && row
                    .get("value")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
        })
    })
}

pub(super) async fn poll(
    window: &WebviewWindow,
    rule: &WebviewCaptureRule,
    state: &mut CaptureState,
) -> Result<Option<String>, String> {
    let url = window
        .url()
        .map_err(|_| "读取网页登录窗口地址失败".to_string())?;
    if !rule.is_target_origin(&url) {
        state.reset_stability();
        return Ok(None);
    }
    let origin = url.origin().ascii_serialization();

    let (storage, user_agent) =
        if !rule.local_storage_keys.is_empty() || rule.include_user_agent {
            match read_page_storage(
                window,
                &origin,
                &rule.local_storage_keys,
                rule.include_user_agent,
            )
            .await?
            {
                Some(result) => result,
                None => {
                    state.reset_stability();
                    return Ok(None);
                }
            }
        } else {
            (Map::new(), None)
        };

    if !rule
        .required_storage_keys
        .iter()
        .all(|key| storage.get(key).and_then(Value::as_str).is_some_and(|v| !v.is_empty()))
    {
        state.reset_stability();
        return Ok(None);
    }

    let cookies = if !rule.cookie_domains.is_empty() {
        let raw_cookies = crate::login::read_window_cookies(window).await?;
        let filtered = filter_cookies(&raw_cookies, rule, chrono::Utc::now().timestamp())?;
        if !has_all_required_cookies(&filtered, &rule.required_cookies) {
            state.reset_stability();
            return Ok(None);
        }
        filtered
    } else {
        Vec::new()
    };

    // 读取结束后再次核对当前窗口仍停留在同一目标来源，避免跳转至 SSO 域后误交凭据。
    let current = window
        .url()
        .map_err(|_| "读取网页登录窗口地址失败".to_string())?;
    if !rule.is_target_origin(&current) || current.origin().ascii_serialization() != origin {
        state.reset_stability();
        return Ok(None);
    }

    let payload = serde_json::to_string(&json!({
        "origin": origin,
        "cookies": cookies,
        "localStorage": storage,
        "userAgent": user_agent
    }))
    .map_err(|_| "网页登录凭据序列化失败".to_string())?;

    if !state.observe_stable(&payload, rule.stable_ms) {
        return Ok(None);
    }
    Ok(Some(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent2api_server::server::core::plugin_host::parse_webview_capture_rule;
    use tauri::webview::Cookie;

    #[test]
    fn parses_rule_and_blocks_cross_site_cookie_domains() {
        let valid = parse_webview_capture_rule(&json!({
            "method": 0,
            "target_origins": ["https://chat.example.com"],
            "allowed_hosts": ["accounts.google.com"],
            "cookie_domains": ["example.com"],
            "cookie_names": ["session", "csrf"],
            "required_cookies": ["session"],
            "local_storage_keys": ["userToken"],
            "required_storage_keys": ["userToken"],
            "include_user_agent": true,
            "stable_ms": 200
        }))
        .expect("valid rule");
        assert!(valid.allows_start_url("https://chat.example.com/login"));
        assert!(!valid.allows_start_url("https://evil.example.org/login"));
        assert!(!valid.is_target_origin(&url::Url::parse("https://accounts.google.com/").unwrap()));

        let script = build_storage_script(
            "https://chat.example.com",
            &["userToken".into()],
            true,
        )
        .expect("script");
        assert!(script.contains(r#""https://chat.example.com""#));
        assert!(script.contains(r#"["userToken"]"#));

        let invalid = parse_webview_capture_rule(&json!({
            "method": 0,
            "target_origins": ["https://chat.example.com"],
            "cookie_domains": ["google.com"],
            "required_cookies": ["SID"]
        }));
        assert!(invalid.is_err());
    }

    #[test]
    fn filters_cookies_by_domain_name_path_and_expiry() {
        let rule = parse_webview_capture_rule(&json!({
            "method": 0,
            "target_origins": ["https://app.example.com"],
            "cookie_domains": ["example.com"],
            "cookie_names": ["session"],
            "required_cookies": ["session"]
        }))
        .expect("rule");

        let keep = Cookie::build(("session", "ok"))
            .domain(".example.com")
            .path("/")
            .build()
            .into_owned();
        let wrong_domain = Cookie::build(("session", "bad"))
            .domain("other.com")
            .path("/")
            .build()
            .into_owned();
        let wrong_name = Cookie::build(("other", "skip"))
            .domain("example.com")
            .path("/")
            .build()
            .into_owned();
        let wrong_path = Cookie::build(("session", "skip"))
            .domain("example.com")
            .path("/sub")
            .build()
            .into_owned();

        let rows = filter_cookies(&[keep, wrong_domain, wrong_name, wrong_path], &rule, 1_000)
            .expect("filter");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["value"], "ok");
        assert!(has_all_required_cookies(&rows, &rule.required_cookies));
    }

    #[test]
    fn sanitizes_user_agent_preserving_semicolons() {
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36 Edg/135.0.0.0";
        assert_eq!(sanitize_user_agent(ua).as_deref(), Some(ua));
        assert_eq!(sanitize_user_agent("bad\r\nua"), None);
        assert_eq!(sanitize_user_agent("bad\nua"), None);
        assert_eq!(sanitize_user_agent(""), None);
        assert_eq!(sanitize_user_agent(&"a".repeat(MAX_USER_AGENT_BYTES + 1)), None);
    }

    #[test]
    fn enforces_stability_window_before_returning_payload() {
        let mut state = CaptureState::default();
        assert!(!state.observe_stable("{\"a\":1}", 80));
        assert!(!state.observe_stable("{\"a\":1}", 80));
        std::thread::sleep(Duration::from_millis(95));
        assert!(state.observe_stable("{\"a\":1}", 80));
        // 内容变化后重置稳定计时。
        assert!(!state.observe_stable("{\"a\":2}", 80));
    }
}
