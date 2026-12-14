//! Magpie Codex 管理请求的公共传输：只使用本家固定地址与账号选定的出口。
//! 客户端协议版本取参考项目 codex_models.go；不扫描或执行用户安装的 Codex。

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, OnceLock,
};
use std::time::Duration;

use axum::http::HeaderMap;
use futures::StreamExt;
use serde_json::{json, Value};

use crate::server::core::{egress, providers::catalog_cache, proxies::ResolvedProxy};
use crate::server::errors::GatewayError;
use crate::server::logging;

pub(super) const ISSUER: &str = "https://auth.openai.com";
pub(super) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub(super) const BASE: &str = "https://chatgpt.com/backend-api/codex";
pub(super) const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub(super) const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub(super) const RESET_CREDITS_URL: &str =
    "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits";
pub(super) const RESET_CREDITS_CONSUME_URL: &str =
    "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume";
const REFERENCE_VERSION: &str = "0.177.3";
const VERSION_CACHE_SCOPE: &str = "codexClientVersion";
const VERSION_CHECK_INTERVAL_MS: i64 = 12 * 60 * 60 * 1000;
const VERSION_FORCE_CHECK_INTERVAL_MS: i64 = 10 * 60 * 1000;
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const VERSION_PROBE_LIMIT: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(25);

const VERSION_SOURCES: &[(&str, &str)] = &[
    ("npm", "https://registry.npmjs.org/@openai/codex/latest"),
    (
        "npmmirror",
        "https://registry.npmmirror.com/@openai/codex/latest",
    ),
    (
        "github",
        "https://api.github.com/repos/openai/codex/releases/latest",
    ),
];

struct VersionState {
    version: String,
    checked_at: i64,
}

static SEEN_VERSION: OnceLock<Mutex<VersionState>> = OnceLock::new();
static VERSION_SYNCING: AtomicBool = AtomicBool::new(false);

struct SyncGuard;

impl Drop for SyncGuard {
    fn drop(&mut self) {
        VERSION_SYNCING.store(false, Ordering::Release);
    }
}

fn version_state() -> &'static Mutex<VersionState> {
    SEEN_VERSION.get_or_init(|| {
        let mut version = REFERENCE_VERSION.to_string();
        let mut checked_at = 0;
        if let Some(saved) = catalog_cache::load(VERSION_CACHE_SCOPE) {
            if let Some(saved_version) = saved
                .models
                .first()
                .and_then(|item| item.get("version"))
                .and_then(Value::as_str)
                .filter(|candidate| numbers(candidate).is_some())
            {
                if numbers(saved_version) >= numbers(&version) {
                    version = saved_version.to_string();
                    checked_at = saved.fetched_at;
                }
            }
        }
        Mutex::new(VersionState {
            version,
            checked_at,
        })
    })
}

fn persist_version_state(version: &str, checked_at: i64) {
    catalog_cache::save(
        VERSION_CACHE_SCOPE,
        &[json!({ "version": version })],
        checked_at,
    );
}

fn apply_candidate_version(current: &mut String, candidate: &str) -> Option<String> {
    if numbers(candidate) > numbers(current) {
        let previous = std::mem::replace(current, candidate.to_string());
        Some(previous)
    } else {
        None
    }
}

fn extract_stable_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("rust-v")
        .or_else(|| trimmed.strip_prefix("rust-V"))
        .or_else(|| trimmed.strip_prefix('v'))
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if stripped.contains('-') {
        return None;
    }
    let parts = numbers(stripped)?;
    if parts.iter().any(|part| *part > 10_000) {
        return None;
    }
    Some(stripped.to_string())
}

fn parse_version_from_source(source: &str, body: &Value) -> Option<String> {
    let raw = match source {
        "github" => body.get("tag_name").and_then(Value::as_str),
        _ => body.get("version").and_then(Value::as_str),
    }?;
    extract_stable_version(raw)
}

async fn probe_version_source(
    client: &reqwest::Client,
    source: &str,
    url: &str,
) -> Option<String> {
    let response = tokio::time::timeout(
        VERSION_PROBE_TIMEOUT,
        client
            .get(url)
            .header("Accept", "application/json")
            .header(
                "User-Agent",
                format!("Agent2API/{}", env!("CARGO_PKG_VERSION")),
            )
            .timeout(VERSION_PROBE_TIMEOUT)
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    let read = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.ok()?;
            if bytes.len().saturating_add(chunk.len()) > VERSION_PROBE_LIMIT {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        Some(bytes)
    };
    let bytes = tokio::time::timeout(VERSION_PROBE_TIMEOUT, read)
        .await
        .ok()??;
    let body = serde_json::from_slice::<Value>(&bytes).ok()?;
    parse_version_from_source(source, &body)
}

/// 按节流策略自动同步官方最新稳定版 Codex CLI 版本号，失败静默回退不阻塞模型拉取。
pub(super) async fn sync_latest_version(
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    force: bool,
) {
    let now = logging::now_ms();
    let interval = if force {
        VERSION_FORCE_CHECK_INTERVAL_MS
    } else {
        VERSION_CHECK_INTERVAL_MS
    };
    {
        let state = version_state()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.checked_at > 0 && now.saturating_sub(state.checked_at) < interval {
            return;
        }
    }
    if VERSION_SYNCING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _guard = SyncGuard;

    let Ok(http_client) = client(proxy, system_proxy) else {
        return;
    };

    let mut discovered: Option<(&str, String)> = None;
    for (source, url) in VERSION_SOURCES {
        if let Some(found) = probe_version_source(&http_client, source, url).await {
            discovered = Some((*source, found));
            break;
        }
    }

    let checked_at = logging::now_ms();
    let Some((source, found)) = discovered else {
        // 全部查询源不可用时仅更新内存时间戳，避免短时间内反复等待超时。
        let mut state = version_state()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.checked_at = checked_at;
        return;
    };

    let (upgraded, current_version) = {
        let mut state = version_state()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.checked_at = checked_at;
        let upgraded = apply_candidate_version(&mut state.version, &found);
        (upgraded, state.version.clone())
    };
    persist_version_state(&current_version, checked_at);
    if let Some(previous) = upgraded {
        logging::log(
            "info",
            &format!(
                "已自动同步 Codex 最新客户端版本（来源: {source}）: {previous} -> {current_version}"
            ),
        );
    }
}

pub(super) struct Reply {
    pub status: u16,
    pub body: Value,
}

pub(super) fn client(
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
) -> Result<reqwest::Client, GatewayError> {
    // 公共 resolved_client 不跟跳转、失败返回错误，不使用会静默回退的 client_for。
    // 空解析表只是普通 DNS，不覆盖任何上游地址。
    egress::resolved_client(proxy, proxy.is_none() && system_proxy, "", &[]).map_err(|_| {
        GatewayError::with_status(502, "Codex 账号出口无法建立，未回退直连")
            .with_code("account_proxy_unavailable")
    })
}

pub(super) fn version() -> String {
    version_state()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .version
        .clone()
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    if version.is_empty() || version.len() > 64 {
        return None;
    }
    let core = version.split('-').next()?;
    let parts = core
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (parts.len() >= 2
        && version
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'-')))
    .then_some(parts)
}

pub(super) fn observe_client(headers: &HeaderMap) {
    let ua = headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let originator = headers
        .get("originator")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if !originator.starts_with("codex") && !ua.to_ascii_lowercase().starts_with("codex") {
        return;
    }
    let candidate = headers
        .get("version")
        .and_then(|value| value.to_str().ok())
        .or_else(|| {
            ua.split_once('/')
                .and_then(|(_, value)| value.split_whitespace().next())
        });
    let Some(candidate) = candidate.filter(|candidate| numbers(candidate).is_some()) else {
        return;
    };
    let persisted = {
        let mut seen = version_state()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        apply_candidate_version(&mut seen.version, candidate)
            .map(|_| (seen.version.clone(), seen.checked_at))
    };
    if let Some((version, checked_at)) = persisted {
        persist_version_state(&version, checked_at);
    }
}

pub(super) fn client_headers() -> Vec<(String, String)> {
    vec![
        ("originator".into(), "codex_cli_rs".into()),
        // 沿用参考的协议标识，同时明确标明网关，不捏造桌面安装版本或终端。
        (
            "User-Agent".into(),
            format!(
                "codex_cli_rs/{} ({}; {}) Agent2API/{}",
                version(),
                std::env::consts::OS,
                std::env::consts::ARCH,
                env!("CARGO_PKG_VERSION")
            ),
        ),
    ]
}

pub(super) fn account_headers(access: &str, account_id: &str) -> Vec<(String, String)> {
    let mut headers = client_headers();
    headers.push(("Authorization".into(), format!("Bearer {access}")));
    headers.push(("ChatGPT-Account-Id".into(), account_id.to_string()));
    headers
}

pub(super) fn with_headers(
    mut request: reqwest::RequestBuilder,
    headers: &[(String, String)],
) -> reqwest::RequestBuilder {
    for (key, value) in headers {
        request = request.header(key, value);
    }
    request.timeout(TIMEOUT)
}

pub(super) async fn request(
    request: reqwest::RequestBuilder,
    limit: usize,
    action: &str,
) -> Result<Reply, GatewayError> {
    let read = async {
        let response = request
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|error| network_error(action, &error))?;
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err(GatewayError::with_status(
                502,
                format!("Codex {action}响应过大"),
            ));
        }
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| network_error(action, &error))?;
            if bytes.len().saturating_add(chunk.len()) > limit {
                return Err(GatewayError::with_status(
                    502,
                    format!("Codex {action}响应过大"),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = match serde_json::from_slice::<Value>(&bytes) {
            Ok(body) => body,
            Err(_) if !(200..300).contains(&status) => Value::Null,
            Err(_) => {
                return Err(GatewayError::with_status(
                    502,
                    format!("Codex {action}没有返回有效数据"),
                ))
            }
        };
        Ok(Reply { status, body })
    };
    tokio::time::timeout(TIMEOUT, read).await.map_err(|_| {
        GatewayError::with_status(504, format!("Codex {action}超时，请检查账号出口"))
    })?
}

fn network_error(action: &str, error: &reqwest::Error) -> GatewayError {
    // reqwest 错误可能含 OAuth 查询参数或代理口令，管理接口不回显整条错误链。
    GatewayError::with_status(
        if error.is_timeout() { 504 } else { 502 },
        format!(
            "Codex {action}{}，请检查账号出口",
            if error.is_timeout() {
                "超时"
            } else {
                "连接失败"
            }
        ),
    )
}

pub(super) fn token_error_code(body: &Value) -> Option<String> {
    body.get("error")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/error/code").and_then(Value::as_str))
        .or_else(|| body.get("code").and_then(Value::as_str))
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 80
                && value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
        })
        .map(str::to_string)
}

pub(super) fn code(body: &Value) -> Option<String> {
    token_error_code(body).or_else(|| {
        body.pointer("/error/type")
            .and_then(Value::as_str)
            .or_else(|| body.pointer("/detail/code").and_then(Value::as_str))
            .or_else(|| body.pointer("/detail/type").and_then(Value::as_str))
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 80
                    && value
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
            })
            .map(str::to_string)
    })
}

pub(super) fn response_error(action: &str, reply: &Reply) -> GatewayError {
    let code = code(&reply.body);
    let suffix = code
        .as_ref()
        .map(|code| format!("（{code}）"))
        .unwrap_or_default();
    let mut error = GatewayError::with_status(
        if reply.status < 400 {
            502
        } else {
            i32::from(reply.status)
        },
        format!("Codex {action}失败，HTTP {}{suffix}", reply.status),
    );
    if let Some(code) = code {
        error = error.with_code(code);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_client_version_meets_gpt_6_3_astra_requirement() {
        assert_eq!(REFERENCE_VERSION, "0.177.3");
        assert!(
            numbers(&version()) >= numbers("0.177.3"),
            "Codex 默认 client_version 应不低于 0.177.3"
        );
    }

    #[test]
    fn extracts_only_stable_versions_from_release_sources() {
        assert_eq!(
            parse_version_from_source("npm", &json!({ "version": "0.178.2" })).as_deref(),
            Some("0.178.2")
        );
        assert_eq!(
            parse_version_from_source("npmmirror", &json!({ "version": " 0.179.0 " })).as_deref(),
            Some("0.179.0")
        );
        assert_eq!(
            parse_version_from_source("github", &json!({ "tag_name": "rust-v0.180.1" })).as_deref(),
            Some("0.180.1")
        );
        assert_eq!(
            parse_version_from_source("github", &json!({ "tag_name": "v0.181.0" })).as_deref(),
            Some("0.181.0")
        );
        // 拒绝预发布版本与非法字符串
        assert!(
            parse_version_from_source("npm", &json!({ "version": "0.182.0-alpha.1" })).is_none()
        );
        assert!(
            parse_version_from_source("github", &json!({ "tag_name": "rust-v0.182.0-beta.2" }))
                .is_none()
        );
        assert!(parse_version_from_source("npm", &json!({ "version": "latest" })).is_none());
    }

    #[test]
    fn candidate_version_only_moves_forward() {
        let mut current = "0.177.3".to_string();
        assert_eq!(apply_candidate_version(&mut current, "0.171.0"), None);
        assert_eq!(current, "0.177.3");
        assert_eq!(apply_candidate_version(&mut current, "0.177.3"), None);
        assert_eq!(current, "0.177.3");
        assert_eq!(
            apply_candidate_version(&mut current, "0.178.0").as_deref(),
            Some("0.177.3")
        );
        assert_eq!(current, "0.178.0");
    }
}
