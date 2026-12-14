//! 第三方沙箱插件公网访问层：严格 HTTPS、禁止私网/本机地址、DNS 绑定与受控跳转。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use serde_json::Value;

use crate::server::core::egress;
use crate::server::core::update::{client as update_client, website};

const MAX_REDIRECTS: usize = 5;
const MAX_ERROR_BODY_BYTES: usize = 4096;
const ERROR_BODY_TIMEOUT_MS: u64 = 3_000;
const USER_AGENT: &str = "agent2api-third-party-plugin/1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadError {
    pub status: Option<u16>,
    pub message: String,
}

impl DownloadError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
        }
    }

    pub fn http(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            message: message.into(),
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(404)
    }
}

pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => is_forbidden_v6(v6),
    }
}

fn is_forbidden_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 198 && (b == 18 || b == 19)) // 基准测试网段 198.18.0.0/15
        || a == 0
        || a >= 240
}

fn is_forbidden_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_forbidden_v4(mapped);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg0 & 0xfe00) == 0xfc00 // ULA fc00::/7
        || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (seg0 & 0xffc0) == 0xfec0 // site-local fec0::/10
}

pub fn validate_public_https_url(raw: &str) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return Err("插件源地址不能为空且不能超过 1024 个字符".to_string());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "插件源地址格式无效".to_string())?;
    if parsed.scheme() != "https" {
        return Err("第三方插件源和下载地址只允许使用 HTTPS".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("地址不能包含账号或密码".to_string());
    }
    if parsed.fragment().is_some() {
        return Err("地址不能包含锚点片段（#）".to_string());
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .filter(|host| !host.is_empty())
        .ok_or_else(|| "地址缺少有效域名".to_string())?;
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
        || host.ends_with(".home.arpa")
    {
        return Err("不允许访问本机或局域网内网地址".to_string());
    }
    if let Ok(ip) = host.trim_matches(|ch| ch == '[' || ch == ']').parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err("不允许访问本机、私网或保留 IP 地址".to_string());
        }
    }
    Ok(parsed)
}

async fn resolve_public_addrs(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let resolved = tokio::time::timeout(
        Duration::from_secs(8),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| format!("解析域名 {host} 超时"))?
    .map_err(|error| format!("解析域名 {host} 失败：{error}"))?;
    let mut addrs = Vec::new();
    for addr in resolved {
        if is_forbidden_ip(addr.ip()) {
            return Err(format!("域名 {host} 解析到本机或私网地址，已拒绝连接"));
        }
        addrs.push(addr);
    }
    if addrs.is_empty() {
        return Err(format!("域名 {host} 没有可用的公网地址"));
    }
    Ok(addrs)
}

pub async fn fetch_public_bytes_checked(
    raw_url: &str,
    accept: &str,
    max_bytes: usize,
    timeout_ms: u64,
) -> Result<(Vec<u8>, Option<String>), DownloadError> {
    let initial = validate_public_https_url(raw_url).map_err(DownloadError::new)?;
    let candidates = update_client::resolve_egress_candidates().map_err(DownloadError::new)?;
    let mut last_error = DownloadError::new("无法连接第三方地址");

    for (_, egress_target) in candidates {
        let mut target = initial.clone();
        let attempt = async {
            for _ in 0..=MAX_REDIRECTS {
                let host = target
                    .host_str()
                    .ok_or_else(|| DownloadError::new("地址缺少主机名"))?
                    .to_string();
                let port = target.port_or_known_default().unwrap_or(443);
                let client = match &egress_target {
                    update_client::UpdateEgress::Proxy(proxy) => {
                        egress::resolved_client(Some(proxy), false, "", &[])
                            .map_err(DownloadError::new)?
                    }
                    update_client::UpdateEgress::SystemProxy
                        if crate::server::core::proxies::system::intercepts(target.as_str()) =>
                    {
                        egress::resolved_client(None, true, "", &[]).map_err(DownloadError::new)?
                    }
                    update_client::UpdateEgress::SystemProxy
                    | update_client::UpdateEgress::Direct => {
                        let addrs = resolve_public_addrs(&host, port)
                            .await
                            .map_err(DownloadError::new)?;
                        egress::resolved_client(None, false, &host, &addrs)
                            .map_err(DownloadError::new)?
                    }
                };
                let response = tokio::time::timeout(
                    Duration::from_millis(timeout_ms.min(25_000)),
                    client
                        .get(target.clone())
                        .header(reqwest::header::USER_AGENT, USER_AGENT)
                        .header(reqwest::header::ACCEPT, accept)
                        .header(reqwest::header::ACCEPT_ENCODING, "identity")
                        .send(),
                )
                .await
                .map_err(|_| DownloadError::new(format!("连接 {host} 超时")))?
                .map_err(|error| {
                    DownloadError::new(format!(
                        "无法连接 {host}：{}",
                        egress::describe_error_detail(&error)
                    ))
                })?;

                if response.status().is_redirection() {
                    let location = response
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|value| value.to_str().ok())
                        .ok_or_else(|| DownloadError::new("跳转响应缺少目标地址"))?;
                    let next = target
                        .join(location)
                        .map_err(|_| DownloadError::new("跳转目标地址无效"))?;
                    target = validate_public_https_url(next.as_str()).map_err(DownloadError::new)?;
                    continue;
                }
                if !response.status().is_success() {
                    let status = response.status().as_u16();
                    return Err(DownloadError::http(status, format!("远端返回 HTTP {status}")));
                }
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let bytes = read_limited(response, max_bytes, timeout_ms)
                    .await
                    .map_err(DownloadError::new)?;
                return Ok((bytes, content_type));
            }
            Err(DownloadError::new("跳转次数过多"))
        }
        .await;

        match attempt {
            Ok(result) => return Ok(result),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

pub async fn fetch_public_bytes(
    raw_url: &str,
    accept: &str,
    max_bytes: usize,
    timeout_ms: u64,
) -> Result<(Vec<u8>, Option<String>), String> {
    fetch_public_bytes_checked(raw_url, accept, max_bytes, timeout_ms)
        .await
        .map_err(|error| error.message)
}

pub async fn fetch_public_json(raw_url: &str, max_bytes: usize, timeout_ms: u64) -> Result<Value, String> {
    let (bytes, _) = fetch_public_bytes(raw_url, "application/json", max_bytes, timeout_ms).await?;
    serde_json::from_slice(&bytes).map_err(|_| "远端返回的不是合法 JSON".to_string())
}

fn extract_website_error(bytes: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(bytes).ok()?;
    let raw = parsed
        .get("error")
        .or_else(|| parsed.get("message"))
        .and_then(Value::as_str)?;
    let cleaned = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed: String = cleaned
        .chars()
        .filter(|ch| !ch.is_control())
        .take(200)
        .collect();
    (!trimmed.is_empty()).then_some(trimmed)
}

async fn read_error_snippet(mut response: reqwest::Response) -> Option<String> {
    let bytes = tokio::time::timeout(Duration::from_millis(ERROR_BODY_TIMEOUT_MS), async {
        let mut out = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            if out.len() >= MAX_ERROR_BODY_BYTES {
                break;
            }
        }
        Some(out)
    })
    .await
    .ok()??;
    extract_website_error(&bytes)
}

pub async fn download_community_wasm_asset(
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, DownloadError> {
    if !website::community_plugins_download_url(url) {
        return Err(DownloadError::new("社区沙箱插件下载地址不在官网受控分发路径内"));
    }
    let headers = vec![
        ("User-Agent".to_string(), USER_AGENT.to_string()),
        ("Accept".to_string(), "application/octet-stream".to_string()),
    ];
    let response = website::request(url, &headers, Some(90_000))
        .await
        .map_err(|error| DownloadError::new(error.message))?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let message = match read_error_snippet(response).await {
            Some(detail) => format!("下载社区插件包失败：{detail}"),
            None => format!("下载社区插件包失败：官网返回 HTTP {status}"),
        };
        return Err(DownloadError::http(status, message));
    }
    read_limited(response, max_bytes, 90_000)
        .await
        .map_err(DownloadError::new)
}

async fn read_limited(
    mut response: reqwest::Response,
    max_bytes: usize,
    timeout_ms: u64,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|size| size > max_bytes as u64)
    {
        return Err(format!(
            "文件超过 {} MiB 上限",
            (max_bytes / (1024 * 1024)).max(1)
        ));
    }
    tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        let mut out = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("下载中断：{error}"))?
        {
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(format!(
                    "文件超过 {} MiB 上限",
                    (max_bytes / (1024 * 1024)).max(1)
                ));
            }
            out.extend_from_slice(&chunk);
        }
        if out.is_empty() {
            return Err("下载到的内容为空".to_string());
        }
        Ok(out)
    })
    .await
    .map_err(|_| "下载超时".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_private_and_non_https_urls() {
        assert!(validate_public_https_url("http://example.com/plugins.json").is_err());
        assert!(validate_public_https_url("https://localhost/plugins.json").is_err());
        assert!(validate_public_https_url("https://127.0.0.1/plugins.json").is_err());
        assert!(validate_public_https_url("https://192.168.1.5/plugins.json").is_err());
        assert!(validate_public_https_url("https://10.0.0.1/plugins.json").is_err());
        assert!(validate_public_https_url("https://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_public_https_url("https://[::1]/plugins.json").is_err());
        assert!(validate_public_https_url("https://user:pass@example.com/a.json").is_err());
        assert!(validate_public_https_url("https://plugins.example.com/catalog.json").is_ok());
    }

    #[test]
    fn extracts_website_json_error_reason_and_tracks_404() {
        let body = r#"{"success":false,"error":"该社区插件版本未被收录或已下架"}"#.as_bytes();
        assert_eq!(
            extract_website_error(body).as_deref(),
            Some("该社区插件版本未被收录或已下架")
        );
        assert_eq!(
            extract_website_error(r#"{"message":"  暂不可用\n请稍后重试 "}"#.as_bytes()).as_deref(),
            Some("暂不可用 请稍后重试")
        );
        assert_eq!(extract_website_error(b"<html>404</html>"), None);
        assert_eq!(extract_website_error(br#"{"error":"   "}"#), None);

        assert!(DownloadError::http(404, "not found").is_not_found());
        assert!(!DownloadError::http(502, "bad gateway").is_not_found());
        assert!(!DownloadError::new("timeout").is_not_found());
    }
}
