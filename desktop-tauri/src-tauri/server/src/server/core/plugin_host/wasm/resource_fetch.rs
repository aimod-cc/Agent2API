//! 公网图片下载只产出本次调用的资源，不借用账号凭据或插件请求头。
//! 直连出口会逐跳校验并固定 DNS 解析结果；所有下载错误均不回显 URL、响应正文或底层错误。

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use reqwest::header::{CONTENT_ENCODING, CONTENT_TYPE, LOCATION};
use serde_json::json;
use url::Url;

use super::managed_task::OrdinaryPolicy;
use crate::server::core::proxies::{self, resolve_account_proxy, ResolvedProxy, CLASH_MIXED_UID};

pub(super) const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const MAX_URL_BYTES: usize = 8192;
/// 单次建立连接并等待响应头的超时
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// 接收图片正文时相邻两片数据的最大空闲间隔：只要持续有字节到达就不半路掐断
const CHUNK_IDLE_TIMEOUT: Duration = Duration::from_secs(25);
/// 非最后一条备用出口的兜底上限（防止首条代理吃光 150s 总预算，饿死后续备用出口）
const NON_FINAL_ROUTE_TIMEOUT: Duration = Duration::from_secs(45);
/// 单一出口的整图下载兜底上限（含同出口重试）
const SINGLE_ROUTE_TIMEOUT: Duration = Duration::from_secs(120);
/// 含备用出口回退时的整次下载总上限
const TOTAL_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(150);
const DIRECT_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
/// 同一出口遇到超时、连接中断或 5xx/429 时的最大尝试次数（仅重试 GET 拉图，不会重复提交生图）
const MAX_ATTEMPTS_PER_ROUTE: usize = 3;
const RETRY_BACKOFF_MS: [u64; 2] = [1_000, 2_000];

pub(super) struct Image {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Egress {
    pub account_proxy: Option<ResolvedProxy>,
    pub direct_override: bool,
    pub system_proxy_when_unset: bool,
}

enum AttemptError {
    Retryable(proto::WireError),
    Fatal(proto::WireError),
}

fn route_attempt_limit(proxy: Option<&ResolvedProxy>, has_more: bool) -> usize {
    if proxy.is_none() && has_more {
        1
    } else if has_more {
        2
    } else {
        MAX_ATTEMPTS_PER_ROUTE
    }
}

fn retry_backoff(attempt: usize) -> Duration {
    let index = attempt.min(RETRY_BACKOFF_MS.len().saturating_sub(1));
    Duration::from_millis(RETRY_BACKOFF_MS[index])
}

fn is_retryable_http_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500..=599)
        && !matches!(status.as_u16(), 501 | 505)
}

fn invalid(message: &str) -> proto::WireError {
    proto::WireError::with_code(message, "bad_params")
}

fn forbidden() -> proto::WireError {
    proto::WireError::with_code("公共图片地址不能指向本机、内网、保留地址或未授权端口", "forbidden")
}

fn limit(message: &str) -> proto::WireError {
    proto::WireError::with_code(message, "plugin_resource_limit")
}

fn reference(value: &str) -> Result<(), proto::WireError> {
    if value.is_empty() || value.len() > MAX_URL_BYTES
        || value.chars().any(|ch| ch.is_control() || ch.is_whitespace()) || value.contains('\\') {
        return Err(invalid("公共图片地址无效或超过长度限制"));
    }
    // URL 解析器会消去空 userinfo，并容忍缺失或多余的斜杠；先拒绝这些歧义形式。
    if value.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("https:"))
        && !value.get(6..).is_some_and(|rest| rest.starts_with("//")) {
        return Err(invalid("公共图片地址格式无效"));
    }
    let authority = value.strip_prefix("//").or_else(|| value.split_once("://").map(|(_, rest)| rest));
    if authority.is_some_and(|rest| rest.split(['/', '?', '#']).next()
        .is_none_or(|part| part.is_empty() || part.contains('@'))) {
        return Err(invalid("公共图片地址不能包含登录凭据或空主机"));
    }
    Ok(())
}

fn checked_url(url: &Url) -> Result<(), proto::WireError> {
    reference(url.as_str())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || url.fragment().is_some() {
        return Err(invalid("公共图片仅支持不含登录凭据或片段的 HTTPS 地址"));
    }
    if url.port_or_known_default() != Some(443) { return Err(forbidden()); }
    let host = url.host_str().ok_or_else(|| invalid("公共图片地址缺少主机"))?
        .trim_matches(['[', ']']).trim_end_matches('.');
    let lower = host.to_ascii_lowercase();
    if lower.is_empty() || lower == "localhost"
        || [".localhost", ".local", ".internal", ".home.arpa"].iter().any(|suffix| lower.ends_with(*suffix))
        || host.parse::<IpAddr>().is_err() && !host.contains('.') {
        return Err(forbidden());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !public_ip(ip) {
            return Err(forbidden());
        }
    }
    Ok(())
}

fn is_fake_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            a == 198 && matches!(b, 18 | 19)
        }
        IpAddr::V6(ip) => ip.to_ipv4_mapped().is_some_and(|v4| is_fake_ip(IpAddr::V4(v4))),
    }
}

fn public_ip(address: IpAddr) -> bool {
    // 与已有图片下载的公网策略一致，并封闭特殊用途地址；不开放转换/隧道前缀。
    // 特殊用途依据 IANA registries / RFC 6890、7526、9637。
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private() && !ip.is_loopback() && !ip.is_link_local() && !ip.is_multicast()
                && !ip.is_broadcast() && !ip.is_documentation() && a > 0 && a < 224
                && !(a == 100 && (64..=127).contains(&b)) && !(a == 198 && matches!(b, 18 | 19))
                && !(a == 192 && b == 0 && c == 0) && !(a == 192 && b == 88 && c == 99)
        }
        IpAddr::V6(ip) => {
            if let Some(ip) = ip.to_ipv4_mapped() { return public_ip(IpAddr::V4(ip)); }
            let parts = ip.segments();
            parts[0] & 0xe000 == 0x2000 && parts[0] != 0x2002
                && !(parts[0] == 0x2001 && (parts[1] < 0x0200 || parts[1] == 0x0db8))
                && parts[0] != 0x3ffe && !(parts[0] == 0x3fff && parts[1] & 0xf000 == 0)
        }
    }
}

async fn addresses(url: &Url, has_proxy_fallback: bool) -> Result<(String, Vec<SocketAddr>), AttemptError> {
    checked_url(url).map_err(AttemptError::Fatal)?;
    let host = url.host_str().ok_or_else(|| AttemptError::Fatal(invalid("公共图片地址缺少主机")))?
        .trim_matches(['[', ']']).to_string();
    let is_literal = host.parse::<IpAddr>().is_ok();
    let mut addresses = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, 443)]
    } else {
        tokio::net::lookup_host((host.as_str(), 443)).await
            .map_err(|_| {
                let err = super::error("公共图片域名解析失败");
                if has_proxy_fallback { AttemptError::Retryable(err) } else { AttemptError::Fatal(err) }
            })?
            .collect::<Vec<_>>()
    };
    if addresses.is_empty() {
        let err = super::error("公共图片域名解析失败");
        return Err(if has_proxy_fallback { AttemptError::Retryable(err) } else { AttemptError::Fatal(err) });
    }
    // 不能先过滤或截取 DNS 答案；混入任何非公网地址时整次请求均拒绝。
    if addresses.iter().any(|address| !public_ip(address.ip())) {
        if !is_literal
            && has_proxy_fallback
            && addresses.iter().all(|address| public_ip(address.ip()) || is_fake_ip(address.ip()))
        {
            return Err(AttemptError::Retryable(forbidden()));
        }
        return Err(AttemptError::Fatal(forbidden()));
    }
    addresses.sort_unstable();
    addresses.dedup();
    if addresses.len() > 64 {
        return Err(AttemptError::Fatal(super::error("公共图片域名返回的地址过多")));
    }
    Ok((host, addresses))
}

/// 先在响应头拦截明显的非图片文本/HTML/JSON/SVG，具体图片类型最终以真实字节魔数为准。
fn validate_header_mime(headers: &reqwest::header::HeaderMap) -> Result<(), proto::WireError> {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let value = values.next().and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next()).map(str::trim).unwrap_or("");
    if values.next().is_some() {
        return Err(super::error("公共图片响应包含冲突的内容类型"));
    }
    if value.is_empty()
        || value.eq_ignore_ascii_case("image/png")
        || value.eq_ignore_ascii_case("image/jpeg")
        || value.eq_ignore_ascii_case("image/jpg")
        || value.eq_ignore_ascii_case("image/webp")
        || value.eq_ignore_ascii_case("application/octet-stream")
        || value.eq_ignore_ascii_case("binary/octet-stream")
    {
        Ok(())
    } else {
        Err(super::error("公共下载仅支持 PNG、JPEG 或 WebP 图片"))
    }
}

fn detect_image_mime(bytes: &[u8]) -> Result<&'static str, proto::WireError> {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => Ok("image/png"),
        Ok(image::ImageFormat::Jpeg) => Ok("image/jpeg"),
        Ok(image::ImageFormat::WebP) if bytes.get(8..12) == Some(b"WEBP".as_slice()) => Ok("image/webp"),
        _ => Err(super::error("公共下载内容不是支持的图片编码")),
    }
}

fn same_proxy(left: &ResolvedProxy, right: &ResolvedProxy) -> bool {
    left.protocol == right.protocol
        && left.host == right.host
        && left.port == right.port
        && left.username == right.username
        && left.password == right.password
        && left.non_direct == right.non_direct
}

fn push_unique_proxy(list: &mut Vec<Option<ResolvedProxy>>, candidate: Option<ResolvedProxy>) {
    let duplicate = match &candidate {
        None => list.iter().any(Option::is_none),
        Some(proxy) => list.iter().flatten().any(|existing| same_proxy(existing, proxy)),
    };
    if !duplicate {
        list.push(candidate);
    }
}

fn egress_candidates(
    ordinary: OrdinaryPolicy,
    egress: &Egress,
    system_proxy: Option<ResolvedProxy>,
    clash_proxy: Option<ResolvedProxy>,
) -> Vec<Option<ResolvedProxy>> {
    if ordinary.applies() || egress.direct_override {
        return vec![None];
    }
    if let Some(proxy) = &egress.account_proxy {
        return vec![Some(proxy.clone())];
    }
    let mut candidates = Vec::new();
    if egress.system_proxy_when_unset {
        if let Some(proxy) = system_proxy {
            push_unique_proxy(&mut candidates, Some(proxy));
        }
        if let Some(proxy) = clash_proxy {
            push_unique_proxy(&mut candidates, Some(proxy));
        }
        push_unique_proxy(&mut candidates, None);
    } else {
        push_unique_proxy(&mut candidates, None);
        if let Some(proxy) = system_proxy {
            push_unique_proxy(&mut candidates, Some(proxy));
        }
        if let Some(proxy) = clash_proxy {
            push_unique_proxy(&mut candidates, Some(proxy));
        }
    }
    candidates
}

fn resolve_candidates(ordinary: OrdinaryPolicy, egress: &Egress) -> Vec<Option<ResolvedProxy>> {
    if ordinary.applies() || egress.direct_override || egress.account_proxy.is_some() {
        return egress_candidates(ordinary, egress, None, None);
    }
    let system_proxy = proxies::system::upstream().ok().filter(|proxy| proxy.port.is_some());
    let clash_proxy = resolve_account_proxy(Some(&json!({
        "source": "clash",
        "listenerUid": CLASH_MIXED_UID,
    })))
    .and_then(|resolution| resolution.resolved().cloned())
    .filter(|proxy| proxy.port.is_some());
    egress_candidates(ordinary, egress, system_proxy, clash_proxy)
}

pub(super) async fn download(
    url: &str,
    remaining: usize,
    downloaded: &mut usize,
    ordinary: OrdinaryPolicy,
    egress: &Egress,
) -> Result<Image, proto::WireError> {
    if *downloaded >= MAX_TOTAL_BYTES { return Err(limit("单次调用公共图片下载累计超过 64 MiB")); }
    if remaining == 0 { return Err(limit("单次调用资源总量超过 128 MiB")); }
    reference(url)?;
    ordinary.check_public_url(url)?;
    let parsed = Url::parse(url).map_err(|_| invalid("公共图片地址格式无效"))?;
    checked_url(&parsed)?;

    let candidates = resolve_candidates(ordinary, egress);
    let total_budget = if candidates.len() > 1 { TOTAL_DOWNLOAD_TIMEOUT } else { SINGLE_ROUTE_TIMEOUT };
    // 不 spawn：宿主取消/关闭实例会直接 drop 此 future 和响应体；预算按已读取字节立即记账。
    tokio::time::timeout(total_budget, async {
        let mut last_error = None;
        for (index, proxy) in candidates.iter().enumerate() {
            let has_more = index + 1 < candidates.len();
            let has_proxy_fallback = candidates[index + 1..].iter().any(Option::is_some);
            let max_attempts = route_attempt_limit(proxy.as_ref(), has_more);
            let run_route = async {
                let mut route_error = None;
                for attempt in 0..max_attempts {
                    match request_via_candidate(
                        parsed.clone(),
                        proxy.as_ref(),
                        has_more,
                        has_proxy_fallback,
                        remaining,
                        downloaded,
                        ordinary,
                    )
                    .await
                    {
                        Ok(image) => return Ok(image),
                        Err(AttemptError::Fatal(err)) => return Err(AttemptError::Fatal(err)),
                        Err(AttemptError::Retryable(err)) => {
                            route_error = Some(err);
                            if attempt + 1 < max_attempts {
                                tokio::time::sleep(retry_backoff(attempt)).await;
                            }
                        }
                    }
                }
                Err(AttemptError::Retryable(
                    route_error.unwrap_or_else(|| super::error("公共图片下载连接失败")),
                ))
            };
            let route_result = if has_more {
                tokio::time::timeout(NON_FINAL_ROUTE_TIMEOUT, run_route)
                    .await
                    .unwrap_or_else(|_| {
                        Err(AttemptError::Retryable(proto::WireError::with_code(
                            "公共图片下载超时",
                            "timeout",
                        )))
                    })
            } else {
                run_route.await
            };
            match route_result {
                Ok(image) => return Ok(image),
                Err(AttemptError::Fatal(err)) => return Err(err),
                Err(AttemptError::Retryable(err)) => {
                    last_error = Some(err);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| super::error("公共图片下载连接失败")))
    })
    .await
    .map_err(|_| proto::WireError::with_code("公共图片下载超时", "timeout"))?
}

async fn request_via_candidate(
    mut url: Url,
    proxy: Option<&ResolvedProxy>,
    has_more: bool,
    has_proxy_fallback: bool,
    remaining: usize,
    downloaded: &mut usize,
    ordinary: OrdinaryPolicy,
) -> Result<Image, AttemptError> {
    let _network = crate::server::core::runtime_capacity::try_acquire(
        crate::server::core::runtime_capacity::Class::Network,
        "public-images",
    ).map_err(AttemptError::Fatal)?;
    for redirects in 0..=MAX_REDIRECTS {
        ordinary.check_public_url(url.as_str()).map_err(AttemptError::Fatal)?;
        checked_url(&url).map_err(AttemptError::Fatal)?;
        let client = if let Some(proxy) = proxy {
            crate::server::core::egress::image_download_client(Some(proxy), false, "", &[])
                .map_err(|_| AttemptError::Fatal(super::error("无法创建公共图片下载连接")))?
        } else {
            let (host, addresses) = addresses(&url, has_proxy_fallback).await?;
            // 复用宿主现有 no_proxy + no_redirect + resolve_to_addrs 客户端；
            // TLS 仍验证 URL 的原始域名，不使用插件请求头或任何凭据头。
            crate::server::core::egress::image_download_client(None, false, &host, &addresses)
                .map_err(|_| AttemptError::Fatal(super::error("无法创建公共图片下载连接")))?
        };
        // 不在 reqwest 请求上绑死整包超时，改由下方分别守护响应头超时与逐分片空闲超时，
        // 避免高清大图正在稳定传输时被整包短超时半路掐断。
        let send = client.get(url.clone())
            .header("user-agent", "Agent2API-PublicImages/1.0")
            .header("accept", "image/png, image/jpeg, image/webp")
            .header("accept-encoding", "identity")
            .send();
        let header_budget = if proxy.is_none() && has_more {
            DIRECT_PROBE_TIMEOUT
        } else {
            HEADER_TIMEOUT
        };
        let mut response = tokio::time::timeout(header_budget, send)
            .await
            .map_err(|_| AttemptError::Retryable(proto::WireError::with_code("公共图片下载超时", "timeout")))?
            .map_err(|err| {
                if err.is_timeout() {
                    AttemptError::Retryable(proto::WireError::with_code("公共图片下载超时", "timeout"))
                } else {
                    AttemptError::Retryable(super::error("公共图片下载连接失败"))
                }
            })?;
        if response.status().is_redirection() {
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Err(AttemptError::Fatal(super::error("公共图片返回了不支持的跳转状态")));
            }
            if redirects == MAX_REDIRECTS {
                return Err(AttemptError::Fatal(super::error("公共图片跳转超过 3 次限制")));
            }
            let mut locations = response.headers().get_all(LOCATION).iter();
            let location = locations.next().and_then(|value| value.to_str().ok())
                .ok_or_else(|| AttemptError::Fatal(super::error("公共图片跳转缺少有效的目标地址")))?;
            if locations.next().is_some() {
                return Err(AttemptError::Fatal(super::error("公共图片跳转目标不明确")));
            }
            reference(location).map_err(AttemptError::Fatal)?;
            url = ordinary.redirect(&url, location).map_err(AttemptError::Fatal)?;
            continue;
        }
        // 无 Range 请求只接受完整 200 响应，不把 206 或空响应当成完整图片。
        if response.status() != reqwest::StatusCode::OK {
            let err = super::error(format!(
                "公共图片下载返回 HTTP {}",
                response.status().as_u16()
            ));
            return Err(if is_retryable_http_status(response.status()) {
                AttemptError::Retryable(err)
            } else {
                AttemptError::Fatal(err)
            });
        }
        validate_header_mime(response.headers()).map_err(AttemptError::Fatal)?;
        if response.headers().get_all(CONTENT_ENCODING).iter().any(|value|
            value.to_str().map_or(true, |value| !value.trim().eq_ignore_ascii_case("identity"))) {
            return Err(AttemptError::Fatal(super::error("公共图片响应使用了不支持的内容压缩")));
        }
        let budget = MAX_IMAGE_BYTES.min(remaining).min(MAX_TOTAL_BYTES.saturating_sub(*downloaded));
        if response.content_length().is_some_and(|length| length > budget as u64) {
            return Err(AttemptError::Fatal(limit("公共图片超过单图 32 MiB、累计 64 MiB 或资源总量 128 MiB 限制")));
        }
        let memory = crate::server::core::runtime_capacity::MemoryBudget::new();
        let mut bytes = Vec::new();
        loop {
            let chunk = tokio::time::timeout(CHUNK_IDLE_TIMEOUT, response.chunk())
                .await
                .map_err(|_| AttemptError::Retryable(proto::WireError::with_code("公共图片下载超时", "timeout")))?
                .map_err(|err| {
                    if err.is_timeout() {
                        AttemptError::Retryable(proto::WireError::with_code("公共图片下载超时", "timeout"))
                    } else {
                        AttemptError::Retryable(super::error("公共图片下载中断"))
                    }
                })?;
            let Some(chunk) = chunk else { break; };
            // 仅暂存单次尝试的字节，成功落盘后再计入累计预算，避免大图半途断流重试时误报超限。
            if bytes.len().saturating_add(chunk.len()) > budget {
                *downloaded = (*downloaded).saturating_add(bytes.len()).saturating_add(chunk.len()).min(MAX_TOTAL_BYTES + 1);
                return Err(AttemptError::Fatal(limit("公共图片超过单图 32 MiB、累计 64 MiB 或资源总量 128 MiB 限制")));
            }
            memory.grow(chunk.len()).map_err(AttemptError::Fatal)?;
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Err(AttemptError::Fatal(super::error("公共图片内容为空")));
        }
        let mime = detect_image_mime(&bytes).map_err(AttemptError::Fatal)?;
        *downloaded = (*downloaded).saturating_add(bytes.len());
        return Ok(Image { bytes, mime });
    }
    Err(AttemptError::Fatal(super::error("公共图片跳转超过 3 次限制")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn test_proxy(port: u16) -> ResolvedProxy {
        ResolvedProxy {
            source: "custom".into(),
            protocol: "http".into(),
            host: "127.0.0.1".into(),
            port: Some(port),
            username: String::new(),
            password: String::new(),
            label: "test".into(),
            non_direct: false,
        }
    }

    #[test]
    fn checked_url_blocks_literal_private_and_local_hosts() {
        for bad in [
            "http://example.com/a.png",
            "https://localhost/a.png",
            "https://foo.LOCAL/a.png",
            "https://127.0.0.1/a.png",
            "https://192.168.1.10/a.png",
            "https://198.18.0.5/a.png",
            "https://[::1]/a.png",
            "https://example.com:8443/a.png",
        ] {
            let parsed = Url::parse(bad).unwrap();
            assert!(checked_url(&parsed).is_err(), "should reject {bad}");
        }
        let ok = Url::parse("https://aigc-output-image-hk-1326893053.cos.ap-hongkong.myqcloud.com/a.png?q-ak=1").unwrap();
        assert!(checked_url(&ok).is_ok());
    }

    #[test]
    fn header_and_magic_detection_accept_cos_octet_stream_and_mismatched_extension() {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
        assert!(validate_header_mime(&headers).is_ok());

        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
        assert!(validate_header_mime(&headers).is_err());

        // JPEG magic bytes even if URL ended in .png
        assert_eq!(detect_image_mime(&[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]).unwrap(), "image/jpeg");
        assert_eq!(detect_image_mime(b"\x89PNG\r\n\x1a\n\x00").unwrap(), "image/png");
        assert!(detect_image_mime(b"<html>error</html>").is_err());
    }

    #[test]
    fn egress_candidates_respect_account_override_and_fallback_order() {
        let ordinary = OrdinaryPolicy::unguarded();
        let explicit = Egress { account_proxy: Some(test_proxy(7890)), direct_override: false, system_proxy_when_unset: false };
        let list = egress_candidates(ordinary, &explicit, Some(test_proxy(7891)), Some(test_proxy(7892)));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].as_ref().unwrap().port, Some(7890));

        let direct = Egress { account_proxy: None, direct_override: true, system_proxy_when_unset: true };
        let list = egress_candidates(ordinary, &direct, Some(test_proxy(7891)), Some(test_proxy(7892)));
        assert_eq!(list.len(), 1);
        assert!(list[0].is_none());

        let unset = Egress { account_proxy: None, direct_override: false, system_proxy_when_unset: false };
        let list = egress_candidates(ordinary, &unset, Some(test_proxy(7891)), Some(test_proxy(7891)));
        assert_eq!(list.len(), 2);
        assert!(list[0].is_none());
        assert_eq!(list[1].as_ref().unwrap().port, Some(7891));
    }

    #[test]
    fn route_retry_policy_retries_single_proxy_but_keeps_direct_probe_fast() {
        let proxy = test_proxy(7890);
        // 账号专属代理或最终出口允许同出口重试，避免单次网络抖动直接丢失已扣费图片
        assert_eq!(route_attempt_limit(Some(&proxy), false), MAX_ATTEMPTS_PER_ROUTE);
        // 存在备用出口时，非最后一条代理收紧重试次数，防止吃光总超时预算
        assert_eq!(route_attempt_limit(Some(&proxy), true), 2);
        assert_eq!(route_attempt_limit(None, false), MAX_ATTEMPTS_PER_ROUTE);
        // 存在备用代理时，直连快探仍保持单次快速失败并切换代理
        assert_eq!(route_attempt_limit(None, true), 1);

        assert_eq!(retry_backoff(0), Duration::from_secs(1));
        assert_eq!(retry_backoff(1), Duration::from_secs(2));
        assert_eq!(retry_backoff(5), Duration::from_secs(2));

        assert!(is_retryable_http_status(reqwest::StatusCode::REQUEST_TIMEOUT));
        assert!(is_retryable_http_status(reqwest::StatusCode::TOO_MANY_REQUESTS));
        assert!(is_retryable_http_status(reqwest::StatusCode::BAD_GATEWAY));
        assert!(is_retryable_http_status(reqwest::StatusCode::GATEWAY_TIMEOUT));
        assert!(!is_retryable_http_status(reqwest::StatusCode::NOT_IMPLEMENTED));
        assert!(!is_retryable_http_status(reqwest::StatusCode::HTTP_VERSION_NOT_SUPPORTED));
        assert!(!is_retryable_http_status(reqwest::StatusCode::FORBIDDEN));
        assert!(!is_retryable_http_status(reqwest::StatusCode::NOT_FOUND));
    }
}
