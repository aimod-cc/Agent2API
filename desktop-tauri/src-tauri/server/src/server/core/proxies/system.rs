use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use hyper_util::client::proxy::matcher::{Intercept, Matcher};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const SYSTEM_PROXY_CACHE_TTL: Duration = Duration::from_secs(2);

struct CachedSystemProxy {
    refreshed_at: Instant,
    matcher: Arc<Matcher>,
    fingerprint: String,
}

static SYSTEM_PROXY_CACHE: Mutex<Option<CachedSystemProxy>> = Mutex::new(None);

fn compute_fingerprint(matcher: &Matcher) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{matcher:?}").as_bytes());
    for probe in [
        "http://proxy-detection.invalid/",
        "https://proxy-detection.invalid/",
    ] {
        let uri = axum::http::Uri::from_static(probe);
        if let Some(intercept) = matcher.intercept(&uri) {
            hasher.update(probe.as_bytes());
            hasher.update(intercept.uri().to_string().as_bytes());
            if let Some((user, pass)) = intercept.raw_auth() {
                hasher.update(b"|raw:");
                hasher.update((user.len() as u64).to_be_bytes());
                hasher.update(user.as_bytes());
                hasher.update(pass.as_bytes());
            } else if let Some(basic) = intercept.basic_auth() {
                hasher.update(b"|basic:");
                hasher.update(basic.as_bytes());
            }
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn read_matcher(force_refresh: bool) -> (Arc<Matcher>, String) {
    if !force_refresh {
        let guard = SYSTEM_PROXY_CACHE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(cached) = guard.as_ref() {
            if cached.refreshed_at.elapsed() < SYSTEM_PROXY_CACHE_TTL {
                return (cached.matcher.clone(), cached.fingerprint.clone());
            }
        }
    }
    let matcher = Arc::new(Matcher::from_system());
    let fingerprint = compute_fingerprint(&matcher);
    let mut guard = SYSTEM_PROXY_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *guard = Some(CachedSystemProxy {
        refreshed_at: Instant::now(),
        matcher: matcher.clone(),
        fingerprint: fingerprint.clone(),
    });
    (matcher, fingerprint)
}

/// 当前操作系统 / 环境变量系统代理的指纹（最多每 2 秒刷新一次）。
///
/// reqwest 的 `auto_sys_proxy` 仅在 `Client::build()` 时读取一次系统设置；把本指纹
/// 拼进出网客户端缓存键后，用户开关 Clash 等系统代理无需重启网关即可在 2 秒内自动生效，
/// 且不会复用切换前遗留在连接池里的旧隧道。
pub(crate) fn fingerprint() -> String {
    read_matcher(false).1
}

/// 判断给定 URL 当前是否会被系统代理拦截（受系统绕过规则 / NO_PROXY 约束）。
pub(crate) fn intercepts(url: &str) -> bool {
    let Ok(uri) = url.parse::<axum::http::Uri>() else {
        return false;
    };
    read_matcher(false).0.intercept(&uri).is_some()
}

/// 当前系统是否开启了针对公网 HTTPS 流量的系统代理。
pub(crate) fn has_active_https_proxy() -> bool {
    intercepts("https://proxy-detection.invalid/")
}

pub(crate) fn snapshot() -> Result<Value, String> {
    // 只读取通用 HTTPS 出口，不访问探测地址；导入后是普通自定义代理，不是动态系统规则。
    let target = axum::http::Uri::from_static("https://proxy-detection.invalid/");
    let (matcher, _) = read_matcher(true);
    let Some(proxy) = matcher.intercept(&target) else {
        return Ok(json!({ "proxy": null }));
    };
    let uri = proxy.uri();
    let (protocol, default_port) = match uri.scheme_str() {
        Some("http") => ("http", 80),
        Some("socks5" | "socks5h") => ("socks5", 1080),
        _ => return Err("系统代理协议暂不支持自动填入，请手动配置 HTTP 或 SOCKS5 代理".into()),
    };
    let host = uri.host().filter(|host| !host.is_empty())
        .ok_or("系统代理地址无效，请手动填写")?;
    let port = uri.port_u16().unwrap_or(default_port);
    if port == 0 {
        return Err("系统代理地址无效，请手动填写".into());
    }
    let (username, password) = credentials(&proxy)?;
    let config = super::normalize_account_proxy(&json!({
        "source": "custom", "protocol": protocol, "host": host, "port": port,
        "username": username, "password": password,
    })).map_err(|_| "系统代理地址无效，请手动填写".to_string())?;
    Ok(json!({ "proxy": config }))
}

pub(crate) fn upstream() -> Result<super::ResolvedProxy, String> {
    let value = snapshot()?;
    let config = value.get("proxy").filter(|value| !value.is_null())
        .ok_or("已启用非直连代理，但网关所在设备未配置可用的系统代理")?;
    match super::resolve_account_proxy(Some(config)) {
        Some(super::ProxyResolution::Resolved(proxy)) => Ok(proxy),
        _ => Err("系统代理地址无效，无法连接非直连代理".to_string()),
    }
}

fn credentials(proxy: &Intercept) -> Result<(String, String), String> {
    if let Some((username, password)) = proxy.raw_auth() {
        return Ok((username.to_string(), password.to_string()));
    }
    let Some(header) = proxy.basic_auth() else {
        return Ok((String::new(), String::new()));
    };
    let invalid = || "系统代理认证信息无法读取，请手动填写".to_string();
    let encoded = header.to_str().ok().and_then(|value| value.strip_prefix("Basic "))
        .ok_or_else(invalid)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| invalid())?;
    let text = String::from_utf8(bytes).map_err(|_| invalid())?;
    let (username, password) = text.split_once(':').ok_or_else(invalid)?;
    Ok((username.to_string(), password.to_string()))
}
