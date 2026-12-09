//! WASM 插件 HTTPS 来源白名单校验与受控单级子域匹配。
//!
//! 除精确来源（`https://host[:port]`）外，仅允许显式声明的单级子域通配来源
//! （`https://*.<registrable-domain>`），用于支持由官方主网关动态签发同域节点的平台：
//! - 仅匹配默认 443 端口的单级子域（不匹配裸域、多级子域或非标准端口）；
//! - 严格拒绝保留/内网后缀、公共二级后缀及常见多租户托管/云服务共享后缀；
//! - 纯直连访问命中的通配子域时，解析并拦截本机、私网与保留段 IP（兼容 TUN FakeIP 与受控代理）。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use agent2api_provider_protocol as proto;

use super::account_origin;

/// 允许在通配白名单中拒绝的保留/本机/内网顶级域。
const RESERVED_TLDS: &[&str] = &[
    "local",
    "localhost",
    "internal",
    "invalid",
    "test",
    "example",
    "onion",
    "corp",
    "lan",
    "arpa",
    "localdomain",
    "home",
];

/// 在 2 字母国家顶级域（ccTLD）下常见的公共二级后缀前缀，防止声明 `https://*.com.cn` 这类全网通配。
const COMMON_PUBLIC_SECOND_LEVELS: &[&str] = &[
    "ac", "ad", "biz", "co", "com", "ed", "edu", "firm", "gen", "go", "gob", "gouv", "gov",
    "gr", "id", "ind", "info", "lg", "mil", "mod", "ne", "net", "nhs", "nic", "nom", "or",
    "org", "police", "priv", "pro", "sch", "web",
];

/// 非 ccTLD 下的常见公共二级域。
const EXTRA_PUBLIC_SUFFIXES: &[&str] = &[
    "eu.org",
    "uk.com",
    "us.com",
    "de.com",
    "cn.com",
    "jpn.com",
    "gb.com",
    "br.com",
    "ru.com",
    "sa.com",
    "za.com",
    "qc.com",
    "no.com",
    "se.com",
    "hu.com",
    "uy.com",
    "ar.com",
    "kr.com",
];

/// 公共多租户托管、云服务、动态 DNS 与共享 CDN 后缀：任何人均可申请子域，
/// 不允许作为 `https://*.<domain>` 的通配基域（避免恶意插件借共享子域外泄凭据）。
const SHARED_HOSTING_SUFFIXES: &[&str] = &[
    "github.io",
    "githubusercontent.com",
    "gitlab.io",
    "bitbucket.io",
    "workers.dev",
    "pages.dev",
    "r2.dev",
    "trycloudflare.com",
    "vercel.app",
    "netlify.app",
    "herokuapp.com",
    "onrender.com",
    "fly.dev",
    "railway.app",
    "deno.dev",
    "zeabur.app",
    "koyeb.app",
    "hf.space",
    "huggingface.co",
    "glitch.me",
    "repl.co",
    "pythonanywhere.com",
    "surge.sh",
    "appspot.com",
    "web.app",
    "firebaseapp.com",
    "googleapis.com",
    "run.app",
    "cloudfunctions.net",
    "amazonaws.com",
    "cloudfront.net",
    "azurewebsites.net",
    "azureedge.net",
    "windows.net",
    "cloudapp.net",
    "aliyuncs.com",
    "myhuaweicloud.com",
    "huaweicloud-agentarts.com",
    "myqcloud.com",
    "tencentcloudapi.com",
    "ngrok.io",
    "ngrok-free.app",
    "localtunnel.me",
    "nip.io",
    "sslip.io",
    "xip.io",
    "b-cdn.net",
    "fastly.net",
    "akamaized.net",
    "edgekey.net",
    "cloudflare.net",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginMatch {
    Exact,
    WildcardSubdomain,
}

fn valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// 若 `entry` 是合法的受控单级子域通配声明（`https://*.<base>`），返回规范化后的 `<base>`。
pub fn parse_wildcard_base(entry: &str) -> Result<Option<&str>, String> {
    let Some(base) = entry.strip_prefix("https://*.") else {
        return Ok(None);
    };
    if base.is_empty()
        || base.len() > 251
        || base.starts_with('.')
        || base.ends_with('.')
        || base.contains('*')
        || base.parse::<IpAddr>().is_ok()
    {
        return Err("Wasm 单级子域网络权限格式无效，仅允许 https://*.<注册域名>".into());
    }
    let labels: Vec<&str> = base.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| !valid_dns_label(label)) {
        return Err("Wasm 单级子域网络权限必须指向合法的注册域名，不允许端口、路径或多重通配符".into());
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return Err("Wasm 单级子域网络权限的顶级域无效".into());
    }
    if RESERVED_TLDS.contains(&tld) || base.ends_with(".home.arpa") {
        return Err("Wasm 单级子域网络权限不允许指向本机、内网或保留域名".into());
    }
    if labels.len() == 2 {
        let second = labels[0];
        if (tld.len() == 2 && COMMON_PUBLIC_SECOND_LEVELS.contains(&second))
            || EXTRA_PUBLIC_SUFFIXES.contains(&base)
        {
            return Err("Wasm 单级子域网络权限不能使用过于宽泛的公共后缀".into());
        }
    }
    if is_shared_hosting_base(base, &labels) {
        return Err("Wasm 单级子域网络权限不允许覆盖公共多租户托管或云服务共享域名".into());
    }
    Ok(Some(base))
}

fn is_shared_hosting_base(base: &str, labels: &[&str]) -> bool {
    for suffix in SHARED_HOSTING_SUFFIXES {
        if base == *suffix {
            return true;
        }
        // 大型云厂商的区域/服务级子域（如 s3.amazonaws.com / oss-cn-hangzhou.aliyuncs.com /
        // storage.googleapis.com / blob.core.windows.net）同样属于多租户共享命名空间。
        if matches!(
            *suffix,
            "amazonaws.com"
                | "googleapis.com"
                | "windows.net"
                | "aliyuncs.com"
                | "myhuaweicloud.com"
                | "myqcloud.com"
        ) && labels.len() <= 4
            && base.ends_with(&format!(".{suffix}"))
        {
            return true;
        }
    }
    false
}

/// 校验 `wasm.json` 中单条 `origins` 条目（支持精确 HTTPS 来源与受控单级子域通配来源）。
pub fn validate_origin_entry(origin: &str) -> Result<(), String> {
    if parse_wildcard_base(origin)?.is_some() {
        return Ok(());
    }
    if origin.contains('*') {
        return Err("Wasm 网络权限仅支持精确 HTTPS 来源或单级子域通配（https://*.<域名>）".into());
    }
    let url = url::Url::parse(origin).map_err(|_| "Wasm 网络地址格式无效")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || url.origin().ascii_serialization() != *origin
    {
        return Err("Wasm 网络权限必须是明确的 HTTPS 来源（或受控单级子域 https://*.<域名>），不允许路径或宽泛通配符".into());
    }
    Ok(())
}

/// 供第三方目录归一化使用：校验来源是否为合法公网 HTTPS 来源或受控单级子域来源。
pub fn is_valid_public_origin_entry(origin: &str) -> bool {
    if let Ok(Some(_)) = parse_wildcard_base(origin) {
        return true;
    }
    if validate_origin_entry(origin).is_err() {
        return false;
    }
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
    {
        return false;
    }
    if let Ok(ip) = lower.trim_matches(['[', ']']).parse::<IpAddr>() {
        if is_forbidden_direct_ip(ip) || is_fake_ip(ip) {
            return false;
        }
    }
    true
}

/// 检查 `origins` 条目是否与 `account_origin` 的委托域名范围重叠。
pub fn overlaps_account_origin(origin: &str, declaration: &account_origin::Declaration) -> bool {
    if let Ok(Some(base)) = parse_wildcard_base(origin) {
        let dotted = format!(".{base}");
        return declaration.host_suffix == dotted
            || declaration.contains_host(base)
            || declaration.host_suffix.ends_with(&dotted);
    }
    url::Url::parse(origin)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .is_some_and(|host| declaration.contains_host(&host))
}

/// 核对请求目标是否命中已声明的精确来源或单级子域通配来源。
pub fn check_url(
    origins: &[String],
    value: &str,
    websocket: bool,
) -> Result<OriginMatch, proto::WireError> {
    let mut url = url::Url::parse(value).map_err(|_| super::error("插件请求地址无效"))?;
    if websocket && url.scheme() == "wss" {
        url.set_scheme("https")
            .map_err(|_| super::error("插件长连接地址无效"))?;
    }
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(proto::WireError::with_code(
            "插件请求地址未获网络授权",
            "forbidden",
        ));
    }
    let serialized = url.origin().ascii_serialization();
    if origins.iter().any(|origin| origin == &serialized) {
        return Ok(OriginMatch::Exact);
    }
    if url.port().is_none() {
        if let Some(host) = url.host_str() {
            let lower = host.to_ascii_lowercase();
            if lower.parse::<IpAddr>().is_err() {
                for origin in origins {
                    if let Ok(Some(base)) = parse_wildcard_base(origin) {
                        if matches_single_label_subdomain(&lower, base) {
                            return Ok(OriginMatch::WildcardSubdomain);
                        }
                    }
                }
            }
        }
    }
    Err(proto::WireError::with_code(
        "插件请求地址未获网络授权",
        "forbidden",
    ))
}

fn matches_single_label_subdomain(host: &str, base: &str) -> bool {
    let Some(prefix) = host.strip_suffix(base) else {
        return false;
    };
    let Some(label) = prefix.strip_suffix('.') else {
        return false;
    };
    !label.contains('.') && valid_dns_label(label)
}

pub fn is_fake_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            a == 198 && matches!(b, 18 | 19)
        }
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .is_some_and(|v4| is_fake_ip(IpAddr::V4(v4))),
    }
}

/// 纯直连出口禁止访问的本机、私网、链路本地与保留地址（不含 TUN 常用 FakeIP `198.18.0.0/15`）。
pub fn is_forbidden_direct_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => is_forbidden_direct_v4(ip),
        IpAddr::V6(ip) => is_forbidden_direct_v6(ip),
    }
}

fn is_forbidden_direct_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || a == 0
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
}

fn is_forbidden_direct_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_forbidden_direct_v4(mapped);
    }
    let parts = ip.segments();
    !(parts[0] & 0xe000 == 0x2000
        && parts[0] != 0x2002
        && !(parts[0] == 0x2001 && (parts[1] < 0x0200 || parts[1] == 0x0db8))
        && parts[0] != 0x3ffe
        && !(parts[0] == 0x3fff && parts[1] & 0xf000 == 0))
}

pub enum DirectResolution {
    /// 已校验为纯公网 IP，可直接固定解析结果防止 DNS Rebinding。
    PinnedPublic {
        host: String,
        addresses: Vec<SocketAddr>,
    },
    /// 检测到 TUN FakeIP（如 Clash / sing-box 虚拟网卡），放行交给常规出口连接，不固定虚假 IP。
    TunFakeIp,
}

/// 纯直连访问单级子域通配目标前的 DNS 纵深校验：阻断指向本机或内网的解析结果。
pub(super) async fn resolve_direct_wildcard(
    raw_url: &str,
) -> Result<DirectResolution, proto::WireError> {
    let url = url::Url::parse(raw_url).map_err(|_| super::error("插件请求地址无效"))?;
    let host = url
        .host_str()
        .ok_or_else(|| proto::WireError::with_code("插件请求缺少目标域名", "forbidden"))?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let resolved = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    .map_err(|_| proto::WireError::with_code("插件目标域名解析超时", "timeout"))?
    .map_err(|_| super::error("插件目标域名解析失败"))?;
    let mut addresses: Vec<SocketAddr> = resolved.collect();
    if addresses.is_empty() {
        return Err(super::error("插件目标域名解析结果为空"));
    }
    if addresses
        .iter()
        .any(|addr| is_forbidden_direct_ip(addr.ip()))
    {
        return Err(proto::WireError::with_code(
            "插件通配域名解析到本机、私网或保留地址，已停止连接",
            "forbidden",
        ));
    }
    if addresses.iter().any(|addr| is_fake_ip(addr.ip())) {
        return Ok(DirectResolution::TunFakeIp);
    }
    addresses.sort_unstable();
    addresses.dedup();
    if addresses.len() > 64 {
        return Err(proto::WireError::with_code(
            "插件目标域名返回地址过多",
            "forbidden",
        ));
    }
    Ok(DirectResolution::PinnedPublic { host, addresses })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_exact_and_single_label_wildcard_origins() {
        assert!(validate_origin_entry("https://gateway.qwenwork.ai").is_ok());
        assert!(validate_origin_entry("https://*.qwenwork.ai").is_ok());
        assert!(validate_origin_entry("https://*.qwenwork.cn").is_ok());
        assert!(validate_origin_entry("https://*.service.example-corp.co.uk").is_ok());

        // 拒绝宽泛后缀、公共托管、非法格式、端口、路径、多重通配
        for bad in [
            "http://*.qwenwork.ai",
            "https://*.ai",
            "https://*.com.cn",
            "https://*.co.uk",
            "https://*.org.cn",
            "https://*.co.jp",
            "https://*.eu.org",
            "https://*.localhost",
            "https://*.local",
            "https://*.internal",
            "https://*.home.arpa",
            "https://*.github.io",
            "https://*.workers.dev",
            "https://*.pages.dev",
            "https://*.vercel.app",
            "https://*.amazonaws.com",
            "https://*.s3.amazonaws.com",
            "https://*.aliyuncs.com",
            "https://*.myhuaweicloud.com",
            "https://*.qwenwork.ai:8443",
            "https://*.qwenwork.ai/",
            "https://*.qwenwork.ai/v1",
            "https://*.*.qwenwork.ai",
            "https://api*.qwenwork.ai",
            "https://*.127.0.0.1",
            "https://*.QwenWork.ai",
        ] {
            assert!(
                validate_origin_entry(bad).is_err(),
                "expected invalid wildcard origin to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn matches_single_label_subdomains_only() {
        let origins = vec![
            "https://gateway.qwenwork.ai".to_string(),
            "https://*.qwenwork.ai".to_string(),
        ];

        assert_eq!(
            check_url(&origins, "https://gateway.qwenwork.ai/api/desktop-sessions", false).unwrap(),
            OriginMatch::Exact
        );
        assert_eq!(
            check_url(&origins, "https://api1.qwenwork.ai/v1/chat/completions", false).unwrap(),
            OriginMatch::WildcardSubdomain
        );
        assert_eq!(
            check_url(&origins, "https://api2-us.qwenwork.ai/v1/messages", false).unwrap(),
            OriginMatch::WildcardSubdomain
        );
        assert_eq!(
            check_url(&origins, "wss://ws1.qwenwork.ai/stream", true).unwrap(),
            OriginMatch::WildcardSubdomain
        );

        // 不匹配裸域、多级子域、非默认端口、不同后缀、HTTP
        for blocked in [
            "https://qwenwork.ai/v1/chat/completions",
            "https://a.b.qwenwork.ai/v1/chat/completions",
            "https://api1.qwenwork.ai:8443/v1/chat/completions",
            "https://evil-qwenwork.ai/v1/chat/completions",
            "https://api1.qwenwork.ai.evil.com/v1/chat/completions",
            "http://api1.qwenwork.ai/v1/chat/completions",
            "https://user:pass@api1.qwenwork.ai/v1/chat/completions",
            "https://api1.qwenwork.ai/v1/chat/completions#frag",
        ] {
            assert!(
                check_url(&origins, blocked, false).is_err(),
                "expected URL to be rejected: {blocked}"
            );
        }
    }
}
