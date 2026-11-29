//! S3 兼容存储的传输原语：PUT / GET / HEAD + AWS Signature V4 签名。
//!
//! ── 为什么手写 SigV4 ────────────────────────────────────────
//! 只有三个动作（PUT / GET / HEAD），引 `aws-sdk-s3` 会带进一整套 SDK 与它
//! 自己的运行时；而项目约定「不新增第三方依赖」（见 `server/Cargo.toml`）。
//! `hmac` / `sha2` 已在依赖里（ALTCHA 与账号加密），签名本身是 60 行纯函数。
//!
//! ── URL 风格（`url_style`：auto / virtual_host / path）──────
//!   · `virtual_host`（虚拟主机风格）：`{scheme}://{bucket}.{host}/{key}`
//!   · `path`（路径风格）：`{scheme}://{host}/{bucket}/{key}`
//!   · `auto`（默认，按端点域名自动识别）：
//!     - AWS 官方（endpoint 为空或含 `amazonaws.com`）以及强制/默认要求虚拟主机
//!       域名的主流云厂商（腾讯云 COS、阿里云 OSS、华为云 OBS、火山引擎 TOS、
//!       百度云 BOS、七牛云 Kodo、天翼云 OOS、移动云 EOS、Backblaze B2、
//!       DigitalOcean Spaces、Wasabi 等）→ 虚拟主机风格
//!     - 其余自定义端点（Cloudflare R2、MinIO、自建服务等）→ 路径风格
//!
//! ── 签名只覆盖需要的头 ──────────────────────────────────────
//! 参与签名的是 `host` / `x-amz-date` / `x-amz-content-sha256`（+ 可选的
//! `content-type`）。刻意**不**把 `content-length` 纳入：reqwest 会在最后一步
//! 补它，我们签名时拿不到最终值，纳进去必然对不上。S3 允许只签部分头，只要
//! `SignedHeaders` 与 `Authorization` 一致即可。
//!
//! ── 端点没有 scheme 时默认 https ────────────────────────────
//! 与 cc-switch 的 `split_scheme_host` 同口径：用户填 `minio.local:9000` 时按
//! https 处理，填 `http://minio.local:9000` 才走明文（本地 MinIO 常用后者）。

use std::time::Duration;

use reqwest::StatusCode;

const DEFAULT_TIMEOUT_SECS: u64 = 30;
const TRANSFER_TIMEOUT_SECS: u64 = 300;

pub(crate) const URL_STYLE_AUTO: &str = "auto";
pub(crate) const URL_STYLE_VIRTUAL_HOST: &str = "virtual_host";
pub(crate) const URL_STYLE_PATH: &str = "path";

/// 归一地址风格配置值（未识别或空串一律归为 `auto`）
pub(crate) fn normalize_url_style(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "virtual_host" | "virtual-host" | "virtualhost" | "vhost" => URL_STYLE_VIRTUAL_HOST,
        "path" | "path_style" | "path-style" => URL_STYLE_PATH,
        _ => URL_STYLE_AUTO,
    }
}

/// S3 凭据（解密后的明文）
pub(crate) struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub region: String,
    pub bucket: String,
    /// 自定义端点；空 = AWS 官方
    pub endpoint: String,
    /// 地址风格：`auto` / `virtual_host` / `path`
    pub url_style: String,
    /// 自定义 User-Agent；空 = 用 reqwest 默认。**不参与签名**，可以安全覆盖
    pub user_agent: String,
}

/// ── 为什么要能自定义 User-Agent ──────────────────────────────
/// 少数 S3 兼容服务（如中国科技云数据胶囊）把凭据绑到「应用类型」上，并在
/// 服务端按 User-Agent 校验它；UA 不含该应用名就直接 401/403。此时唯一的
/// 出路是让客户端把 UA 伪装成那个应用（如 `rclone/v1.67.0`）。UA 不在 SigV4
/// 的签名范围内（见模块头「签名只覆盖需要的头」），所以覆盖它不影响签名。
fn client(credentials: &S3Credentials) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS));
    // 只在用户填了才覆盖：空串会被当成「不发 UA」，反而不如 reqwest 的默认值
    let user_agent = credentials.user_agent.trim();
    if !user_agent.is_empty() {
        builder = builder.user_agent(user_agent.to_string());
    }
    builder
        .build()
        .map_err(|error| format!("创建 HTTP 客户端失败: {error}"))
}

fn is_aws_endpoint(endpoint: &str) -> bool {
    let trimmed = endpoint.trim();
    trimmed.is_empty() || trimmed.to_ascii_lowercase().contains("amazonaws.com")
}

/// 判断自定义端点域名是否属于要求或默认使用虚拟主机风格（`{bucket}.{host}`）的云厂商。
///
/// 例如腾讯云 COS 自 2024-01-01 起新建桶禁用 path-style（返回 403 `PathStyleDomainForbidden`），
/// 阿里云 OSS、华为云 OBS 等公有云同样要求虚拟主机风格；而 Cloudflare R2、MinIO 等使用 path-style。
fn is_virtual_host_provider(host_or_path: &str) -> bool {
    let authority = host_or_path.split('/').next().unwrap_or(host_or_path);
    let host = authority.split(':').next().unwrap_or(authority).to_ascii_lowercase();
    const VIRTUAL_HOST_SUFFIXES: &[&str] = &[
        "amazonaws.com",
        "amazonaws.com.cn",
        "myqcloud.com",
        "tencentcos.cn",
        "aliyuncs.com",
        "myhuaweicloud.com",
        "myhuaweicloud.cn",
        "volces.com",
        "ibytedtos.com",
        "bcebos.com",
        "qiniucs.com",
        "ctyunapi.cn",
        "cmecloud.cn",
        "backblazeb2.com",
        "digitaloceanspaces.com",
        "wasabisys.com",
    ];
    VIRTUAL_HOST_SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn uses_virtual_host_style(credentials: &S3Credentials) -> bool {
    match normalize_url_style(&credentials.url_style) {
        URL_STYLE_VIRTUAL_HOST => true,
        URL_STYLE_PATH => false,
        _ => {
            if is_aws_endpoint(&credentials.endpoint) {
                true
            } else {
                let (_, host) = split_scheme_host(&credentials.endpoint);
                is_virtual_host_provider(host)
            }
        }
    }
}

/// `(scheme, host[:port])`
fn split_scheme_host(endpoint: &str) -> (&str, &str) {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else {
        ("https", trimmed)
    }
}

/// 解析基准 `(scheme, host_and_optional_path)`（当 endpoint 为空时回落到 AWS 官方区域域名）
fn resolve_base_endpoint(credentials: &S3Credentials) -> (String, String) {
    if credentials.endpoint.trim().is_empty() {
        (
            "https".to_string(),
            format!("s3.{}.amazonaws.com", credentials.region),
        )
    } else {
        let (scheme, host) = split_scheme_host(&credentials.endpoint);
        (scheme.to_string(), host.to_string())
    }
}

/// 组装虚拟主机风格的 host（若用户已在 Endpoint 中带了 `{bucket}.` 前缀则自动去重）
fn build_virtual_host(bucket: &str, host: &str) -> String {
    let prefix = format!("{bucket}.");
    // 用 get 而不是直接切片：端点主机含多字节字符时，prefix.len() 可能正好落在
    // 字符中间，直接切会 panic（release 档 `panic = "abort"`）。切不到就当前缀
    // 不存在，照常拼 `{bucket}.{host}`。
    if host.len() > prefix.len()
        && host
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
    {
        host.to_string()
    } else if let Some((authority, path_rest)) = host.split_once('/') {
        format!("{bucket}.{authority}/{path_rest}")
    } else {
        format!("{bucket}.{host}")
    }
}

/// 对象 URL（见模块头两种风格）
fn object_url(credentials: &S3Credentials, key: &str) -> String {
    let key = key.trim_start_matches('/');
    let (scheme, host) = resolve_base_endpoint(credentials);
    if uses_virtual_host_style(credentials) {
        let vhost = build_virtual_host(&credentials.bucket, &host);
        format!("{scheme}://{vhost}/{key}")
    } else {
        format!("{scheme}://{host}/{}/{key}", credentials.bucket)
    }
}

/// 桶级 URL（测试连接用 HEAD bucket）
fn bucket_url(credentials: &S3Credentials) -> String {
    let (scheme, host) = resolve_base_endpoint(credentials);
    if uses_virtual_host_style(credentials) {
        let vhost = build_virtual_host(&credentials.bucket, &host);
        format!("{scheme}://{vhost}/")
    } else {
        format!("{scheme}://{host}/{}/", credentials.bucket)
    }
}

// ─── 签名 ─────────────────────────────────────────────────────

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    type HmacSha256 = Hmac<sha2::Sha256>;
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// AWS SigV4 的百分号编码（只保留 RFC 3986 unreserved）
fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b'/' if !encode_slash => out.push('/'),
            _ => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// 给一个请求签名，返回需要附上的头。
///
/// 返回值是 `(header_name, header_value)` 列表，由调用方逐个 `.header()` 加上。
/// 不直接改 `HeaderMap`：reqwest 的 builder 才是最终的权威来源，中间插一层
/// 容易漏掉 `host`（reqwest 会自己补 host，但我们签名用的就是它补的那个值）。
fn sign(
    method: &str,
    url: &url::Url,
    body_hash: &str,
    content_type: Option<&str>,
    credentials: &S3Credentials,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<(String, String)> {
    let timestamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let datestamp = now.format("%Y%m%d").to_string();

    let host = match url.port() {
        Some(port) => format!("{}:{}", url.host_str().unwrap_or_default(), port),
        None => url.host_str().unwrap_or_default().to_string(),
    };

    // 参与签名的头：按名字排序（SigV4 要求）
    let mut headers: Vec<(String, String)> = vec![
        ("host".to_string(), host),
        ("x-amz-content-sha256".to_string(), body_hash.to_string()),
        ("x-amz-date".to_string(), timestamp.clone()),
    ];
    if let Some(value) = content_type {
        headers.push(("content-type".to_string(), value.to_string()));
    }
    headers.sort_by(|a, b| a.0.cmp(&b.0));

    let canonical_headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{}\n", value.trim()))
        .collect();
    let signed_headers = headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");

    let canonical_uri = {
        let path = url.path();
        if path.is_empty() {
            "/"
        } else {
            path
        }
    };
    let mut query_pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    query_pairs.sort();
    let canonical_query = query_pairs
        .iter()
        .map(|(key, value)| format!("{}={}", uri_encode(key, true), uri_encode(value, true)))
        .collect::<Vec<_>>()
        .join("&");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{body_hash}"
    );

    let scope = format!("{datestamp}/{}/s3/aws4_request", credentials.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
        super::sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(
        format!("AWS4{}", credentials.secret_access_key).as_bytes(),
        datestamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, credentials.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hmac_sha256(&k_signing, string_to_sign.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key_id
    );

    let mut result = headers;
    result.push(("authorization".to_string(), authorization));
    result
}

/// 请求头集合（签名 + 必要的附加头）
fn signed_headers(
    method: &str,
    url: &str,
    body: &[u8],
    content_type: Option<&str>,
    credentials: &S3Credentials,
) -> Result<Vec<(String, String)>, String> {
    let parsed = url::Url::parse(url).map_err(|error| format!("S3 地址无效: {error}"))?;
    let body_hash = super::sha256_hex(body);
    Ok(sign(
        method,
        &parsed,
        &body_hash,
        content_type,
        credentials,
        chrono::Utc::now(),
    ))
}

fn redact_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(parsed) => {
            let mut out = format!("{}://", parsed.scheme());
            if let Some(host) = parsed.host_str() {
                out.push_str(host);
            }
            if let Some(port) = parsed.port() {
                out.push(':');
                out.push_str(&port.to_string());
            }
            out.push_str(parsed.path());
            out
        }
        Err(_) => raw.split('?').next().unwrap_or(raw).to_string(),
    }
}

fn transport_error(op: &str, error: &reqwest::Error) -> String {
    let reason = if error.is_timeout() {
        "请求超时"
    } else if error.is_connect() {
        "连接失败（端点 / 端口 / 证书，或需要代理）"
    } else if error.is_request() {
        "请求构造失败"
    } else {
        "网络请求失败"
    };
    format!("S3 {op}失败（{reason}）")
}

fn status_error(op: &str, status: StatusCode, url: &str) -> String {
    let safe_url = redact_url(url);
    let mut message = format!("S3 {op} 失败: {status} ({safe_url})");
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        message.push_str("。请检查 Access Key ID / Secret Access Key，以及该密钥是否有这个桶的读写权限。若确认无误仍被拒，部分服务（如中国科技云数据胶囊）会按 User-Agent 校验密钥绑定的客户端类型，可在下方填写「自定义 User-Agent」（如 rclone/v1.67.0）。");
    } else if status == StatusCode::NOT_FOUND {
        message.push_str("。请检查存储桶名称、区域（Region）与端点（Endpoint）。");
    } else if status == StatusCode::BAD_REQUEST {
        message.push_str("。请检查区域（Region）是否正确 —— 部分服务商（如 Cloudflare R2）要求填 auto。");
    }
    message
}

/// 测试连接：对桶发 HEAD。
pub(crate) async fn test_connection(credentials: &S3Credentials) -> Result<(), String> {
    let url = bucket_url(credentials);
    let headers = signed_headers("HEAD", &url, b"", None, credentials)?;
    let mut builder = client(credentials)?.head(&url).timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS));
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| transport_error("HEAD bucket", &error))?;
    if response.status().is_success() {
        return Ok(());
    }
    Err(status_error("HEAD bucket", response.status(), &url))
}

/// PUT 一个对象。
pub(crate) async fn put_object(
    credentials: &S3Credentials,
    key: &str,
    bytes: Vec<u8>,
    content_type: &str,
) -> Result<(), String> {
    let url = object_url(credentials, key);
    let headers = signed_headers("PUT", &url, &bytes, Some(content_type), credentials)?;
    let mut builder = client(credentials)?
        .put(&url)
        .body(bytes)
        .timeout(Duration::from_secs(TRANSFER_TIMEOUT_SECS));
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| transport_error("PUT", &error))?;
    if response.status().is_success() {
        return Ok(());
    }
    Err(status_error("PUT", response.status(), &url))
}

/// GET 一个对象；404 返回 `None`。
pub(crate) async fn get_object(
    credentials: &S3Credentials,
    key: &str,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, String> {
    use futures::StreamExt as _;

    let url = object_url(credentials, key);
    let headers = signed_headers("GET", &url, b"", None, credentials)?;
    let mut builder = client(credentials)?
        .get(&url)
        .timeout(Duration::from_secs(TRANSFER_TIMEOUT_SECS));
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| transport_error("GET", &error))?;

    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(status_error("GET", status, &url));
    }
    if let Some(length) = response.content_length() {
        if length > max_bytes as u64 {
            return Err(format!(
                "远端对象超过上限（{length} 字节 > {max_bytes} 字节）: {}",
                redact_url(&url)
            ));
        }
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("读取 S3 响应失败: {error}"))?;
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("远端对象超过上限（{max_bytes} 字节）"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> S3Credentials {
        S3Credentials {
            access_key_id: "AKIDEXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
            region: "us-east-1".to_string(),
            bucket: "examplebucket".to_string(),
            endpoint: String::new(),
            url_style: URL_STYLE_AUTO.to_string(),
            user_agent: String::new(),
        }
    }

    #[test]
    fn aws_url_uses_virtual_host_style() {
        assert_eq!(
            object_url(&credentials(), "a/b.json"),
            "https://examplebucket.s3.us-east-1.amazonaws.com/a/b.json"
        );
    }

    #[test]
    fn custom_endpoint_uses_path_style() {
        let mut creds = credentials();
        creds.endpoint = "http://minio.local:9000".to_string();
        assert_eq!(
            object_url(&creds, "a/b.json"),
            "http://minio.local:9000/examplebucket/a/b.json"
        );
    }

    #[test]
    fn bare_endpoint_defaults_to_https() {
        let mut creds = credentials();
        creds.endpoint = "minio.local:9000".to_string();
        assert_eq!(
            object_url(&creds, "x.json"),
            "https://minio.local:9000/examplebucket/x.json"
        );
    }

    #[test]
    fn uri_encode_follows_sigv4_rules() {
        assert_eq!(uri_encode("a b/c", false), "a%20b/c");
        assert_eq!(uri_encode("a b/c", true), "a%20b%2Fc");
        assert_eq!(uri_encode("~_-.", true), "~_-.");
    }

    #[test]
    fn sign_produces_expected_authorization_shape() {
        let url = url::Url::parse("https://examplebucket.s3.us-east-1.amazonaws.com/a.json").unwrap();
        let headers = sign(
            "PUT",
            &url,
            &super::super::sha256_hex(b"{}"),
            Some("application/json"),
            &credentials(),
            chrono::Utc::now(),
        );
        let authorization = headers
            .iter()
            .find(|(name, _)| name == "authorization")
            .map(|(_, value)| value.clone())
            .expect("authorization header");
        assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"));
        assert!(authorization.contains("/us-east-1/s3/aws4_request"));
        assert!(authorization.contains("SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date"));
    }

    /// 回归：桶名前缀的切点落在多字节字符中间时不得 panic。
    ///
    /// 旧实现判完字节长度就 `host[..prefix.len()]`：桶 `ab` 的前缀 `ab.` 是
    /// 3 字节，主机 `abé.example.com` 的第 3 字节落在 `é` 中间 → panic。端点
    /// 是云同步设置里填的，release 档 `panic = "abort"`，测试连接或上传一次
    /// 就带走整个进程。前缀对不上就照常拼 `{bucket}.{host}`。
    #[test]
    fn build_virtual_host_prefixes_multibyte_host_without_panicking() {
        assert_eq!(
            build_virtual_host("ab", "abé.example.com"),
            "ab.abé.example.com"
        );
    }

    /// 已带 `{bucket}.` 前缀的主机去重（忽略大小写），不能被上面的修复误伤。
    #[test]
    fn build_virtual_host_dedups_existing_bucket_prefix_without_panicking() {
        assert_eq!(build_virtual_host("ab", "AB.example.com"), "AB.example.com");
    }
}
