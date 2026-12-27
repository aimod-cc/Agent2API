//! 可信反向代理 CIDR 白名单与客户端真实 IP 解析。
//!
//! ── 默认安全边界 ─────────────────────────────────────────────
//! 未配置 `AGENT2API_TRUSTED_PROXIES`（或解析结果为空）时，绝不信任任何
//! `X-Forwarded-For` / `X-Real-IP` 请求头，一律返回直连对端地址（`ConnectInfo`）。
//!
//! ── 多跳代理链的解析口径 ────────────────────────────────────
//! 仅当直连对端命中白名单时，按 RFC 语义沿 `X-Forwarded-For` **从右向左**剥离可信
//! 代理跳，返回首个不在白名单中的合法 IP；若整条链都在白名单内，返回最左侧那个
//! 可信地址（空头或首跳即非法时回落直连对端地址）。
//! 若从右向左遇到无法解析为 IP 的条目，立即停止继续向左剥离，防止攻击者利用
//! 畸形占位符绕过代理层注入更左侧的伪造 IP。
//! 不单独读取 `X-Real-IP`：单值头在多层代理场景下易被覆盖或留存旧值，且与
//! `X-Forwarded-For` 并用时口径容易分叉。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::OnceLock;

use axum::http::HeaderMap;

use crate::server::logging;

pub const ENV_TRUSTED_PROXIES: &str = "AGENT2API_TRUSTED_PROXIES";

/// 将 IPv4-mapped IPv6（如 `::ffff:127.0.0.1`）归一为标准 IPv4，其余原样保留。
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cidr {
    V4 { network: u32, mask: u32 },
    V6 { network: u128, mask: u128 },
}

impl Cidr {
    pub(crate) fn v4(addr: Ipv4Addr, prefix: u8) -> Option<Self> {
        if prefix > 32 {
            return None;
        }
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix)
        };
        Some(Self::V4 {
            network: u32::from(addr) & mask,
            mask,
        })
    }

    pub(crate) fn v6(addr: Ipv6Addr, prefix: u8) -> Option<Self> {
        if prefix > 128 {
            return None;
        }
        if let Some(v4) = addr.to_ipv4_mapped() {
            if prefix >= 96 {
                return Self::v4(v4, prefix - 96);
            }
        }
        let mask = if prefix == 0 {
            0
        } else {
            u128::MAX << (128 - prefix)
        };
        Some(Self::V6 {
            network: u128::from(addr) & mask,
            mask,
        })
    }

    pub(crate) fn parse(token: &str) -> Option<Self> {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }
        if let Some((ip_part, prefix_part)) = token.split_once('/') {
            let prefix_str = prefix_part.trim();
            if prefix_str.is_empty() || !prefix_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let prefix: u8 = prefix_str.parse().ok()?;
            let ip: IpAddr = ip_part.trim().parse().ok()?;
            return match ip {
                IpAddr::V4(v4) => Self::v4(v4, prefix),
                IpAddr::V6(v6) => Self::v6(v6, prefix),
            };
        }
        let ip: IpAddr = token.parse().ok()?;
        match normalize_ip(ip) {
            IpAddr::V4(v4) => Self::v4(v4, 32),
            IpAddr::V6(v6) => Self::v6(v6, 128),
        }
    }

    pub(crate) fn contains(self, ip: IpAddr) -> bool {
        match (self, normalize_ip(ip)) {
            (Self::V4 { network, mask }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == network,
            (Self::V6 { network, mask }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == network,
            _ => false,
        }
    }
}

/// 已解析的可信反向代理 CIDR 集合。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    cidrs: Vec<Cidr>,
}

impl TrustedProxies {
    /// 解析逗号 / 分号 / 空白分隔的 IP 或 CIDR 列表；返回合法集合与无效条目清单。
    pub fn parse(raw: &str) -> (Self, Vec<String>) {
        let mut cidrs = Vec::new();
        let mut invalid = Vec::new();
        for token in raw.split(|ch: char| ch == ',' || ch == ';' || ch.is_whitespace()) {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            match Cidr::parse(trimmed) {
                Some(cidr) => cidrs.push(cidr),
                None => invalid.push(trimmed.to_string()),
            }
        }
        (Self { cidrs }, invalid)
    }

    pub fn is_empty(&self) -> bool {
        self.cidrs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cidrs.len()
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        self.cidrs.iter().any(|cidr| cidr.contains(ip))
    }
}

static TRUSTED_PROXIES: OnceLock<TrustedProxies> = OnceLock::new();

/// 从环境变量读取并缓存可信反向代理配置（进程内只初始化一次）。
pub fn current() -> &'static TrustedProxies {
    TRUSTED_PROXIES.get_or_init(|| {
        let raw = std::env::var(ENV_TRUSTED_PROXIES).unwrap_or_default();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return TrustedProxies::default();
        }
        let (parsed, invalid) = TrustedProxies::parse(trimmed);
        for item in &invalid {
            logging::log(
                "[HTTP]",
                &format!("⚠️  {ENV_TRUSTED_PROXIES} 包含无效 IP/CIDR，已忽略: {item}"),
            );
        }
        if !parsed.is_empty() {
            logging::log(
                "[HTTP]",
                &format!(
                    "已启用可信反代白名单（{} 条规则）：直连来源命中时将沿 X-Forwarded-For 解析客户端 IP",
                    parsed.len()
                ),
            );
        }
        parsed
    })
}

/// 从进程配置的可信反向代理规则解析真实客户端 IP（未配置或来源不可信时返回直连对端 IP）。
pub fn resolve_client_ip(peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    resolve_client_ip_with(peer, headers, current())
}

/// 判断直连对端是否命中进程配置的可信反向代理白名单。
pub fn is_trusted_peer(peer: SocketAddr) -> bool {
    is_trusted_peer_with(peer, current())
}

/// 判断直连对端是否命中给定可信反向代理白名单。
pub fn is_trusted_peer_with(peer: SocketAddr, trusted: &TrustedProxies) -> bool {
    !trusted.is_empty() && trusted.contains(normalize_ip(peer.ip()))
}

/// 按进程配置的可信反向代理规则与原生 TLS 标记解析请求协议（`http` / `https`）。
///
/// - 原生 TLS 连接（`native_tls == true`）恒返回 `"https"`；
/// - 否则仅当直连对端命中 `trusted_proxies` 时采信 `X-Forwarded-Proto` 首段；
/// - 其他情况一律返回 `"http"`，忽略不可信来源伪造的转发头。
pub fn resolve_request_scheme(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    native_tls: bool,
) -> &'static str {
    resolve_request_scheme_with(peer, headers, native_tls, current())
}

/// 按给定白名单与原生 TLS 标记解析请求协议（纯函数，便于单测）。
pub fn resolve_request_scheme_with(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    native_tls: bool,
    trusted: &TrustedProxies,
) -> &'static str {
    if native_tls {
        return "https";
    }
    if peer.is_some_and(|addr| is_trusted_peer_with(addr, trusted)) {
        let forwarded_https = headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"));
        if forwarded_https {
            return "https";
        }
    }
    "http"
}

fn is_valid_forwarded_host(candidate: &str) -> bool {
    if candidate.is_empty()
        || candidate
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '/' | '@'))
    {
        return false;
    }
    candidate.parse::<axum::http::uri::Authority>().is_ok()
}

/// 按进程配置的可信反向代理规则解析请求 Host。
///
/// 仅当 `allow_forwarded_host && peer 命中 trusted_proxies` 时优先采信合法的
/// `X-Forwarded-Host` 首段；否则原样保留 `Host` 头（严守 #1125 不拼接内部端口），
/// 缺失时回落 `127.0.0.1:{fallback_port}`。
pub fn resolve_request_host(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    fallback_port: u16,
    allow_forwarded_host: bool,
) -> String {
    resolve_request_host_with(peer, headers, fallback_port, allow_forwarded_host, current())
}

/// 按给定白名单解析请求 Host（纯函数，便于单测）。
pub fn resolve_request_host_with(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    fallback_port: u16,
    allow_forwarded_host: bool,
    trusted: &TrustedProxies,
) -> String {
    if allow_forwarded_host && peer.is_some_and(|addr| is_trusted_peer_with(addr, trusted)) {
        if let Some(forwarded) = headers
            .get("x-forwarded-host")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .map(str::trim)
            .filter(|candidate| is_valid_forwarded_host(candidate))
        {
            return forwarded.to_string();
        }
    }
    headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("127.0.0.1:{fallback_port}"))
}

/// 从请求扩展中提取直连对端地址（缺失时返回 `None`，兼容无 `ConnectInfo` 的单元测试）。
pub fn peer_from_extensions(extensions: &axum::http::Extensions) -> Option<SocketAddr> {
    extensions
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
}

/// 判断请求是否经由进程原生 TLS 监听进入。
pub fn native_tls_from_extensions(extensions: &axum::http::Extensions) -> bool {
    extensions
        .get::<crate::server::tls::NativeTlsConnection>()
        .is_some()
}

/// 按给定白名单解析真实客户端 IP（纯函数，便于单元测试覆盖所有代理链形态）。
pub fn resolve_client_ip_with(
    peer: SocketAddr,
    headers: &HeaderMap,
    trusted: &TrustedProxies,
) -> IpAddr {
    let peer_ip = normalize_ip(peer.ip());
    if trusted.is_empty() || !trusted.contains(peer_ip) {
        return peer_ip;
    }
    extract_from_xff(headers, trusted).unwrap_or(peer_ip)
}

fn extract_from_xff(headers: &HeaderMap, trusted: &TrustedProxies) -> Option<IpAddr> {
    let mut last_trusted: Option<IpAddr> = None;
    for value in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(raw) = value.to_str() else {
            return last_trusted;
        };
        for part in raw.rsplit(',') {
            let Some(ip) = parse_forwarded_ip(part) else {
                return last_trusted;
            };
            if !trusted.contains(ip) {
                return Some(ip);
            }
            last_trusted = Some(ip);
        }
    }
    last_trusted
}

fn parse_forwarded_ip(raw: &str) -> Option<IpAddr> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(normalize_ip(ip));
    }
    if let Ok(addr) = text.parse::<SocketAddr>() {
        return Some(normalize_ip(addr.ip()));
    }
    if let Some(inner) = text.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if let Ok(ip) = inner.parse::<IpAddr>() {
            return Some(normalize_ip(ip));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderName, HeaderValue};

    fn headers_with(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        headers
    }

    fn peer(text: &str) -> SocketAddr {
        SocketAddr::new(text.parse::<IpAddr>().unwrap(), 54321)
    }

    fn ip(text: &str) -> IpAddr {
        text.parse::<IpAddr>().unwrap()
    }

    #[test]
    fn empty_whitelist_never_trusts_forwarded_headers() {
        let (trusted, invalid) = TrustedProxies::parse("");
        assert!(trusted.is_empty());
        assert!(invalid.is_empty());

        let headers = headers_with(&[
            ("x-forwarded-for", "203.0.113.5"),
            ("x-real-ip", "203.0.113.6"),
        ]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &headers, &trusted),
            ip("127.0.0.1")
        );
        assert_eq!(
            resolve_client_ip_with(peer("::ffff:127.0.0.1"), &headers, &trusted),
            ip("127.0.0.1")
        );
    }

    #[test]
    fn untrusted_peer_ignores_forwarded_headers() {
        let (trusted, invalid) = TrustedProxies::parse("127.0.0.1/32,10.0.0.0/8");
        assert!(invalid.is_empty());

        let headers = headers_with(&[("x-forwarded-for", "8.8.8.8")]);
        assert_eq!(
            resolve_client_ip_with(peer("203.0.113.99"), &headers, &trusted),
            ip("203.0.113.99")
        );
    }

    #[test]
    fn trusted_single_hop_takes_rightmost_and_ignores_spoofed_left_and_x_real_ip() {
        let (trusted, _) = TrustedProxies::parse("127.0.0.1/32");

        let spoofed = headers_with(&[("x-forwarded-for", "1.2.3.4, 203.0.113.5")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &spoofed, &trusted),
            ip("203.0.113.5")
        );

        let mapped_peer = peer("::ffff:127.0.0.1");
        assert_eq!(
            resolve_client_ip_with(mapped_peer, &spoofed, &trusted),
            ip("203.0.113.5")
        );

        let only_real_ip = headers_with(&[("x-real-ip", "203.0.113.7")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &only_real_ip, &trusted),
            ip("127.0.0.1"),
            "未带 X-Forwarded-For 时不单独读取 X-Real-IP"
        );
    }

    #[test]
    fn trusted_multi_hop_peels_right_to_left_and_stops_at_untrusted_hop() {
        let (trusted, _) = TrustedProxies::parse("127.0.0.1/32, 198.51.100.0/24; 10.0.0.0/8");

        // 客户端伪造 1.2.3.4 -> CDN(198.51.100.2) -> Nginx(127.0.0.1)
        let multi = headers_with(&[("x-forwarded-for", "1.2.3.4, 203.0.113.5, 198.51.100.2")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &multi, &trusted),
            ip("203.0.113.5")
        );

        // 多个同名头按从右向左顺序剥离
        let split_headers = headers_with(&[
            ("x-forwarded-for", "1.2.3.4, 203.0.113.5"),
            ("x-forwarded-for", "198.51.100.2"),
        ]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &split_headers, &trusted),
            ip("203.0.113.5")
        );

        // 经过未列入白名单的中间代理 172.16.0.9：必须停在它这里，不能继续采信其左侧
        let untrusted_mid =
            headers_with(&[("x-forwarded-for", "203.0.113.5, 172.16.0.9, 198.51.100.2")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &untrusted_mid, &trusted),
            ip("172.16.0.9")
        );

        // 整条链都在白名单内（如内网客户端 10.0.0.5 经 Nginx）：返回最左侧可信 IP
        let all_trusted = headers_with(&[("x-forwarded-for", "10.0.0.5, 198.51.100.2")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &all_trusted, &trusted),
            ip("10.0.0.5")
        );
    }

    #[test]
    fn malformed_xff_tokens_stop_walking_safely() {
        let (trusted, _) = TrustedProxies::parse("127.0.0.1,198.51.100.0/24");

        // 畸形左值、合法右值：最右一跳仍然可取
        let left_junk = headers_with(&[("x-forwarded-for", "unknown, 203.0.113.5")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &left_junk, &trusted),
            ip("203.0.113.5")
        );

        // 可信代理之后遇到非法占位符：立即停止，回落到已剥离出的上一跳可信代理而非更左侧伪造值
        let mid_junk = headers_with(&[("x-forwarded-for", "1.2.3.4, unknown, 198.51.100.2")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &mid_junk, &trusted),
            ip("198.51.100.2")
        );

        // 最右即非法或空白：回落直连对端地址
        let right_junk = headers_with(&[("x-forwarded-for", "203.0.113.5, bad-ip")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &right_junk, &trusted),
            ip("127.0.0.1")
        );
        let empty = headers_with(&[("x-forwarded-for", "   ")]);
        assert_eq!(
            resolve_client_ip_with(peer("127.0.0.1"), &empty, &trusted),
            ip("127.0.0.1")
        );
    }

    #[test]
    fn supports_bare_ip_ipv6_cidr_host_bits_ports_and_invalid_entries() {
        let (trusted, invalid) = TrustedProxies::parse(
            "127.0.0.1, ::1, 192.168.1.99/24, 2001:db8::/32, bad-cidr, 10.0.0.1/33, ::1/129, 10.0.0.1/+8",
        );
        assert_eq!(trusted.len(), 4);
        assert_eq!(invalid, vec!["bad-cidr", "10.0.0.1/33", "::1/129", "10.0.0.1/+8"]);

        let v4_port = headers_with(&[("x-forwarded-for", "203.0.113.5:51234")]);
        assert_eq!(
            resolve_client_ip_with(peer("192.168.1.10"), &v4_port, &trusted),
            ip("203.0.113.5")
        );

        let v6_bracket_port = headers_with(&[("x-forwarded-for", "[2001:db8:abcd::9]:443, ::1")]);
        // 2001:db8:abcd::9 也命中 2001:db8::/32，测试全可信链与 IPv6 端口/方括号剥离
        assert_eq!(
            resolve_client_ip_with(peer("::1"), &v6_bracket_port, &trusted),
            ip("2001:db8:abcd::9")
        );

        let v6_client = headers_with(&[("x-forwarded-for", "[2606:4700::1], 2001:db8::5")]);
        assert_eq!(
            resolve_client_ip_with(peer("2001:db8::1"), &v6_client, &trusted),
            ip("2606:4700::1")
        );

        // /0 前缀不发生位移溢出
        let (zero_prefix, zero_invalid) = TrustedProxies::parse("0.0.0.0/0,::/0");
        assert!(zero_invalid.is_empty());
        assert!(zero_prefix.contains(ip("203.0.113.5")));
        assert!(zero_prefix.contains(ip("2606:4700::1")));
    }

    #[test]
    fn resolve_request_scheme_respects_native_tls_and_trusted_proxies() {
        let (trusted, _) = TrustedProxies::parse("127.0.0.1/32,10.0.0.0/8");
        let spoofed = headers_with(&[("x-forwarded-proto", "https")]);

        // 原生 TLS 恒为 https，即使没有 peer 或来源不在白名单
        assert_eq!(resolve_request_scheme_with(None, &HeaderMap::new(), true, &trusted), "https");
        assert_eq!(
            resolve_request_scheme_with(Some(peer("203.0.113.9")), &HeaderMap::new(), true, &trusted),
            "https"
        );

        // 非原生 TLS：仅可信代理才采信 x-forwarded-proto 首段
        assert_eq!(
            resolve_request_scheme_with(Some(peer("127.0.0.1")), &spoofed, false, &trusted),
            "https"
        );
        let chain = headers_with(&[("x-forwarded-proto", "HTTPS, http")]);
        assert_eq!(
            resolve_request_scheme_with(Some(peer("10.1.2.3")), &chain, false, &trusted),
            "https"
        );
        let http_first = headers_with(&[("x-forwarded-proto", "http, https")]);
        assert_eq!(
            resolve_request_scheme_with(Some(peer("127.0.0.1")), &http_first, false, &trusted),
            "http"
        );

        // 不可信来源或无 peer 时忽略伪造头
        assert_eq!(
            resolve_request_scheme_with(Some(peer("203.0.113.9")), &spoofed, false, &trusted),
            "http"
        );
        assert_eq!(resolve_request_scheme_with(None, &spoofed, false, &trusted), "http");
        assert!(!is_trusted_peer_with(peer("203.0.113.9"), &trusted));
        assert!(is_trusted_peer_with(peer("127.0.0.1"), &trusted));
    }

    #[test]
    fn resolve_request_host_guards_forwarded_host_and_preserves_host() {
        let (trusted, _) = TrustedProxies::parse("127.0.0.1/32");
        let headers = headers_with(&[
            ("host", "internal.local:3065"),
            ("x-forwarded-host", "panel.example.com:8443, proxy.local"),
        ]);

        // 允许且可信：采信首段
        assert_eq!(
            resolve_request_host_with(Some(peer("127.0.0.1")), &headers, 3065, true, &trusted),
            "panel.example.com:8443"
        );
        // 不允许 forwarded host：原样保留 Host
        assert_eq!(
            resolve_request_host_with(Some(peer("127.0.0.1")), &headers, 3065, false, &trusted),
            "internal.local:3065"
        );
        // 不可信来源或无 peer：忽略 x-forwarded-host
        assert_eq!(
            resolve_request_host_with(Some(peer("198.51.100.5")), &headers, 3065, true, &trusted),
            "internal.local:3065"
        );
        assert_eq!(
            resolve_request_host_with(None, &headers, 3065, true, &trusted),
            "internal.local:3065"
        );

        // 畸形 x-forwarded-host 必须被拒绝并回落 Host
        for bad in [
            "evil.com/path",
            "user@evil.com",
            "evil.com bad",
            "evil.com\r\nX-Injected: 1",
        ] {
            let mut h = HeaderMap::new();
            h.insert("host", HeaderValue::from_static("safe.local:8080"));
            if let Ok(v) = HeaderValue::from_str(bad) {
                h.insert("x-forwarded-host", v);
            }
            assert_eq!(
                resolve_request_host_with(Some(peer("127.0.0.1")), &h, 3065, true, &trusted),
                "safe.local:8080",
                "应拒绝非法 x-forwarded-host: {bad:?}"
            );
        }

        // 缺失 Host 时回落 127.0.0.1:{fallback_port}
        assert_eq!(
            resolve_request_host_with(None, &HeaderMap::new(), 4099, true, &trusted),
            "127.0.0.1:4099"
        );
    }
}
