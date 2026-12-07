//! `zcode-switch` 账号库扫描、本机 `enc:v1` 密文解密与 `.zsb` 加密导出包解封。
//!
//! ── 数据格式（对照开源 `pjpv/zcode-switch`）────────────────────
//! 1. 本地账号目录：`~/.zcode-switch/accounts/<id>.json`（支持 `ZCODE_SWITCH_HOME`）
//!    单文件为 `{ id, name, created_at, updated_at, hash, credentials, config, virtual_device_mid }`。
//! 2. `credentials` 中的敏感字段（`zcodejwttoken`、`oauth:*`、`account-provider:*`）
//!    可能是明文，也可能是 ZCode 桌面端本机加密串 `enc:v1:<nonce>.<tag>.<ciphertext>`
//!    （AES-256-GCM，密钥为 `SHA-256(ZCODE_CREDENTIAL_SECRET || "zcode-credential-fallback:{platform}:{home}:{username}")`）。
//! 3. `.zsb` 加密导出包：`format: "zsw-accounts-bundle"`，使用 PBKDF2-HMAC-SHA256 + AES-256-GCM
//!    口令加密，解开后是 `format: "zcode-accounts-bundle"`（含 `accounts` 数组）。
//!
//! ── 安全边界 ──────────────────────────────────────────────────
//! - 扫描响应（`scan_local`）只返回账号名称、地区、邮箱、凭证齐全状态等公开摘要，
//!   **绝不返回** JWT / API Key / OAuth 令牌原文；
//! - 读取本地目录只允许普通 `.json` 文件，拒绝符号链接、目录穿越及超限文件；
//! - 实际落库不在这里手拼插件私密结构，而是交给真实 `zcode` / `zcode-intl` WASM 插件做归一化。

use std::collections::HashSet;
use std::io::Read;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{consts::U12, Aead as _};
use aes_gcm::{Aes256Gcm, KeyInit as _, Nonce};
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::server::core::account_store::AccountStore;
use crate::server::core::providers;
use crate::server::logging;

pub const ZCODE_CN_PROVIDER: &str = "zcode";
pub const ZCODE_INTL_PROVIDER: &str = "zcode-intl";
pub const SEALED_BUNDLE_FORMAT: &str = "zsw-accounts-bundle";
pub const PLAIN_BUNDLE_FORMAT: &str = "zcode-accounts-bundle";

const ENC_V1_PREFIX: &str = "enc:v1:";
const MAX_ACCOUNT_FILE_BYTES: u64 = 256 * 1024;
const MAX_BUNDLE_DATA_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOCAL_ACCOUNTS: usize = 200;
const MIN_KDF_ITERS: u32 = 1_000;
const MAX_KDF_ITERS: u32 = 1_000_000;

pub fn is_zcode_provider(provider: &str) -> bool {
    matches!(provider, ZCODE_CN_PROVIDER | ZCODE_INTL_PROVIDER)
}

pub fn provider_label(provider: &str) -> &'static str {
    if provider == ZCODE_INTL_PROVIDER {
        "ZCode 国际版"
    } else {
        "ZCode 国内版"
    }
}

pub fn is_sealed_bundle(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.get("format").and_then(Value::as_str) == Some(SEALED_BUNDLE_FORMAT) {
        return true;
    }
    map.get("kdf").is_some_and(Value::is_object)
        && map
            .get("cipher")
            .and_then(Value::as_object)
            .and_then(|c| c.get("algo"))
            .and_then(Value::as_str)
            == Some("aes-256-gcm")
}

pub fn is_plain_bundle(value: &Value) -> bool {
    value.get("format").and_then(Value::as_str) == Some(PLAIN_BUNDLE_FORMAT)
        && value.get("accounts").is_some_and(Value::is_array)
}

/// 解密 `zcode-switch` 导出的 `.zsb`（`zsw-accounts-bundle`）口令加密包。
pub fn open_sealed_bundle(envelope: &Value, password: &str) -> Result<Value, (i32, String)> {
    let password = password.trim();
    if password.is_empty() {
        return Err((
            400,
            "该文件为 zcode-switch 加密导出包（.zsb），请输入导出时设置的口令".to_string(),
        ));
    }
    let kdf = envelope
        .get("kdf")
        .and_then(Value::as_object)
        .ok_or_else(|| (400, ".zsb 文件缺少密钥派生参数（kdf）".to_string()))?;
    let algo = kdf.get("algo").and_then(Value::as_str).unwrap_or("");
    if !algo.is_empty() && algo != "pbkdf2-hmac-sha256" && algo != "pbkdf2-sha256" {
        return Err((400, format!("不支持的 .zsb 密钥派生算法：{algo}")));
    }
    let iters = kdf
        .get("iters")
        .or_else(|| kdf.get("iterations"))
        .and_then(Value::as_u64)
        .unwrap_or(100_000);
    if !(MIN_KDF_ITERS as u64..=MAX_KDF_ITERS as u64).contains(&iters) {
        return Err((400, ".zsb 文件密钥派生迭代次数超出安全范围".to_string()));
    }
    let salt_raw = kdf.get("salt").and_then(Value::as_str).unwrap_or("");
    let salt = B64_STD
        .decode(salt_raw.trim())
        .map_err(|_| (400, ".zsb 文件 salt 格式无效".to_string()))?;
    if !(8..=64).contains(&salt.len()) {
        return Err((400, ".zsb 文件 salt 长度无效".to_string()));
    }

    let cipher_obj = envelope
        .get("cipher")
        .and_then(Value::as_object)
        .ok_or_else(|| (400, ".zsb 文件缺少加密段（cipher）".to_string()))?;
    let cipher_algo = cipher_obj
        .get("algo")
        .or_else(|| cipher_obj.get("algorithm"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !cipher_algo.is_empty() && cipher_algo != "aes-256-gcm" {
        return Err((400, format!("不支持的 .zsb 加密算法：{cipher_algo}")));
    }
    let nonce_bytes = B64_STD
        .decode(cipher_obj.get("nonce").and_then(Value::as_str).unwrap_or("").trim())
        .map_err(|_| (400, ".zsb 文件 nonce 格式无效".to_string()))?;
    let tag_bytes = B64_STD
        .decode(cipher_obj.get("tag").and_then(Value::as_str).unwrap_or("").trim())
        .map_err(|_| (400, ".zsb 文件 tag 格式无效".to_string()))?;
    let data_raw = cipher_obj
        .get("data")
        .or_else(|| cipher_obj.get("ciphertext"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let data_bytes = B64_STD
        .decode(data_raw.trim())
        .map_err(|_| (400, ".zsb 文件密文数据格式无效".to_string()))?;
    if nonce_bytes.len() != 12 || tag_bytes.len() != 16 || data_bytes.len() > MAX_BUNDLE_DATA_BYTES
    {
        return Err((400, ".zsb 文件密文参数或体积异常".to_string()));
    }

    let mut key = [0u8; 32];
    let iterations = NonZeroU32::new(iters as u32)
        .ok_or_else(|| (400, ".zsb 迭代次数无效".to_string()))?;
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        &mut key,
    );
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| (500, "初始化 .zsb 解密器失败".to_string()))?;
    let nonce = Nonce::<U12>::try_from(nonce_bytes.as_slice())
        .map_err(|_| (400, ".zsb nonce 长度异常".to_string()))?;
    let mut combined = Vec::with_capacity(data_bytes.len() + tag_bytes.len());
    combined.extend_from_slice(&data_bytes);
    combined.extend_from_slice(&tag_bytes);
    let plain = cipher
        .decrypt(&nonce, combined.as_slice())
        .map_err(|_| (400, "口令错误或 .zsb 导出包已损坏，解密失败".to_string()))?;
    serde_json::from_slice(&plain)
        .map_err(|_| (400, ".zsb 解密后不是有效的 JSON 账号包".to_string()))
}

fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

fn candidate_homes() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    for key in ["ZCODE_SWITCH_HOME", "USERPROFILE", "HOME"] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_absolute() && !homes.iter().any(|existing| existing == &path) {
                    homes.push(path);
                }
            }
        }
    }
    homes
}

fn candidate_usernames() -> Vec<String> {
    let mut users = Vec::new();
    for key in ["USERNAME", "USER", "LOGNAME"] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !users.iter().any(|u| u == trimmed) {
                users.push(trimmed.to_string());
            }
        }
    }
    if users.is_empty() {
        users.push("unknown".to_string());
    }
    users
}

fn candidate_enc_v1_secrets() -> Vec<String> {
    let mut secrets = Vec::new();
    if let Ok(custom) = std::env::var("ZCODE_CREDENTIAL_SECRET") {
        if !custom.is_empty() {
            secrets.push(custom);
        }
    }
    let platform = node_platform();
    let homes = candidate_homes();
    let users = candidate_usernames();
    for home in &homes {
        let home_str = home.display().to_string();
        for user in &users {
            let candidate = format!("zcode-credential-fallback:{platform}:{home_str}:{user}");
            if !secrets.contains(&candidate) {
                secrets.push(candidate);
            }
        }
    }
    secrets
}

fn decrypt_enc_v1_with_secret(raw: &str, secret: &str) -> Option<String> {
    let body = raw.trim().strip_prefix(ENC_V1_PREFIX)?;
    let mut parts = body.split('.');
    let nonce_b = B64_URL.decode(parts.next()?.trim_end_matches('=')).ok()?;
    let tag_b = B64_URL.decode(parts.next()?.trim_end_matches('=')).ok()?;
    let ct_b = B64_URL.decode(parts.next()?.trim_end_matches('=')).ok()?;
    if parts.next().is_some() || nonce_b.len() != 12 || tag_b.len() != 16 {
        return None;
    }
    let digest = Sha256::digest(secret.as_bytes());
    let cipher = Aes256Gcm::new_from_slice(&digest).ok()?;
    let nonce = Nonce::<U12>::try_from(nonce_b.as_slice()).ok()?;
    let mut buf = Vec::with_capacity(ct_b.len() + tag_b.len());
    buf.extend_from_slice(&ct_b);
    buf.extend_from_slice(&tag_b);
    let plain = cipher.decrypt(&nonce, buf.as_slice()).ok()?;
    String::from_utf8(plain).ok()
}

pub fn decrypt_enc_v1(raw: &str) -> Option<String> {
    if !raw.trim().starts_with(ENC_V1_PREFIX) {
        return None;
    }
    for secret in candidate_enc_v1_secrets() {
        if let Some(plain) = decrypt_enc_v1_with_secret(raw, &secret) {
            return Some(plain);
        }
    }
    None
}

fn is_zcode_credential_key(key: &str) -> bool {
    matches!(
        key,
        "zcodejwttoken"
            | "zcodeJwtToken"
            | "zcode_jwt_token"
            | "oauth:active_provider"
            | "jwt"
            | "token"
            | "accessToken"
            | "access_token"
            | "apiKey"
            | "api_key"
            | "oauthAccessToken"
            | "oauth_access_token"
            | "oauthRefreshToken"
            | "oauth_refresh_token"
    ) || key.starts_with("oauth:bigmodel:")
        || key.starts_with("oauth:zai:")
        || (key.starts_with("account-provider:") && key.ends_with(":api-key"))
}

fn decrypt_map_in_place(map: &mut Map<String, Value>, decrypted: &mut usize, remaining: &mut usize) {
    for (key, value) in map.iter_mut() {
        if matches!(key.as_str(), "credentials" | "auth" | "secret" | "data") {
            if let Some(child) = value.as_object_mut() {
                decrypt_map_in_place(child, decrypted, remaining);
            }
            continue;
        }
        if !is_zcode_credential_key(key) {
            continue;
        }
        let Some(raw) = value.as_str() else {
            continue;
        };
        if !raw.trim().starts_with(ENC_V1_PREFIX) {
            continue;
        }
        if let Some(plain) = decrypt_enc_v1(raw) {
            *value = Value::String(plain);
            *decrypted += 1;
        } else {
            *remaining += 1;
        }
    }
}

/// 尝试使用本机 ZCode 密钥解密 JSON 对象里的 `enc:v1:` 凭据字段。
/// 返回 `(处理后的对象, 成功解密字段数, 仍未解密字段数)`。
pub fn decrypt_zcode_document(doc: &Value) -> (Value, usize, usize) {
    let mut cloned = doc.clone();
    let mut decrypted = 0;
    let mut remaining = 0;
    if let Some(map) = cloned.as_object_mut() {
        decrypt_map_in_place(map, &mut decrypted, &mut remaining);
    }
    (cloned, decrypted, remaining)
}

pub fn has_enc_v1_fields(doc: &Value) -> bool {
    let Some(map) = doc.as_object() else {
        return false;
    };
    for (key, value) in map {
        if matches!(key.as_str(), "credentials" | "auth" | "secret" | "data")
            && has_enc_v1_fields(value)
        {
            return true;
        }
        if is_zcode_credential_key(key)
            && value
                .as_str()
                .is_some_and(|raw| raw.trim().starts_with(ENC_V1_PREFIX))
        {
            return true;
        }
    }
    false
}

fn non_empty_plain(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() || raw.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("enc:")) {
        return None;
    }
    Some(raw.to_string())
}

fn creds_object(doc: &Value) -> Option<&Map<String, Value>> {
    doc.get("credentials")
        .and_then(Value::as_object)
        .or_else(|| doc.as_object())
}

fn providers_object(doc: &Value) -> Option<&Map<String, Value>> {
    doc.get("config")
        .and_then(|c| c.get("provider"))
        .and_then(Value::as_object)
        .or_else(|| doc.get("provider").and_then(Value::as_object))
}

fn family_signal(creds: Option<&Map<String, Value>>, providers: Option<&Map<String, Value>>, family: &str) -> bool {
    let oauth_prefix = format!("oauth:{family}:");
    let builtin = format!("builtin:{family}");
    if let Some(map) = creds {
        for (key, value) in map {
            if key.starts_with(&oauth_prefix) && value.as_str().is_some_and(|s| !s.trim().is_empty()) {
                return true;
            }
            if key.starts_with("account-provider:")
                && key.ends_with(":api-key")
                && key.contains(family)
                && value.as_str().is_some_and(|s| !s.trim().is_empty())
            {
                return true;
            }
        }
    }
    if let Some(map) = providers {
        for (id, entry) in map {
            if (id == &builtin || id.starts_with(&format!("{builtin}-")))
                && entry["options"]["apiKey"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return true;
            }
        }
    }
    false
}

/// 判定一份（已尽力解密的）ZCode / `zcode-switch` 账号属于国内版（`zcode`）还是国际版（`zcode-intl`）。
pub fn detect_provider(doc: &Value) -> Option<&'static str> {
    let creds = creds_object(doc);
    let providers = providers_object(doc);
    if let Some(active) = creds.and_then(|m| non_empty_plain(m.get("oauth:active_provider"))) {
        match active.as_str() {
            "bigmodel" => return Some(ZCODE_CN_PROVIDER),
            "zai" => return Some(ZCODE_INTL_PROVIDER),
            _ => {}
        }
    }
    let has_cn = family_signal(creds, providers, "bigmodel");
    let has_intl = family_signal(creds, providers, "zai");
    match (has_cn, has_intl) {
        (true, false) => Some(ZCODE_CN_PROVIDER),
        (false, true) => Some(ZCODE_INTL_PROVIDER),
        _ => None,
    }
}

fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let payload = jwt.split('.').nth(1)?.trim_end_matches('=');
    let bytes = B64_URL.decode(payload).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn jwt_user_id(jwt: &str) -> String {
    let Some(payload) = decode_jwt_payload(jwt) else {
        return String::new();
    };
    ["user_id", "userId", "sub", "id"]
        .iter()
        .find_map(|key| {
            let v = &payload[*key];
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_default()
}

fn jwt_expired(jwt: &str) -> bool {
    let Some(payload) = decode_jwt_payload(jwt) else {
        return false;
    };
    let Some(exp) = payload["exp"]
        .as_i64()
        .or_else(|| payload["exp"].as_f64().map(|v| v as i64))
    else {
        return false;
    };
    let ms = if exp > 1_000_000_000_000 {
        exp
    } else {
        exp.saturating_mul(1000)
    };
    ms > 0 && ms <= logging::now_ms()
}

fn extract_coding_key(doc: &Value, family: &str) -> Option<String> {
    let other = if family == "bigmodel" { "zai" } else { "bigmodel" };
    if let Some(map) = creds_object(doc) {
        for (key, value) in map {
            if key.starts_with("account-provider:")
                && key.ends_with(":api-key")
                && key.contains("coding-plan")
                && !(key.contains(other) && !key.contains(family))
            {
                if let Some(plain) = non_empty_plain(Some(value)) {
                    return Some(plain);
                }
            }
        }
    }
    if let Some(providers) = providers_object(doc) {
        for id in [format!("builtin:{family}-coding-plan"), format!("builtin:{family}")] {
            if let Some(plain) = providers
                .get(&id)
                .and_then(|e| e.get("options"))
                .and_then(|o| o.get("apiKey"))
                .and_then(|v| non_empty_plain(Some(v)))
            {
                return Some(plain);
            }
        }
    }
    None
}

fn extract_jwt(doc: &Value, family: &str) -> Option<String> {
    if let Some(map) = creds_object(doc) {
        for key in ["zcodejwttoken", "zcodeJwtToken", "zcode_jwt_token", "jwt", "token"] {
            if let Some(plain) = non_empty_plain(map.get(key)) {
                return Some(plain);
            }
        }
    }
    if let Some(providers) = providers_object(doc) {
        let id = format!("builtin:{family}-start-plan");
        if let Some(plain) = providers
            .get(&id)
            .and_then(|e| e.get("options"))
            .and_then(|o| o.get("apiKey"))
            .and_then(|v| non_empty_plain(Some(v)))
        {
            return Some(plain);
        }
    }
    None
}

fn extract_user_info(doc: &Value, family: &str) -> Option<Value> {
    let map = creds_object(doc)?;
    let key = format!("oauth:{family}:user_info");
    let raw = map.get(&key)?;
    if raw.is_object() {
        return Some(raw.clone());
    }
    let text = non_empty_plain(Some(raw))?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .filter(Value::is_object)
}

/// 从解开的 `zcode-accounts-bundle` 取出逐条待导入账号对象（已尝试解密本机 `enc:v1:`）。
pub fn extract_bundle_items(bundle: &Value) -> Result<Vec<Value>, String> {
    let arr = bundle
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or_else(|| "zcode-switch 导出包缺少 accounts 数组".to_string())?;
    if arr.is_empty() {
        return Err("zcode-switch 导出包里没有可导入的账号".to_string());
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let (decrypted, _, _) = decrypt_zcode_document(item);
        out.push(decrypted);
    }
    Ok(out)
}

pub fn zcode_switch_accounts_dir() -> Option<PathBuf> {
    candidate_homes()
        .into_iter()
        .map(|home| home.join(".zcode-switch").join("accounts"))
        .find(|dir| dir.is_dir())
        .or_else(|| {
            candidate_homes()
                .into_iter()
                .next()
                .map(|home| home.join(".zcode-switch").join("accounts"))
        })
}

fn valid_account_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn check_regular_file(path: &Path) -> Result<u64, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| "文件不可读".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("拒绝读取符号链接文件".to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("拒绝读取重解析点文件".to_string());
        }
    }
    if !meta.is_file() {
        return Err("目标不是普通文件".to_string());
    }
    if meta.len() == 0 || meta.len() > MAX_ACCOUNT_FILE_BYTES {
        return Err("账号文件为空或超过 256 KiB 上限".to_string());
    }
    Ok(meta.len())
}

fn read_account_json(path: &Path) -> Result<Value, String> {
    check_regular_file(path)?;
    let file = std::fs::File::open(path).map_err(|_| "无法打开账号文件".to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_ACCOUNT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取账号文件失败".to_string())?;
    if bytes.len() as u64 > MAX_ACCOUNT_FILE_BYTES {
        return Err("账号文件超过 256 KiB 上限".to_string());
    }
    serde_json::from_slice(&bytes).map_err(|_| "账号文件不是有效 JSON".to_string())
}

pub fn load_local_account(id: &str) -> Result<(Value, Option<&'static str>), (i32, String)> {
    if !valid_account_id(id) {
        return Err((400, "zcode-switch 账号标识无效".to_string()));
    }
    let dir = zcode_switch_accounts_dir()
        .filter(|d| d.is_dir())
        .ok_or_else(|| (404, "未找到本机 zcode-switch 账号目录".to_string()))?;
    let path = dir.join(format!("{id}.json"));
    let raw = read_account_json(&path).map_err(|msg| (400, msg))?;
    let (decrypted, _, _) = decrypt_zcode_document(&raw);
    let provider = detect_provider(&decrypted);
    Ok((decrypted, provider))
}

fn existing_user_ids(store: &AccountStore, provider: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    let visible = store.list_visible_accounts();
    if let Some(items) = visible.get("accounts").and_then(Value::as_array) {
        for item in items {
            if item.get("provider").and_then(Value::as_str) != Some(provider) {
                continue;
            }
            if let Some(uid) = item
                .get("userId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ids.insert(uid.to_string());
            }
        }
    }
    ids
}

/// 扫描本机 `~/.zcode-switch/accounts/*.json`，只返回不含任何密钥原文的安全摘要。
pub fn scan_local(store: &AccountStore, filter_provider: Option<&str>) -> Value {
    let Some(dir) = zcode_switch_accounts_dir() else {
        return json!({
            "available": false,
            "reason": "无法定位用户主目录，找不到 zcode-switch 的账号目录",
            "accounts": [],
        });
    };
    let path_text = dir.to_string_lossy().to_string();
    if !dir.is_dir() {
        return json!({
            "available": false,
            "path": path_text,
            "reason": "未找到本机 zcode-switch 账号目录（~/.zcode-switch/accounts）——如已导出 .zsb 或 JSON 文件，可直接切到「导入凭据 JSON」拖入导入",
            "accounts": [],
        });
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return json!({
            "available": false,
            "path": path_text,
            "reason": "无法读取 zcode-switch 账号目录",
            "accounts": [],
        });
    };

    let existing_cn = existing_user_ids(store, ZCODE_CN_PROVIDER);
    let existing_intl = existing_user_ids(store, ZCODE_INTL_PROVIDER);
    let cn_ready = providers::is_executable_provider(ZCODE_CN_PROVIDER);
    let intl_ready = providers::is_executable_provider(ZCODE_INTL_PROVIDER);

    let mut accounts = Vec::new();
    let mut other_provider_count: usize = 0;

    for entry in entries.flatten().take(MAX_LOCAL_ACCOUNTS) {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !valid_account_id(stem) {
            continue;
        }
        let raw = match read_account_json(&path) {
            Ok(v) => v,
            Err(reason) => {
                accounts.push(json!({
                    "id": stem,
                    "name": stem,
                    "provider": "",
                    "providerLabel": "",
                    "importable": false,
                    "reason": reason,
                }));
                continue;
            }
        };
        let (doc, _, remaining_encrypted) = decrypt_zcode_document(&raw);
        let detected = detect_provider(&doc);
        if let (Some(target), Some(actual)) = (filter_provider, detected) {
            if target != actual {
                other_provider_count += 1;
                continue;
            }
        }
        let target_provider = detected.or(filter_provider).unwrap_or(ZCODE_CN_PROVIDER);
        let family = if target_provider == ZCODE_INTL_PROVIDER {
            "zai"
        } else {
            "bigmodel"
        };
        let jwt = extract_jwt(&doc, family);
        let coding_key = extract_coding_key(&doc, family);
        let oauth_key = format!("oauth:{family}:access_token");
        let oauth = creds_object(&doc).and_then(|m| non_empty_plain(m.get(&oauth_key)));
        let user_info = extract_user_info(&doc, family);

        let user_id = user_info
            .as_ref()
            .and_then(|u| {
                ["id", "userId", "user_id"].iter().find_map(|k| {
                    u[k].as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| u[k].as_u64().map(|n| n.to_string()))
                })
            })
            .or_else(|| jwt.as_deref().map(jwt_user_id).filter(|s| !s.is_empty()))
            .or_else(|| oauth.as_deref().map(jwt_user_id).filter(|s| !s.is_empty()))
            .unwrap_or_default();

        let email = user_info
            .as_ref()
            .and_then(|u| {
                non_empty_plain(u.get("email"))
                    .or_else(|| non_empty_plain(u.get("rawProfile").and_then(|r| r.get("email"))))
            })
            .unwrap_or_default();

        let display_name = non_empty_plain(doc.get("name"))
            .or_else(|| {
                user_info.as_ref().and_then(|u| {
                    non_empty_plain(u.get("displayName"))
                        .or_else(|| non_empty_plain(u.get("username")))
                })
            })
            .or_else(|| (!email.is_empty()).then(|| email.clone()))
            .unwrap_or_else(|| stem.to_string());

        let has_jwt = jwt.is_some();
        let has_coding_key = coding_key.is_some();
        let has_oauth = oauth.is_some();
        let expired = jwt.as_deref().is_some_and(jwt_expired);
        let plugin_ready = if target_provider == ZCODE_INTL_PROVIDER {
            intl_ready
        } else {
            cn_ready
        };
        let already_imported = !user_id.is_empty()
            && if target_provider == ZCODE_INTL_PROVIDER {
                existing_intl.contains(&user_id)
            } else {
                existing_cn.contains(&user_id)
            };

        let reason = if !plugin_ready {
            format!("请先安装并启用「{}」插件", provider_label(target_provider))
        } else if !has_jwt && !has_coding_key && !has_oauth {
            if remaining_encrypted > 0 {
                "凭据由其他电脑加密（enc:v1），当前电脑无法解密".to_string()
            } else {
                "缺少可用的 ZCode 凭据（未找到编码密钥、套餐 JWT 或 OAuth 令牌）".to_string()
            }
        } else {
            String::new()
        };
        let importable = reason.is_empty();

        accounts.push(json!({
            "id": stem,
            "name": display_name,
            "provider": target_provider,
            "providerLabel": provider_label(target_provider),
            "userId": user_id,
            "email": email,
            "hasJwt": has_jwt,
            "hasCodingKey": has_coding_key,
            "hasOauth": has_oauth,
            "jwtExpired": expired,
            "alreadyImported": already_imported,
            "importable": importable,
            "reason": reason,
        }));
    }

    accounts.sort_by(|a, b| {
        let rank = |v: &Value| {
            let importable = v["importable"].as_bool().unwrap_or(false);
            let exists = v["alreadyImported"].as_bool().unwrap_or(false);
            (
                if importable { 0 } else { 1 },
                if exists { 1 } else { 0 },
                v["name"].as_str().unwrap_or("").to_lowercase(),
            )
        };
        rank(a).cmp(&rank(b))
    });

    json!({
        "available": true,
        "path": path_text,
        "total": accounts.len(),
        "otherProviderCount": other_provider_count,
        "accounts": accounts,
    })
}
