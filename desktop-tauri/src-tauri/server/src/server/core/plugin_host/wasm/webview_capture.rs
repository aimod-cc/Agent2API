//! 桌面端内置浏览器声明式网页抓登录（`login.webview-capture.v1`）。
//! 插件仅声明目标来源、允许导航域名、同站 Cookie 范围与精确 localStorage 键名，
//! 不接收任何自定义脚本；读取与同站边界均由宿主硬性校验。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const CAPABILITY: &str = "login.webview-capture.v1";

pub const MAX_RULES: usize = 4;
pub const MAX_TARGET_ORIGINS: usize = 4;
pub const MAX_ALLOWED_HOSTS: usize = 16;
pub const MAX_COOKIE_DOMAINS: usize = 8;
pub const MAX_COOKIE_NAMES: usize = 32;
pub const MAX_REQUIRED_COOKIES: usize = 8;
pub const MAX_STORAGE_KEYS: usize = 16;
pub const MAX_REQUIRED_STORAGE_KEYS: usize = 8;
pub const MAX_STABLE_MS: u64 = 10_000;
pub const MAX_COOKIE_NAME_LEN: usize = 128;
pub const MAX_STORAGE_KEY_LEN: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub version: u32,
    pub rules: Vec<CaptureRule>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureRule {
    pub method: u64,
    pub target_origins: Vec<String>,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub cookie_domains: Vec<String>,
    #[serde(default)]
    pub cookie_names: Vec<String>,
    #[serde(default)]
    pub cookie_all_paths: bool,
    #[serde(default)]
    pub required_cookies: Vec<String>,
    #[serde(default)]
    pub local_storage_keys: Vec<String>,
    #[serde(default)]
    pub required_storage_keys: Vec<String>,
    #[serde(default)]
    pub include_user_agent: bool,
    #[serde(default)]
    pub stable_ms: u64,
    #[serde(default)]
    pub allow_https_popups: bool,
}

pub(crate) fn contract() -> Value {
    json!({
        "capability": CAPABILITY,
        "version": 1,
        "manifestField": "webview_capture",
        "startResponseField": "webviewCapture",
        "limits": {
            "maxRules": MAX_RULES,
            "maxTargetOrigins": MAX_TARGET_ORIGINS,
            "maxAllowedHosts": MAX_ALLOWED_HOSTS,
            "maxCookieDomains": MAX_COOKIE_DOMAINS,
            "maxCookieNames": MAX_COOKIE_NAMES,
            "maxRequiredCookies": MAX_REQUIRED_COOKIES,
            "maxStorageKeys": MAX_STORAGE_KEYS,
            "maxRequiredStorageKeys": MAX_REQUIRED_STORAGE_KEYS,
            "maxStableMs": MAX_STABLE_MS
        },
        "customScriptAllowed": false,
        "cookieSameSiteOnly": true
    })
}

fn is_valid_public_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || host.parse::<std::net::IpAddr>().is_ok()
        || !host.contains('.')
    {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    if lower != host
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
        || lower.ends_with(".localdomain")
    {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

pub fn valid_public_https_origin(origin: &str) -> bool {
    let Ok(parsed) = url::Url::parse(origin) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.port_or_known_default() == Some(443)
        && parsed.path() == "/"
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.origin().ascii_serialization() == origin
        && is_valid_public_host(host)
}

fn is_valid_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_COOKIE_NAME_LEN
        && name
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && !matches!(b, b';' | b'=' | b','))
}

fn is_valid_storage_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_STORAGE_KEY_LEN
        && key
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && !matches!(b, b'"' | b'\'' | b'\\'))
}

pub fn is_same_site_cookie_domain(cookie_domain: &str, target_origins: &[String]) -> bool {
    let clean = cookie_domain.trim_start_matches('.');
    if !is_valid_public_host(clean) {
        return false;
    }
    target_origins.iter().any(|origin| {
        let Ok(url) = url::Url::parse(origin) else {
            return false;
        };
        let Some(host) = url.host_str() else {
            return false;
        };
        if clean == host {
            return true;
        }
        let Some(registrable) = psl::domain_str(host) else {
            return false;
        };
        clean == registrable
            || (clean.ends_with(&format!(".{registrable}"))
                && (host == clean || host.ends_with(&format!(".{clean}"))))
    })
}

impl CaptureRule {
    pub fn validate(&self, manifest_origins: Option<&[String]>) -> Result<(), String> {
        if self.method > 9_007_199_254_740_991 {
            return Err("网页抓登录规则的登录方式索引无效".into());
        }
        if self.target_origins.is_empty() || self.target_origins.len() > MAX_TARGET_ORIGINS {
            return Err(format!("网页抓登录 target_origins 数量必须在 1–{MAX_TARGET_ORIGINS} 之间"));
        }
        let mut seen_origins = HashSet::new();
        for origin in &self.target_origins {
            if !valid_public_https_origin(origin) || !seen_origins.insert(origin.as_str()) {
                return Err("网页抓登录 target_origins 必须是唯一的公网精确 HTTPS 来源".into());
            }
            if let Some(allowed) = manifest_origins {
                super::origin_policy::check_url(allowed, origin, false)
                    .map_err(|_| "网页抓登录 target_origins 必须属于插件已声明的 HTTPS origins".to_string())?;
            }
        }
        if self.allowed_hosts.len() > MAX_ALLOWED_HOSTS {
            return Err(format!("网页抓登录 allowed_hosts 数量不能超过 {MAX_ALLOWED_HOSTS}"));
        }
        for host in &self.allowed_hosts {
            if !is_valid_public_host(host) {
                return Err("网页抓登录 allowed_hosts 包含无效或非公网域名".into());
            }
        }
        if self.cookie_domains.len() > MAX_COOKIE_DOMAINS {
            return Err(format!("网页抓登录 cookie_domains 数量不能超过 {MAX_COOKIE_DOMAINS}"));
        }
        let mut seen_domains = HashSet::new();
        for domain in &self.cookie_domains {
            let clean = domain.trim_start_matches('.');
            if !seen_domains.insert(clean)
                || !is_same_site_cookie_domain(domain, &self.target_origins)
            {
                return Err("网页抓登录 cookie_domains 必须唯一且与 target_origins 同站（禁止读取第三方 SSO 域 Cookie）".into());
            }
        }
        if self.cookie_names.len() > MAX_COOKIE_NAMES {
            return Err(format!("网页抓登录 cookie_names 数量不能超过 {MAX_COOKIE_NAMES}"));
        }
        let mut seen_cookie_names = HashSet::new();
        for name in &self.cookie_names {
            if !is_valid_cookie_name(name) || !seen_cookie_names.insert(name.as_str()) {
                return Err("网页抓登录 cookie_names 存在无效或重复名称".into());
            }
        }
        if self.required_cookies.len() > MAX_REQUIRED_COOKIES {
            return Err(format!("网页抓登录 required_cookies 数量不能超过 {MAX_REQUIRED_COOKIES}"));
        }
        if !self.required_cookies.is_empty() && self.cookie_domains.is_empty() {
            return Err("网页抓登录声明了 required_cookies 但未声明 cookie_domains".into());
        }
        let mut seen_req_cookies = HashSet::new();
        for name in &self.required_cookies {
            if !is_valid_cookie_name(name) || !seen_req_cookies.insert(name.as_str()) {
                return Err("网页抓登录 required_cookies 存在无效或重复名称".into());
            }
            if !self.cookie_names.is_empty() && !seen_cookie_names.contains(name.as_str()) {
                return Err("网页抓登录 required_cookies 必须包含在 cookie_names 中".into());
            }
        }
        if self.local_storage_keys.len() > MAX_STORAGE_KEYS {
            return Err(format!("网页抓登录 local_storage_keys 数量不能超过 {MAX_STORAGE_KEYS}"));
        }
        let mut seen_storage_keys = HashSet::new();
        for key in &self.local_storage_keys {
            if !is_valid_storage_key(key) || !seen_storage_keys.insert(key.as_str()) {
                return Err("网页抓登录 local_storage_keys 存在无效或重复键名".into());
            }
        }
        if self.required_storage_keys.len() > MAX_REQUIRED_STORAGE_KEYS {
            return Err(format!("网页抓登录 required_storage_keys 数量不能超过 {MAX_REQUIRED_STORAGE_KEYS}"));
        }
        let mut seen_req_storage = HashSet::new();
        for key in &self.required_storage_keys {
            if !seen_req_storage.insert(key.as_str()) || !seen_storage_keys.contains(key.as_str()) {
                return Err("网页抓登录 required_storage_keys 必须是 local_storage_keys 的子集".into());
            }
        }
        if self.cookie_domains.is_empty() && self.local_storage_keys.is_empty() {
            return Err("网页抓登录必须至少声明 cookie_domains 或 local_storage_keys 之一".into());
        }
        if self.required_cookies.is_empty() && self.required_storage_keys.is_empty() {
            return Err("网页抓登录必须至少声明 required_cookies 或 required_storage_keys 作为完成条件".into());
        }
        if self.stable_ms > MAX_STABLE_MS {
            return Err(format!("网页抓登录 stable_ms 不能超过 {MAX_STABLE_MS}"));
        }
        Ok(())
    }

    pub fn allows_start_url(&self, raw: &str) -> bool {
        let Ok(url) = url::Url::parse(raw) else {
            return false;
        };
        if url.scheme() != "https"
            || url.port_or_known_default() != Some(443)
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        let origin = url.origin().ascii_serialization();
        self.target_origins.iter().any(|item| item == &origin)
            || url
                .host_str()
                .is_some_and(|host| self.allowed_hosts.iter().any(|item| item == host))
    }

    pub fn is_target_origin(&self, url: &url::Url) -> bool {
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && self
                .target_origins
                .iter()
                .any(|item| item == &url.origin().ascii_serialization())
    }

    pub fn allows_navigation(&self, url: &url::Url) -> bool {
        if url.as_str() == "about:blank" {
            return true;
        }
        if url.scheme() != "https"
            || url.port_or_known_default() != Some(443)
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        if self.is_target_origin(url) {
            return true;
        }
        url.host_str().is_some_and(|host| {
            let lower = host.to_ascii_lowercase();
            self.allowed_hosts
                .iter()
                .any(|item| lower == *item || lower.ends_with(&format!(".{item}")))
        })
    }
}

/// 供桌面端解析并二次强校验 `/api/session/login/start` 返回的 `webviewCapture` 规则。
pub fn parse_runtime_rule(value: &Value) -> Result<CaptureRule, String> {
    let rule: CaptureRule = serde_json::from_value(value.clone())
        .map_err(|_| "网页抓登录声明格式无效".to_string())?;
    rule.validate(None)?;
    Ok(rule)
}

impl Declaration {
    pub fn validate(&self, manifest_origins: &[String]) -> Result<(), String> {
        if self.version != 1 || self.rules.is_empty() || self.rules.len() > MAX_RULES {
            return Err(format!("网页抓登录声明版本无效或规则数量超出 1–{MAX_RULES}"));
        }
        let mut methods = HashSet::new();
        for rule in &self.rules {
            if !methods.insert(rule.method) {
                return Err("网页抓登录规则存在重复的登录方式索引".into());
            }
            rule.validate(Some(manifest_origins))?;
        }
        Ok(())
    }

    pub fn rule_for_method(&self, method: u64) -> Option<&CaptureRule> {
        self.rules.iter().find(|rule| rule.method == method)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_deepseek_monkeycode_and_dumate_style_rules() {
        let deepseek: Declaration = serde_json::from_value(json!({
            "version": 1,
            "rules": [{
                "method": 1,
                "target_origins": ["https://chat.deepseek.com"],
                "allowed_hosts": ["accounts.google.com", "appleid.apple.com"],
                "cookie_domains": ["deepseek.com", "chat.deepseek.com"],
                "local_storage_keys": ["userToken"],
                "required_storage_keys": ["userToken"],
                "include_user_agent": true,
                "stable_ms": 4000
            }]
        }))
        .expect("parse deepseek style");
        deepseek
            .validate(&["https://chat.deepseek.com".into()])
            .expect("deepseek style valid");

        let monkeycode: Declaration = serde_json::from_value(json!({
            "version": 1,
            "rules": [{
                "method": 0,
                "target_origins": ["https://monkeycode-ai.com"],
                "allowed_hosts": ["baizhi.cloud"],
                "cookie_domains": ["monkeycode-ai.com"],
                "cookie_names": ["monkeycode_ai_session"],
                "required_cookies": ["monkeycode_ai_session"],
                "allow_https_popups": true
            }]
        }))
        .expect("parse monkeycode style");
        monkeycode
            .validate(&["https://monkeycode-ai.com".into()])
            .expect("monkeycode style valid");
    }

    #[test]
    fn rejects_cross_site_cookie_domains_missing_origins_and_bad_keys() {
        let sso_cookie: Declaration = serde_json::from_value(json!({
            "version": 1,
            "rules": [{
                "method": 0,
                "target_origins": ["https://chat.example.com"],
                "allowed_hosts": ["accounts.google.com"],
                "cookie_domains": ["google.com"],
                "required_cookies": ["SID"]
            }]
        }))
        .expect("parse");
        assert!(sso_cookie.validate(&["https://chat.example.com".into()]).is_err());

        let unallowed_origin: Declaration = serde_json::from_value(json!({
            "version": 1,
            "rules": [{
                "method": 0,
                "target_origins": ["https://chat.example.com"],
                "cookie_domains": ["example.com"],
                "required_cookies": ["session"]
            }]
        }))
        .expect("parse");
        assert!(unallowed_origin.validate(&["https://other.example.com".into()]).is_err());

        let no_required: Declaration = serde_json::from_value(json!({
            "version": 1,
            "rules": [{
                "method": 0,
                "target_origins": ["https://chat.example.com"],
                "cookie_domains": ["example.com"]
            }]
        }))
        .expect("parse");
        assert!(no_required.validate(&["https://chat.example.com".into()]).is_err());

        let bad_storage_key: Declaration = serde_json::from_value(json!({
            "version": 1,
            "rules": [{
                "method": 0,
                "target_origins": ["https://chat.example.com"],
                "local_storage_keys": ["bad'key"],
                "required_storage_keys": ["bad'key"]
            }]
        }))
        .expect("parse");
        assert!(bad_storage_key.validate(&["https://chat.example.com".into()]).is_err());
    }
}
