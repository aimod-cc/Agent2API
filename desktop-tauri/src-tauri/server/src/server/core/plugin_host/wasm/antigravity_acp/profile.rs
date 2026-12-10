//! 每账号独立的 `agy` 配置目录（`--gemini_dir`）、凭证无缝投影/回读与出网代理环境组装。
//! 兼容旧版 Antigravity 插件保存的全部凭证字段，不改写系统全局钥匙串或 Windows 凭据管理器。

use std::io::Write;
use std::path::{Path, PathBuf};

use agent2api_provider_protocol as proto;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::context::Context;
use crate::server::core::proxies::ResolvedProxy;

const TOKEN_SUBDIR: &str = "antigravity-cli";
const TOKEN_FILE: &str = "antigravity-oauth-token";
const KEYRING_BASE64_PREFIX: &str = "go-keyring-base64:";
const KEYRING_HEX_PREFIX: &str = "go-keyring-encoded:";
const MAX_TOKEN_BYTES: usize = 512 * 1024;
const NO_PROXY_LOOPBACK: &str = "127.0.0.1,localhost,::1";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ProxyEnv {
    pub url: Option<String>,
    pub direct: bool,
    pub inherit_system: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TokenSnapshot {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: Option<i64>,
    pub id_token: String,
    pub email: String,
}

impl TokenSnapshot {
    pub(super) fn to_patch(&self) -> Value {
        let mut obj = serde_json::Map::new();
        if !self.access_token.is_empty() {
            obj.insert("accessToken".into(), json!(self.access_token));
        }
        if !self.refresh_token.is_empty() {
            obj.insert("refreshToken".into(), json!(self.refresh_token));
        }
        if let Some(at) = self.expires_at_ms.filter(|at| *at > 0) {
            obj.insert("expiresAt".into(), json!(at));
        }
        if !self.id_token.is_empty() {
            obj.insert("idToken".into(), json!(self.id_token));
        }
        if !self.email.is_empty() {
            obj.insert("email".into(), json!(self.email));
            obj.insert("userId".into(), json!(self.email));
        }
        Value::Object(obj)
    }

    pub(super) fn has_refresh(&self) -> bool {
        !self.refresh_token.trim().is_empty()
    }
}

pub(super) fn runtime_root() -> PathBuf {
    crate::paths::config_dir()
        .join("runtime")
        .join("antigravity-acp")
}

pub(super) fn account_dir(account_id: &str) -> Result<PathBuf, proto::WireError> {
    if account_id.is_empty() || account_id.len() > 512 || account_id.chars().any(char::is_control) {
        return Err(proto::WireError::with_code("账号标识无效", "bad_params"));
    }
    let hash = format!("{:x}", Sha256::digest(account_id.as_bytes()));
    let dir = runtime_root().join("accounts").join(&hash[..24]);
    ensure_private_dir(&dir)?;
    Ok(dir)
}

pub(super) fn token_path(gemini_dir: &Path) -> PathBuf {
    gemini_dir.join(TOKEN_SUBDIR).join(TOKEN_FILE)
}

pub(super) fn ensure_private_dir(dir: &Path) -> Result<(), proto::WireError> {
    std::fs::create_dir_all(dir).map_err(|_| {
        proto::WireError::with_code("无法创建 Antigravity 账号隔离目录", "internal")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub(super) fn unwrap_secret<'a>(mut value: &'a Value) -> &'a Value {
    for _ in 0..4 {
        let next = ["pluginSecret", "secret", "auth"]
            .iter()
            .find_map(|key| value.get(*key).filter(|v| v.is_object()));
        match next {
            Some(next) => value = next,
            None => break,
        }
    }
    value
}

fn pick_str(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .unwrap_or("")
        .to_string()
}

fn pick_i64(value: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| {
        let v = value.get(*key)?;
        v.as_i64()
            .or_else(|| v.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
            .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
    })
}

pub(super) fn extract_secret_snapshot(secret: &Value) -> Result<TokenSnapshot, proto::WireError> {
    let fields = unwrap_secret(secret);
    if !fields.is_object() {
        return Err(proto::WireError::with_code(
            "Antigravity 账号凭据格式无效",
            "antigravity_credentials",
        ));
    }
    let refresh_token = pick_str(fields, &["refreshToken", "refresh_token"]);
    let access_token = pick_str(fields, &["accessToken", "access_token"]);
    if refresh_token.is_empty() && access_token.is_empty() {
        return Err(proto::WireError::with_code(
            "Antigravity 账号缺少续期或访问凭据，请重新登录",
            "antigravity_credentials",
        ));
    }
    let expires_at_ms = pick_i64(fields, &["expiresAt", "expires_at"]).filter(|at| *at > 0);
    let id_token = pick_str(fields, &["idToken", "id_token"]);
    let mut email = pick_str(fields, &["email", "userId", "user_id"]);
    if email.is_empty() && !id_token.is_empty() {
        email = jwt_email(&id_token).unwrap_or_default();
    }
    Ok(TokenSnapshot {
        access_token,
        refresh_token,
        expires_at_ms,
        id_token,
        email,
    })
}

/// 将账号库中的旧/新凭证安全投影到该账号私有 `--gemini_dir/antigravity-cli/antigravity-oauth-token`。
/// 若磁盘中已有同 refresh_token 且有效期更新的令牌（由 agy 刚刷新），保留磁盘上的更新文件，
/// 但返回值仍保持账号库里的原始快照，确保调用方用 `token_advanced(&before, &after)` 对比时能把更新值回写进库；
/// `force_expired` 时强制过期让 agy 主动续期。
pub(super) fn seed_token_file(
    gemini_dir: &Path,
    secret: &Value,
    force_expired: bool,
) -> Result<TokenSnapshot, proto::WireError> {
    let snap = extract_secret_snapshot(secret)?;
    if !force_expired {
        if let Ok(Some(existing)) = read_token_file(gemini_dir) {
            let same_refresh = !snap.refresh_token.is_empty()
                && existing.refresh_token == snap.refresh_token;
            let newer_on_disk = existing
                .expires_at_ms
                .is_some_and(|disk| disk > snap.expires_at_ms.unwrap_or(0));
            if same_refresh && newer_on_disk && !existing.access_token.is_empty() {
                return Ok(snap);
            }
        }
    }

    write_token_snapshot(gemini_dir, &snap, force_expired)?;
    Ok(snap)
}

pub(super) fn write_token_snapshot(
    gemini_dir: &Path,
    snap: &TokenSnapshot,
    force_expired: bool,
) -> Result<(), proto::WireError> {
    let expiry_rfc3339 = if force_expired || snap.access_token.is_empty() {
        "1970-01-01T00:00:00Z".to_string()
    } else if let Some(ms) = snap.expires_at_ms {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
            .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string())
    } else {
        "1970-01-01T00:00:00Z".to_string()
    };

    let mut payload = json!({
        "token": {
            "access_token": if force_expired { "" } else { &snap.access_token },
            "token_type": "Bearer",
            "refresh_token": snap.refresh_token,
            "expiry": expiry_rfc3339,
        },
        "auth_method": "consumer",
    });
    if !snap.id_token.is_empty() {
        payload["id_token"] = json!(snap.id_token);
    }
    if !snap.email.is_empty() {
        payload["id_token_email"] = json!(snap.email);
    }

    write_token_json(gemini_dir, &payload)
}

pub(super) fn write_token_json(gemini_dir: &Path, payload: &Value) -> Result<(), proto::WireError> {
    let subdir = gemini_dir.join(TOKEN_SUBDIR);
    ensure_private_dir(&subdir)?;
    let target = subdir.join(TOKEN_FILE);
    let tmp = subdir.join(format!(
        ".{TOKEN_FILE}.{}.{}.tmp",
        std::process::id(),
        super::binary::random_hex(6)
    ));
    let bytes = serde_json::to_vec(payload)
        .map_err(|_| proto::WireError::with_code("序列化 Antigravity 凭据失败", "internal"))?;
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|_| proto::WireError::with_code("无法写入 Antigravity 隔离凭据", "internal"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    if file.write_all(&bytes).and_then(|_| file.sync_all()).is_err() {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(proto::WireError::with_code(
            "落盘 Antigravity 隔离凭据失败",
            "internal",
        ));
    }
    drop(file);
    #[cfg(windows)]
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    if std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err(proto::WireError::with_code(
            "原子替换 Antigravity 隔离凭据失败",
            "internal",
        ));
    }
    Ok(())
}

pub(super) fn parse_native_token_text(raw: &str) -> Option<TokenSnapshot> {
    let mut text = raw.trim().to_string();
    if let Some(rest) = text.strip_prefix(KEYRING_BASE64_PREFIX) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(rest.trim())
            .ok()?;
        text = String::from_utf8(bytes).ok()?;
    } else if let Some(rest) = text.strip_prefix(KEYRING_HEX_PREFIX) {
        let hex = rest.trim();
        if hex.len() % 2 != 0 {
            return None;
        }
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        for chunk in hex.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(chunk).ok()?;
            bytes.push(u8::from_str_radix(s, 16).ok()?);
        }
        text = String::from_utf8(bytes).ok()?;
    }
    let parsed: Value = serde_json::from_str(text.trim()).ok()?;
    let outer = parsed.as_object()?;
    let inner = outer
        .get("token")
        .filter(|v| v.is_object())
        .unwrap_or(&parsed);
    let access_token = pick_str(inner, &["access_token", "accessToken"]);
    let refresh_token = pick_str(inner, &["refresh_token", "refreshToken"]);
    if access_token.is_empty() && refresh_token.is_empty() {
        return None;
    }
    let expires_at_ms = parse_expiry_ms(inner.get("expiry").or_else(|| inner.get("expires_at")));
    let id_token = pick_str(&parsed, &["id_token", "idToken"]);
    let mut email = pick_str(&parsed, &["id_token_email", "email"]);
    if email.is_empty() && !id_token.is_empty() {
        email = jwt_email(&id_token).unwrap_or_default();
    }
    Some(TokenSnapshot {
        access_token,
        refresh_token,
        expires_at_ms,
        id_token,
        email,
    })
}

fn parse_expiry_ms(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(n) = value.as_i64() {
        return if n <= 0 {
            None
        } else if n < 100_000_000_000 {
            Some(n.saturating_mul(1000))
        } else {
            Some(n)
        };
    }
    if let Some(s) = value.as_str() {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s.trim()) {
            let ms = dt.timestamp_millis();
            return (ms > 0).then_some(ms);
        }
    }
    None
}

pub(super) fn jwt_email(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload))
        .ok()?;
    let value: Value = serde_json::from_slice(&decoded).ok()?;
    let email = value["email"].as_str()?.trim();
    if !email.is_empty()
        && email.len() <= 480
        && email.contains('@')
        && !email.chars().any(char::is_control)
    {
        Some(email.to_string())
    } else {
        None
    }
}

pub(super) fn read_token_file(gemini_dir: &Path) -> Result<Option<TokenSnapshot>, proto::WireError> {
    let path = token_path(gemini_dir);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(proto::WireError::with_code(
                "无法读取 Antigravity 隔离凭据文件",
                "internal",
            ));
        }
    };
    if !meta.is_file() || meta.len() as usize > MAX_TOKEN_BYTES {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path).map_err(|_| {
        proto::WireError::with_code("无法读取 Antigravity 隔离凭据内容", "internal")
    })?;
    Ok(parse_native_token_text(&raw))
}

pub(super) fn token_advanced(before: &TokenSnapshot, after: &TokenSnapshot) -> bool {
    (!after.access_token.is_empty() && after.access_token != before.access_token)
        || (!after.refresh_token.is_empty() && after.refresh_token != before.refresh_token)
        || after
            .expires_at_ms
            .is_some_and(|at| at > before.expires_at_ms.unwrap_or(0))
        || (!after.id_token.is_empty() && after.id_token != before.id_token)
        || (!after.email.is_empty() && after.email != before.email)
}

pub(super) fn proxy_url_string(proxy: &ResolvedProxy) -> Result<String, String> {
    let port = proxy.port.filter(|p| *p > 0).ok_or("代理端口无效")?;
    let host = proxy.host.trim();
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("代理主机地址无效".into());
    }
    let scheme = match proxy.protocol.as_str() {
        "socks5" => "socks5h",
        _ => "http",
    };
    let mut url = url::Url::parse(&format!(
        "{scheme}://{}:{port}",
        if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        }
    ))
    .map_err(|_| "代理地址格式无效".to_string())?;
    if !proxy.username.is_empty() {
        url.set_username(&proxy.username)
            .map_err(|_| "代理用户名无效".to_string())?;
    }
    if !proxy.password.is_empty() {
        url.set_password(Some(&proxy.password))
            .map_err(|_| "代理密码无效".to_string())?;
    }
    Ok(url.to_string())
}

pub(super) fn resolve_proxy_env(context: &Context) -> Result<ProxyEnv, proto::WireError> {
    resolve_proxy_env_parts(
        &context.proxy,
        context.proxy_direct_override,
        context.system_proxy_when_unset,
    )
}

fn resolve_proxy_env_parts(
    proxy_value: &Value,
    proxy_direct_override: bool,
    system_proxy_when_unset: bool,
) -> Result<ProxyEnv, proto::WireError> {
    if let Some(proxy) = ResolvedProxy::from_json(proxy_value).map_err(|reason| {
        proto::WireError::with_code(
            format!("Antigravity 账号代理不可用：{reason}"),
            "local_precondition",
        )
    })? {
        let url = proxy_url_string(&proxy).map_err(|reason| {
            proto::WireError::with_code(
                format!("Antigravity 账号代理地址无效：{reason}"),
                "local_precondition",
            )
        })?;
        return Ok(ProxyEnv {
            url: Some(url),
            direct: false,
            inherit_system: false,
        });
    }
    if proxy_direct_override {
        return Ok(ProxyEnv {
            url: None,
            direct: true,
            inherit_system: false,
        });
    }
    Ok(ProxyEnv {
        url: None,
        direct: false,
        inherit_system: system_proxy_when_unset,
    })
}

pub(super) fn apply_child_env(cmd: &mut tokio::process::Command, proxy: &ProxyEnv) {
    cmd.env_remove("LD_PRELOAD")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("NODE_OPTIONS")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    // 强制 agy 使用 `--gemini_dir` 目录下的文件令牌，不触碰系统全局凭据库/钥匙串。
    if std::env::var_os("WSL_INTEROP").is_none() {
        cmd.env("WSL_INTEROP", "1");
    }
    if proxy.direct {
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            cmd.env_remove(key);
        }
    } else if let Some(url) = &proxy.url {
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            cmd.env(key, url);
        }
    } else if !proxy.inherit_system {
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            cmd.env_remove(key);
        }
    } else {
        // 跟随系统代理：环境变量未显式配置时，同步当前操作系统的系统代理（如 Windows Clash）
        let has_env_proxy = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
            .iter()
            .any(|key| std::env::var(key).is_ok_and(|value| !value.trim().is_empty()));
        if !has_env_proxy {
            if let Ok(system_proxy) = crate::server::core::proxies::system::upstream() {
                if let Ok(url) = proxy_url_string(&system_proxy) {
                    for key in [
                        "HTTP_PROXY",
                        "HTTPS_PROXY",
                        "ALL_PROXY",
                        "http_proxy",
                        "https_proxy",
                        "all_proxy",
                    ] {
                        cmd.env(key, &url);
                    }
                }
            }
        }
    }
    // 无论何种代理策略，始终放行本机回环地址，防止 MCP 控制通道被代理拦截。
    cmd.env("NO_PROXY", NO_PROXY_LOOPBACK)
        .env("no_proxy", NO_PROXY_LOOPBACK);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_keyring_token_payloads() {
        let plain = r#"{"token":{"access_token":"ya29.abc","refresh_token":"1//ref","expiry":"2026-12-05T00:00:00Z"},"auth_method":"consumer","id_token_email":"u@example.com"}"#;
        let parsed = parse_native_token_text(plain).expect("plain token");
        assert_eq!(parsed.access_token, "ya29.abc");
        assert_eq!(parsed.refresh_token, "1//ref");
        assert_eq!(parsed.email, "u@example.com");
        assert!(parsed.expires_at_ms.unwrap_or(0) > 0);

        let wrapped = format!(
            "go-keyring-base64:{}",
            base64::engine::general_purpose::STANDARD.encode(plain)
        );
        let parsed2 = parse_native_token_text(&wrapped).expect("wrapped token");
        assert_eq!(parsed2.refresh_token, "1//ref");
    }

    #[test]
    fn extracts_legacy_wrapped_secret() {
        let legacy = json!({
            "pluginSecret": {
                "refresh_token": "1//legacy-ref",
                "access_token": "ya29.old",
                "expires_at": 1796400000000_i64,
                "email": "old@gmail.com"
            }
        });
        let snap = extract_secret_snapshot(&legacy).expect("legacy snapshot");
        assert_eq!(snap.refresh_token, "1//legacy-ref");
        assert_eq!(snap.access_token, "ya29.old");
        assert_eq!(snap.email, "old@gmail.com");
    }

    #[test]
    fn resolve_proxy_env_prefers_configured_proxy_over_direct_override_flag() {
        let proxy = json!({
            "protocol": "http",
            "host": "127.0.0.1",
            "port": 7890
        });
        let resolved = resolve_proxy_env_parts(&proxy, true, false).expect("proxy");
        assert_eq!(resolved.url.as_deref(), Some("http://127.0.0.1:7890/"));
        assert!(!resolved.direct);
        assert!(!resolved.inherit_system);

        let direct = resolve_proxy_env_parts(&Value::Null, true, true).expect("direct");
        assert_eq!(direct.url, None);
        assert!(direct.direct);
        assert!(!direct.inherit_system);

        let unset = resolve_proxy_env_parts(&Value::Null, false, true).expect("unset");
        assert_eq!(unset.url, None);
        assert!(!unset.direct);
        assert!(unset.inherit_system);
    }

    #[test]
    fn seed_token_file_preserves_newer_disk_token_but_returns_db_baseline() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let newer = TokenSnapshot {
            access_token: "ya29.newer-on-disk".into(),
            refresh_token: "1//same-refresh".into(),
            expires_at_ms: Some(1_796_900_000_000),
            id_token: String::new(),
            email: "user@gmail.com".into(),
        };
        write_token_snapshot(dir.path(), &newer, false).expect("seed disk");

        let older_db = json!({
            "accessToken": "ya29.older-in-db",
            "refreshToken": "1//same-refresh",
            "expiresAt": 1_796_800_000_000_i64,
            "email": "user@gmail.com"
        });
        let before = seed_token_file(dir.path(), &older_db, false).expect("seed");
        assert_eq!(before.access_token, "ya29.older-in-db");
        assert_eq!(before.expires_at_ms, Some(1_796_800_000_000));

        let on_disk = read_token_file(dir.path()).expect("read").expect("token");
        assert_eq!(on_disk.access_token, "ya29.newer-on-disk");
        assert!(token_advanced(&before, &on_disk));
    }
}
