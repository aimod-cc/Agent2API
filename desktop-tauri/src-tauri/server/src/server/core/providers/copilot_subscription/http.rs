//! GitHub Copilot 订阅的受控传输层：固定官方域名、严格代理策略、有界读取与错误脱敏。

use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;

use crate::server::core::{egress, proxies::ResolvedProxy};
use crate::server::errors::GatewayError;

pub(super) const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
pub(super) const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub(super) const OAUTH_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub(super) const DEFAULT_VERIFICATION_URI: &str = "https://github.com/login/device";
pub(super) const COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
pub(super) const COPILOT_USER_URL: &str = "https://api.github.com/copilot_internal/user";
pub(super) const GITHUB_USER_URL: &str = "https://api.github.com/user";
pub(super) const DEFAULT_API_BASE: &str = "https://api.githubcopilot.com";

pub(super) const EDITOR_VERSION: &str = "vscode/1.100.0";
pub(super) const EDITOR_PLUGIN_VERSION: &str = "copilot-chat/0.27.0";
pub(super) const USER_AGENT: &str = "GitHubCopilotChat/0.27.0";
pub(super) const COPILOT_INTEGRATION_ID: &str = "vscode-chat";
pub(super) const GITHUB_API_VERSION: &str = "2025-04-01";

const TIMEOUT: Duration = Duration::from_secs(25);

pub(super) struct Reply {
    pub status: u16,
    pub body: Value,
}

/// 严格校验 Copilot 推理端点基址，只允许 https 且主机位于 githubcopilot.com 域下，防止异常响应引发 SSRF。
pub(super) fn validate_api_base(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "githubcopilot.com" && !host.ends_with(".githubcopilot.com") {
        return None;
    }
    let path = parsed.path().trim_end_matches('/');
    let port_suffix = match parsed.port() {
        Some(port) => format!(":{port}"),
        None => String::new(),
    };
    Some(format!("https://{host}{port_suffix}{path}"))
}

/// 校验设备授权页面地址必须属于 https://github.com/ 域名。
pub(super) fn validate_verification_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if parsed.scheme() == "https"
            && parsed
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
            && parsed.username().is_empty()
            && parsed.password().is_none()
        {
            return parsed.to_string();
        }
    }
    DEFAULT_VERIFICATION_URI.to_string()
}

pub(super) fn client(
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
) -> Result<reqwest::Client, GatewayError> {
    egress::resolved_client(proxy, proxy.is_none() && system_proxy, "", &[]).map_err(|_| {
        GatewayError::with_status(502, "Copilot 账号出口无法建立，未回退直连")
            .with_code("account_proxy_unavailable")
    })
}

pub(super) fn github_headers(github_token: &str) -> Vec<(String, String)> {
    vec![
        ("Authorization".into(), format!("token {github_token}")),
        ("Accept".into(), "application/json".into()),
        ("Editor-Version".into(), EDITOR_VERSION.into()),
        ("Editor-Plugin-Version".into(), EDITOR_PLUGIN_VERSION.into()),
        ("User-Agent".into(), USER_AGENT.into()),
        ("X-GitHub-Api-Version".into(), GITHUB_API_VERSION.into()),
    ]
}

pub(super) fn copilot_headers(copilot_token: &str) -> Vec<(String, String)> {
    vec![
        ("Authorization".into(), format!("Bearer {copilot_token}")),
        ("Accept".into(), "application/json".into()),
        ("Editor-Version".into(), EDITOR_VERSION.into()),
        ("Editor-Plugin-Version".into(), EDITOR_PLUGIN_VERSION.into()),
        ("Copilot-Integration-Id".into(), COPILOT_INTEGRATION_ID.into()),
        ("Openai-Intent".into(), "conversation-panel".into()),
        ("User-Agent".into(), USER_AGENT.into()),
        ("X-GitHub-Api-Version".into(), GITHUB_API_VERSION.into()),
    ]
}

pub(super) fn oauth_headers() -> Vec<(String, String)> {
    vec![
        ("Accept".into(), "application/json".into()),
        ("User-Agent".into(), USER_AGENT.into()),
    ]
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
                format!("Copilot {action}响应过大"),
            ));
        }
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| network_error(action, &error))?;
            if bytes.len().saturating_add(chunk.len()) > limit {
                return Err(GatewayError::with_status(
                    502,
                    format!("Copilot {action}响应过大"),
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
                    format!("Copilot {action}没有返回有效数据"),
                ))
            }
        };
        Ok(Reply { status, body })
    };
    tokio::time::timeout(TIMEOUT, read).await.map_err(|_| {
        GatewayError::with_status(504, format!("Copilot {action}超时，请检查账号出口"))
    })?
}

fn network_error(action: &str, error: &reqwest::Error) -> GatewayError {
    GatewayError::with_status(
        if error.is_timeout() { 504 } else { 502 },
        format!(
            "Copilot {action}{}，请检查账号出口",
            if error.is_timeout() {
                "超时"
            } else {
                "连接失败"
            }
        ),
    )
}

pub(super) fn error_code(body: &Value) -> Option<String> {
    body.get("error")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/error/code").and_then(Value::as_str))
        .or_else(|| body.pointer("/error/type").and_then(Value::as_str))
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

pub(super) fn response_error(action: &str, reply: &Reply) -> GatewayError {
    let code = error_code(&reply.body);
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
        format!("Copilot {action}失败，HTTP {}{suffix}", reply.status),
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
    fn validate_api_base_allows_only_official_https_copilot_hosts() {
        assert_eq!(
            validate_api_base("https://api.githubcopilot.com/"),
            Some("https://api.githubcopilot.com".to_string())
        );
        assert_eq!(
            validate_api_base("https://api.individual.githubcopilot.com"),
            Some("https://api.individual.githubcopilot.com".to_string())
        );
        assert_eq!(
            validate_api_base("https://githubcopilot.com/custom"),
            Some("https://githubcopilot.com/custom".to_string())
        );
        assert!(validate_api_base("http://api.githubcopilot.com").is_none());
        assert!(validate_api_base("https://evil-githubcopilot.com").is_none());
        assert!(validate_api_base("https://api.githubcopilot.com.evil.test").is_none());
        assert!(validate_api_base("https://user:pass@api.githubcopilot.com").is_none());
        assert!(validate_api_base("https://api.githubcopilot.com?x=1").is_none());
    }

    #[test]
    fn validate_verification_uri_enforces_github_https() {
        assert_eq!(
            validate_verification_uri("https://github.com/login/device"),
            "https://github.com/login/device"
        );
        assert_eq!(
            validate_verification_uri("https://evil.example/login"),
            DEFAULT_VERIFICATION_URI
        );
        assert_eq!(
            validate_verification_uri("http://github.com/login/device"),
            DEFAULT_VERIFICATION_URI
        );
    }
}
