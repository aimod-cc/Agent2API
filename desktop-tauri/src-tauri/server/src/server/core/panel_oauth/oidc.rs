//! OIDC（OpenID Connect）发现文档、JWKS 公钥缓存、多算法 ID Token 验签与令牌交换。

use std::collections::HashMap;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use ring::signature::{
    self, RsaPublicKeyComponents, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED,
    ECDSA_P384_SHA384_FIXED, ED25519, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_2048_8192_SHA384,
    RSA_PKCS1_2048_8192_SHA512, RSA_PSS_2048_8192_SHA256, RSA_PSS_2048_8192_SHA384,
    RSA_PSS_2048_8192_SHA512,
};
use serde_json::Value;
use sha2::Sha256;

use crate::server::core::egress;
use crate::server::logging;

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const CACHE_TTL: Duration = Duration::from_secs(3600);
const JWKS_REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_JWT_BYTES: usize = 128 * 1024;
const CLOCK_SKEW_SECS: i64 = 60;

#[derive(Clone, Debug)]
pub struct OidcDiscovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    pub userinfo_endpoint: Option<String>,
    pub token_endpoint_auth_methods_supported: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct OidcProfile {
    pub sub: String,
    pub preferred_username: String,
    pub email: String,
    pub email_verified: bool,
    pub name: String,
}

#[derive(Clone, Debug)]
struct CachedOidcEntry {
    discovery: OidcDiscovery,
    discovery_at: Instant,
    keys: Vec<Value>,
    keys_at: Option<Instant>,
}

static OIDC_CACHE: OnceLock<StdMutex<HashMap<String, CachedOidcEntry>>> = OnceLock::new();
static MOCK_LOOPBACK_BYPASS: OnceLock<StdMutex<bool>> = OnceLock::new();

fn oidc_cache() -> &'static StdMutex<HashMap<String, CachedOidcEntry>> {
    OIDC_CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

pub fn invalidate_cache(issuer_url: &str) {
    let key = normalize_issuer_url(issuer_url).unwrap_or_else(|_| issuer_url.trim().to_string());
    let mut cache = oidc_cache().lock().unwrap_or_else(|p| p.into_inner());
    cache.remove(&key);
}

#[cfg(test)]
pub(crate) fn set_test_direct_http(_enable: bool) {
    let lock = MOCK_LOOPBACK_BYPASS.get_or_init(|| StdMutex::new(false));
    if let Ok(mut guard) = lock.lock() {
        *guard = _enable;
    }
}

fn oidc_http_client() -> reqwest::Client {
    let bypass = MOCK_LOOPBACK_BYPASS
        .get()
        .and_then(|m| m.lock().ok().map(|g| *g))
        .unwrap_or(false);
    if bypass {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|_| egress::client_for_system_proxy().as_ref().clone())
    } else {
        egress::client_for_system_proxy().as_ref().clone()
    }
}

pub fn normalize_issuer_url(raw: &str) -> Result<String, String> {
    let mut trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Some(stripped) = trimmed.strip_suffix("/.well-known/openid-configuration") {
        trimmed = stripped.trim_end_matches('/');
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| "OIDC Issuer 地址格式无效，需包含 http:// 或 https://".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("OIDC Issuer 地址必须以 http:// 或 https:// 开头".to_string());
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("OIDC Issuer 地址不能包含账号密码、查询参数或锚点".to_string());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn validate_endpoint_url(raw: &str, label: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw.trim())
        .map_err(|_| format!("OIDC 发现文档中的 {label} 地址无效"))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err(format!("OIDC 发现文档中的 {label} 地址不受支持"));
    }
    Ok(parsed.to_string())
}

fn issuer_matches(configured: &str, discovered: &str) -> bool {
    let (Ok(a), Ok(b)) = (url::Url::parse(configured), url::Url::parse(discovered.trim())) else {
        return false;
    };
    a.scheme() == b.scheme()
        && a.host_str().map(str::to_ascii_lowercase) == b.host_str().map(str::to_ascii_lowercase)
        && a.port_or_known_default() == b.port_or_known_default()
        && a.path().trim_end_matches('/') == b.path().trim_end_matches('/')
        && a.query().is_none()
        && b.query().is_none()
        && a.fragment().is_none()
        && b.fragment().is_none()
}

pub fn parse_discovery_document(configured_issuer: &str, doc: &Value) -> Result<OidcDiscovery, String> {
    let issuer = doc
        .get("issuer")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OIDC 发现文档缺少 issuer 字段".to_string())?;
    if !issuer_matches(configured_issuer, issuer) {
        return Err(format!(
            "OIDC 发现文档的 issuer（{issuer}）与配置的 Issuer 地址（{configured_issuer}）不匹配"
        ));
    }

    let authorization_endpoint = validate_endpoint_url(
        doc.get("authorization_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| "OIDC 发现文档缺少 authorization_endpoint".to_string())?,
        "authorization_endpoint",
    )?;
    let token_endpoint = validate_endpoint_url(
        doc.get("token_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| "OIDC 发现文档缺少 token_endpoint".to_string())?,
        "token_endpoint",
    )?;
    let jwks_uri = validate_endpoint_url(
        doc.get("jwks_uri")
            .and_then(Value::as_str)
            .ok_or_else(|| "OIDC 发现文档缺少 jwks_uri".to_string())?,
        "jwks_uri",
    )?;
    let userinfo_endpoint = doc
        .get("userinfo_endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| validate_endpoint_url(raw, "userinfo_endpoint"))
        .transpose()?;
    let token_endpoint_auth_methods_supported = doc
        .get("token_endpoint_auth_methods_supported")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    Ok(OidcDiscovery {
        issuer: issuer.to_string(),
        authorization_endpoint,
        token_endpoint,
        jwks_uri,
        userinfo_endpoint,
        token_endpoint_auth_methods_supported,
    })
}

pub async fn discover(issuer_url: &str) -> Result<OidcDiscovery, String> {
    let normalized = normalize_issuer_url(issuer_url)?;
    if normalized.is_empty() {
        return Err("请先填写 OIDC Issuer 地址".to_string());
    }

    {
        let cache = oidc_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = cache.get(&normalized) {
            if entry.discovery_at.elapsed() < CACHE_TTL {
                return Ok(entry.discovery.clone());
            }
        }
    }

    let discovery_url = format!("{normalized}/.well-known/openid-configuration");
    let client = oidc_http_client();
    let resp = client
        .get(&discovery_url)
        .timeout(HTTP_TIMEOUT)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("获取 OIDC 发现配置失败：{}", egress::describe_error_detail(&e)))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("OIDC 发现接口返回异常状态（HTTP {status}）"));
    }
    let doc: Value = resp
        .json()
        .await
        .map_err(|_| "解析 OIDC 发现文档失败".to_string())?;
    let discovery = parse_discovery_document(&normalized, &doc)?;

    let mut cache = oidc_cache().lock().unwrap_or_else(|p| p.into_inner());
    let prev_keys = cache.get(&normalized).and_then(|e| {
        if e.discovery.jwks_uri == discovery.jwks_uri {
            Some((e.keys.clone(), e.keys_at))
        } else {
            None
        }
    });
    let (keys, keys_at) = prev_keys.unwrap_or_else(|| (Vec::new(), None));
    cache.insert(
        normalized,
        CachedOidcEntry {
            discovery: discovery.clone(),
            discovery_at: Instant::now(),
            keys,
            keys_at,
        },
    );
    Ok(discovery)
}

async fn jwks_keys(issuer_url: &str, discovery: &OidcDiscovery, force_refresh: bool) -> Result<Vec<Value>, String> {
    let normalized = normalize_issuer_url(issuer_url)?;
    {
        let cache = oidc_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = cache.get(&normalized) {
            if let Some(keys_at) = entry.keys_at {
                if (!force_refresh && keys_at.elapsed() < CACHE_TTL)
                    || (force_refresh && keys_at.elapsed() < JWKS_REFRESH_COOLDOWN)
                {
                    if !entry.keys.is_empty() {
                        return Ok(entry.keys.clone());
                    }
                }
            }
        }
    }

    let client = oidc_http_client();
    let resp = client
        .get(&discovery.jwks_uri)
        .timeout(HTTP_TIMEOUT)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("获取 OIDC JWKS 公钥失败：{}", egress::describe_error_detail(&e)))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("OIDC JWKS 公钥接口返回异常状态（HTTP {status}）"));
    }
    let jwks: Value = resp
        .json()
        .await
        .map_err(|_| "解析 OIDC JWKS 公钥失败".to_string())?;
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty() && arr.len() <= 64)
        .cloned()
        .ok_or_else(|| "OIDC JWKS 中没有可用的签名公钥".to_string())?;

    let mut cache = oidc_cache().lock().unwrap_or_else(|p| p.into_inner());
    cache.insert(
        normalized,
        CachedOidcEntry {
            discovery: discovery.clone(),
            discovery_at: Instant::now(),
            keys: keys.clone(),
            keys_at: Some(Instant::now()),
        },
    );
    Ok(keys)
}

pub fn build_authorize_url(
    discovery: &OidcDiscovery,
    client_id: &str,
    redirect_uri: &str,
    scopes: &str,
    state: &str,
    nonce: &str,
    code_challenge: &str,
) -> Result<String, String> {
    let mut url = url::Url::parse(&discovery.authorization_endpoint)
        .map_err(|_| "OIDC authorization_endpoint 格式无效".to_string())?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", scopes)
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(url.to_string())
}

fn select_token_auth_method(discovery: &OidcDiscovery, has_secret: bool) -> TokenAuthMethod {
    if !has_secret {
        return TokenAuthMethod::None;
    }
    let supported = &discovery.token_endpoint_auth_methods_supported;
    if supported.is_empty() || supported.iter().any(|m| m == "client_secret_basic") {
        TokenAuthMethod::Basic
    } else if supported.iter().any(|m| m == "client_secret_post") {
        TokenAuthMethod::Post
    } else {
        TokenAuthMethod::Basic
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenAuthMethod {
    Basic,
    Post,
    None,
}

fn form_encode_component(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

pub async fn exchange_code(
    issuer_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
    expected_nonce: &str,
) -> Result<OidcProfile, String> {
    let discovery = discover(issuer_url).await?;
    let secret = client_secret.map(str::trim).filter(|s| !s.is_empty());
    let auth_method = select_token_auth_method(&discovery, secret.is_some());

    let client = oidc_http_client();
    let mut form: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
    ];
    let mut req = client
        .post(&discovery.token_endpoint)
        .timeout(HTTP_TIMEOUT)
        .header("Accept", "application/json");
    match auth_method {
        TokenAuthMethod::Basic => {
            let secret = secret.ok_or_else(|| "缺少 OIDC Client Secret".to_string())?;
            let credentials = format!(
                "{}:{}",
                form_encode_component(client_id),
                form_encode_component(secret)
            );
            req = req.header("Authorization", format!("Basic {}", STANDARD.encode(credentials)));
        }
        TokenAuthMethod::Post => {
            let secret = secret.ok_or_else(|| "缺少 OIDC Client Secret".to_string())?;
            form.push(("client_id", client_id));
            form.push(("client_secret", secret));
        }
        TokenAuthMethod::None => {
            form.push(("client_id", client_id));
        }
    }

    let token_resp = req
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("连接 OIDC 令牌服务失败：{}", egress::describe_error_detail(&e)))?;
    let status = token_resp.status();
    let token_json: Value = token_resp
        .json()
        .await
        .map_err(|_| format!("OIDC 令牌服务返回无效响应（HTTP {status}）"))?;
    if !status.is_success() || token_json.get("error").is_some() {
        let desc = token_json
            .get("error_description")
            .or_else(|| token_json.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("令牌交换失败");
        return Err(format!("OIDC 令牌交换失败：{desc}"));
    }

    let id_token = token_json
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OIDC 令牌响应缺少 id_token，请确认权限范围包含 openid".to_string())?;

    let claims = verify_id_token_remote(
        issuer_url,
        &discovery,
        id_token,
        client_id,
        secret,
        expected_nonce,
    )
    .await?;

    let id_sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let access_token = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let userinfo = if let (Some(endpoint), Some(token)) = (&discovery.userinfo_endpoint, access_token) {
        fetch_userinfo(&client, endpoint, token, &id_sub).await?
    } else {
        None
    };

    Ok(build_profile(&claims, userinfo.as_ref()))
}

async fn fetch_userinfo(
    client: &reqwest::Client,
    endpoint: &str,
    access_token: &str,
    expected_sub: &str,
) -> Result<Option<Value>, String> {
    let resp = match client
        .get(endpoint)
        .timeout(HTTP_TIMEOUT)
        .header("Accept", "application/json")
        .bearer_auth(access_token)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => {
            logging::verbose(
                "[OAuth]",
                &format!("读取 OIDC userinfo 失败（已回退仅使用 ID Token）：{}", egress::describe_error_detail(&err)),
            );
            return Ok(None);
        }
    };
    if !resp.status().is_success() {
        logging::verbose(
            "[OAuth]",
            &format!("OIDC userinfo 返回 HTTP {}（已回退仅使用 ID Token）", resp.status()),
        );
        return Ok(None);
    }
    let Ok(info) = resp.json::<Value>().await else {
        return Ok(None);
    };
    if let Some(sub) = info.get("sub").and_then(Value::as_str).map(str::trim) {
        if !sub.is_empty() && sub != expected_sub {
            return Err("OIDC UserInfo 返回的用户标识与 ID Token 不一致".to_string());
        }
    }
    Ok(Some(info))
}

fn claim_str(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str).map(str::trim) {
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

fn claim_bool(value: &Value, key: &str) -> Option<bool> {
    match value.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Some(true),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

pub(crate) fn build_profile(id_claims: &Value, userinfo: Option<&Value>) -> OidcProfile {
    let sub = claim_str(id_claims, &["sub"]);
    let preferred_username = {
        let from_id = claim_str(id_claims, &["preferred_username", "username"]);
        if !from_id.is_empty() {
            from_id
        } else if let Some(info) = userinfo {
            claim_str(info, &["preferred_username", "username"])
        } else {
            String::new()
        }
    };

    let id_email = claim_str(id_claims, &["email"]).to_ascii_lowercase();
    let info_email = userinfo
        .map(|info| claim_str(info, &["email"]).to_ascii_lowercase())
        .unwrap_or_default();

    let (email, email_verified) = if !id_email.is_empty() {
        let verified = match claim_bool(id_claims, "email_verified") {
            Some(v) => v,
            None => userinfo
                .filter(|_| info_email == id_email)
                .and_then(|info| claim_bool(info, "email_verified"))
                .unwrap_or(false),
        };
        (id_email, verified)
    } else if !info_email.is_empty() {
        let verified = userinfo
            .and_then(|info| claim_bool(info, "email_verified"))
            .unwrap_or(false);
        (info_email, verified)
    } else {
        (String::new(), false)
    };

    let name = {
        let from_id = claim_str(id_claims, &["name"]);
        if !from_id.is_empty() {
            from_id
        } else if let Some(info) = userinfo {
            claim_str(info, &["name"])
        } else {
            String::new()
        }
    };

    OidcProfile {
        sub,
        preferred_username,
        email,
        email_verified,
        name,
    }
}

async fn verify_id_token_remote(
    issuer_url: &str,
    discovery: &OidcDiscovery,
    id_token: &str,
    client_id: &str,
    client_secret: Option<&str>,
    expected_nonce: &str,
) -> Result<Value, String> {
    let (header, _, _) = split_and_parse_jwt_header(id_token)?;
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .unwrap_or("");
    let now_secs = logging::now_ms() / 1000;

    if alg == "HS256" {
        return verify_id_token_with_keys(
            id_token,
            &discovery.issuer,
            client_id,
            client_secret,
            expected_nonce,
            &[],
            now_secs,
        );
    }

    let kid = header.get("kid").and_then(Value::as_str);
    let keys = jwks_keys(issuer_url, discovery, false).await?;
    let need_refresh = match kid {
        Some(kid) => !keys.iter().any(|k| k.get("kid").and_then(Value::as_str) == Some(kid)),
        None => false,
    };
    let keys = if need_refresh {
        match jwks_keys(issuer_url, discovery, true).await {
            Ok(refreshed) => refreshed,
            Err(_) => keys,
        }
    } else {
        keys
    };

    verify_id_token_with_keys(
        id_token,
        &discovery.issuer,
        client_id,
        client_secret,
        expected_nonce,
        &keys,
        now_secs,
    )
}

fn split_and_parse_jwt_header(token: &str) -> Result<(Value, &str, &str), String> {
    if token.len() > MAX_JWT_BYTES {
        return Err("OIDC ID Token 长度超过限制".to_string());
    }
    let mut parts = token.split('.');
    let header_b64 = parts.next().ok_or_else(|| "OIDC ID Token 格式无效".to_string())?;
    let payload_b64 = parts.next().ok_or_else(|| "OIDC ID Token 格式无效".to_string())?;
    let sig_b64 = parts.next().ok_or_else(|| "OIDC ID Token 格式无效".to_string())?;
    if parts.next().is_some() {
        return Err("OIDC ID Token 格式无效".to_string());
    }
    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_b64)
        .map_err(|_| "OIDC ID Token 头部解码失败".to_string())?;
    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| "OIDC ID Token 头部 JSON 无效".to_string())?;
    if header.get("crit").is_some() || header.get("b64").is_some() {
        return Err("OIDC ID Token 包含不支持的扩展头".to_string());
    }
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
        .ok_or_else(|| "OIDC ID Token 缺少有效签名算法".to_string())?;
    if !matches!(
        alg,
        "RS256"
            | "RS384"
            | "RS512"
            | "PS256"
            | "PS384"
            | "PS512"
            | "ES256"
            | "ES384"
            | "EdDSA"
            | "HS256"
    ) {
        return Err(format!("不支持的 OIDC ID Token 签名算法：{alg}"));
    }
    Ok((header, payload_b64, sig_b64))
}

fn key_supports_alg(key: &Value, alg: &str) -> bool {
    if let Some(usage) = key.get("use").and_then(Value::as_str) {
        if usage != "sig" {
            return false;
        }
    }
    if let Some(ops) = key.get("key_ops") {
        if !ops
            .as_array()
            .is_some_and(|arr| arr.iter().any(|op| op.as_str() == Some("verify")))
        {
            return false;
        }
    }
    if let Some(key_alg) = key.get("alg").and_then(Value::as_str) {
        if key_alg != alg {
            return false;
        }
    }
    let kty = key.get("kty").and_then(Value::as_str).unwrap_or("");
    let crv = key.get("crv").and_then(Value::as_str).unwrap_or("");
    match alg {
        "RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512" => kty == "RSA",
        "ES256" => kty == "EC" && crv == "P-256",
        "ES384" => kty == "EC" && crv == "P-384",
        "EdDSA" => kty == "OKP" && crv == "Ed25519",
        _ => false,
    }
}

fn decode_fixed_coord(raw: &str, len: usize) -> Result<Vec<u8>, String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| "OIDC JWKS 公钥坐标解码失败".to_string())?;
    if bytes.is_empty() || bytes.len() > len {
        return Err("OIDC JWKS 公钥坐标长度无效".to_string());
    }
    let mut out = vec![0u8; len];
    out[len - bytes.len()..].copy_from_slice(&bytes);
    Ok(out)
}

fn verify_jwk_signature(key: &Value, alg: &str, signed: &[u8], signature: &[u8]) -> Result<(), String> {
    if !key_supports_alg(key, alg) {
        return Err("OIDC 签名公钥与算法不匹配".to_string());
    }
    match alg {
        "RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512" => {
            let n = URL_SAFE_NO_PAD
                .decode(
                    key.get("n")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "OIDC JWKS RSA 公钥缺少 n".to_string())?,
                )
                .map_err(|_| "OIDC JWKS RSA 公钥 n 无效".to_string())?;
            let e = URL_SAFE_NO_PAD
                .decode(
                    key.get("e")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "OIDC JWKS RSA 公钥缺少 e".to_string())?,
                )
                .map_err(|_| "OIDC JWKS RSA 公钥 e 无效".to_string())?;
            let params: &signature::RsaParameters = match alg {
                "RS256" => &RSA_PKCS1_2048_8192_SHA256,
                "RS384" => &RSA_PKCS1_2048_8192_SHA384,
                "RS512" => &RSA_PKCS1_2048_8192_SHA512,
                "PS256" => &RSA_PSS_2048_8192_SHA256,
                "PS384" => &RSA_PSS_2048_8192_SHA384,
                "PS512" => &RSA_PSS_2048_8192_SHA512,
                _ => unreachable!(),
            };
            RsaPublicKeyComponents { n: &n, e: &e }
                .verify(params, signed, signature)
                .map_err(|_| "OIDC ID Token RSA 签名验证未通过".to_string())
        }
        "ES256" | "ES384" => {
            let (coord_len, algo) = if alg == "ES256" {
                (32usize, &ECDSA_P256_SHA256_FIXED)
            } else {
                (48usize, &ECDSA_P384_SHA384_FIXED)
            };
            let x = decode_fixed_coord(
                key.get("x")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "OIDC JWKS EC 公钥缺少 x".to_string())?,
                coord_len,
            )?;
            let y = decode_fixed_coord(
                key.get("y")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "OIDC JWKS EC 公钥缺少 y".to_string())?,
                coord_len,
            )?;
            let mut point = Vec::with_capacity(1 + coord_len * 2);
            point.push(0x04);
            point.extend_from_slice(&x);
            point.extend_from_slice(&y);
            UnparsedPublicKey::new(algo, &point)
                .verify(signed, signature)
                .map_err(|_| "OIDC ID Token ECDSA 签名验证未通过".to_string())
        }
        "EdDSA" => {
            let x = URL_SAFE_NO_PAD
                .decode(
                    key.get("x")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "OIDC JWKS OKP 公钥缺少 x".to_string())?,
                )
                .map_err(|_| "OIDC JWKS OKP 公钥 x 无效".to_string())?;
            if x.len() != 32 {
                return Err("OIDC JWKS Ed25519 公钥长度无效".to_string());
            }
            UnparsedPublicKey::new(&ED25519, &x)
                .verify(signed, signature)
                .map_err(|_| "OIDC ID Token EdDSA 签名验证未通过".to_string())
        }
        _ => Err(format!("不支持的 OIDC 签名算法：{alg}")),
    }
}

fn json_timestamp(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(i) = value.as_i64() {
        return Some(i);
    }
    value
        .as_f64()
        .filter(|f| f.is_finite() && *f >= i64::MIN as f64 && *f <= i64::MAX as f64)
        .map(|f| f.trunc() as i64)
}

pub(crate) fn verify_id_token_with_keys(
    token: &str,
    expected_issuer: &str,
    client_id: &str,
    client_secret: Option<&str>,
    expected_nonce: &str,
    keys: &[Value],
    now_secs: i64,
) -> Result<Value, String> {
    if client_id.trim().is_empty() {
        return Err("缺少 OIDC Client ID".to_string());
    }
    let (header, payload_b64, sig_b64) = split_and_parse_jwt_header(token)?;
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .unwrap_or("");
    let header_b64 = token.split('.').next().unwrap_or("");
    let signed = format!("{header_b64}.{payload_b64}");
    let signature = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| "OIDC ID Token 签名编码无效".to_string())?;

    if alg == "HS256" {
        let secret = client_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "HS256 ID Token 需要配置 Client Secret".to_string())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
            .map_err(|_| "OIDC Client Secret 无效".to_string())?;
        mac.update(signed.as_bytes());
        mac.verify_slice(&signature)
            .map_err(|_| "OIDC ID Token HS256 签名验证未通过".to_string())?;
    } else {
        let kid = header.get("kid").and_then(Value::as_str).map(str::trim);
        if let Some(kid) = kid.filter(|k| !k.is_empty()) {
            let key = keys
                .iter()
                .find(|k| k.get("kid").and_then(Value::as_str) == Some(kid))
                .ok_or_else(|| "未找到匹配的 OIDC 签名公钥".to_string())?;
            verify_jwk_signature(key, alg, signed.as_bytes(), &signature)?;
        } else {
            let candidates: Vec<&Value> = keys.iter().filter(|k| key_supports_alg(k, alg)).collect();
            if candidates.is_empty() {
                return Err("未找到匹配的 OIDC 签名公钥".to_string());
            }
            let mut verified = false;
            for key in candidates {
                if verify_jwk_signature(key, alg, signed.as_bytes(), &signature).is_ok() {
                    verified = true;
                    break;
                }
            }
            if !verified {
                return Err("OIDC ID Token 签名验证未通过".to_string());
            }
        }
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| "OIDC ID Token 载荷解码失败".to_string())?;
    let claims: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|_| "OIDC ID Token 载荷 JSON 无效".to_string())?;

    let iss = claims
        .get("iss")
        .and_then(Value::as_str)
        .unwrap_or("");
    if iss != expected_issuer {
        return Err("OIDC ID Token 的 issuer 与发现文档不一致".to_string());
    }

    let audience = claims
        .get("aud")
        .ok_or_else(|| "OIDC ID Token 缺少 aud 声明".to_string())?;
    let matches_aud = audience.as_str() == Some(client_id)
        || audience
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(client_id)));
    if !matches_aud {
        return Err("OIDC ID Token 的 aud 与当前 Client ID 不匹配".to_string());
    }
    let azp = claims.get("azp").and_then(Value::as_str);
    if azp.is_some_and(|v| v != client_id)
        || (audience.as_array().is_some_and(|arr| arr.len() > 1) && azp != Some(client_id))
    {
        return Err("OIDC ID Token 的 azp 校验未通过".to_string());
    }

    let exp = json_timestamp(claims.get("exp"))
        .ok_or_else(|| "OIDC ID Token 缺少有效的 exp 过期时间".to_string())?;
    if exp <= now_secs - CLOCK_SKEW_SECS {
        return Err("OIDC ID Token 已过期，请重新登录".to_string());
    }
    if let Some(iat_val) = claims.get("iat") {
        let iat = json_timestamp(Some(iat_val))
            .ok_or_else(|| "OIDC ID Token 的 iat 格式无效".to_string())?;
        if iat <= 0 || iat > now_secs + CLOCK_SKEW_SECS || exp < iat {
            return Err("OIDC ID Token 的签发时间校验未通过".to_string());
        }
    }
    if let Some(nbf_val) = claims.get("nbf") {
        let nbf = json_timestamp(Some(nbf_val))
            .ok_or_else(|| "OIDC ID Token 的 nbf 格式无效".to_string())?;
        if nbf > now_secs + CLOCK_SKEW_SECS {
            return Err("OIDC ID Token 尚未生效".to_string());
        }
    }

    let nonce = claims
        .get("nonce")
        .and_then(Value::as_str)
        .unwrap_or("");
    if nonce != expected_nonce {
        return Err("OIDC ID Token 的 nonce 校验未通过，请重新登录".to_string());
    }

    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .ok_or_else(|| "OIDC ID Token 缺少有效的 sub 用户标识".to_string())?;
    let _ = sub;

    Ok(claims)
}
