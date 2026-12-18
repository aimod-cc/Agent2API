//! 只读识别本机官方 Antigravity 客户端（Antigravity 桌面端 / CLI、Antigravity IDE）
//! 当前正在登录的账号，并与账号库中的 Antigravity 记录做内存比对。
//! 绝不联网、绝不写入本机客户端、绝不向前端透出任何原始令牌。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use zeroize::Zeroize;

use super::profile;
use crate::server::core::account_store::antigravity_accounts::AntigravityMatchCandidate;
use crate::server::core::account_store::AccountStore;

const LEGACY_KEYRING_TARGET: &str = "gemini:antigravity";
const UNIFIED_KEYRING_TARGET: &str = "gemini:antigravity-unified";
const UNIFIED_SESSION_FLAG: &str = "antigravity-unified-session";
const LEGACY_CLI_TOKEN_REL: &str = "antigravity-cli/antigravity-oauth-token";
const UNIFIED_CLI_TOKEN_REL: &str = "antigravity-cli/antigravity-oauth-token-unified";
const LEGACY_STANDALONE_TOKEN_FILE: &str = "jetski-standalone-oauth-token";
const UNIFIED_STANDALONE_TOKEN_FILE: &str = "jetski-standalone-oauth-token-unified";
const MAX_STATE_DB_BYTES: u64 = 128 * 1024 * 1024;
const MAX_STATE_VALUE_BYTES: usize = 256 * 1024;
const MAX_TOKEN_FILE_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LocalIdentity {
    refresh_token: String,
    email: String,
}

impl LocalIdentity {
    fn is_empty(&self) -> bool {
        self.refresh_token.is_empty() && self.email.is_empty()
    }
}

impl Drop for LocalIdentity {
    fn drop(&mut self) {
        self.refresh_token.zeroize();
        self.email.zeroize();
    }
}

/// 扫描当前主机 Antigravity 客户端当前登录账号，返回 `account_id -> 客户端显示名列表`。
pub(crate) fn detect_active_accounts(store: &AccountStore) -> HashMap<String, Vec<String>> {
    let detected = scan_local_identities();
    if detected.is_empty() {
        return HashMap::new();
    }
    let candidates = store.antigravity_match_candidates();
    match_identities(&detected, &candidates)
}

/// 只读扫描本机 Antigravity 客户端当前登录邮箱（绝不暴露原始令牌），供远端模式桌面壳识别本机当前账号。
pub fn detect_active_emails() -> Vec<(String, String)> {
    scan_local_identities()
        .into_iter()
        .filter(|(_, identity)| !identity.email.is_empty())
        .map(|(label, identity)| (label.to_string(), identity.email.clone()))
        .collect()
}

fn scan_local_identities() -> Vec<(&'static str, LocalIdentity)> {
    let mut detected: Vec<(&'static str, LocalIdentity)> = Vec::new();
    if let Some(identity) = read_classic_or_cli_identity() {
        let label = if cfg!(target_os = "linux") {
            "Antigravity CLI (agy)"
        } else {
            "Antigravity"
        };
        detected.push((label, identity));
    }
    if let Some(identity) = read_ide_identity() {
        detected.push(("Antigravity IDE", identity));
    }
    detected
}

fn match_identities(
    detected: &[(&'static str, LocalIdentity)],
    candidates: &[AntigravityMatchCandidate],
) -> HashMap<String, Vec<String>> {
    let mut active: HashMap<String, Vec<String>> = HashMap::new();
    for (client_label, identity) in detected {
        let matched = find_matching_account(identity, candidates);
        if let Some(account_id) = matched {
            let labels = active.entry(account_id.to_string()).or_default();
            if !labels.iter().any(|existing| existing == client_label) {
                labels.push((*client_label).to_string());
            }
        }
    }
    active
}

fn find_matching_account<'a>(
    identity: &LocalIdentity,
    candidates: &'a [AntigravityMatchCandidate],
) -> Option<&'a str> {
    if !identity.refresh_token.is_empty() {
        if let Some(hit) = candidates
            .iter()
            .filter(|c| c.enabled)
            .find(|c| c.refresh_tokens.iter().any(|rt| rt == &identity.refresh_token))
            .or_else(|| {
                candidates
                    .iter()
                    .find(|c| c.refresh_tokens.iter().any(|rt| rt == &identity.refresh_token))
            })
        {
            return Some(hit.id.as_str());
        }
    }
    if !identity.email.is_empty() {
        let target_email = identity.email.to_ascii_lowercase();
        if let Some(hit) = candidates
            .iter()
            .filter(|c| c.enabled)
            .find(|c| c.emails.iter().any(|e| e == &target_email))
            .or_else(|| {
                candidates
                    .iter()
                    .find(|c| c.emails.iter().any(|e| e == &target_email))
            })
        {
            return Some(hit.id.as_str());
        }
    }
    None
}

fn is_unified_session_active(gemini_dir: &Path) -> bool {
    std::fs::metadata(gemini_dir.join(UNIFIED_SESSION_FLAG)).is_ok()
}

fn read_token_file_identity(path: &Path) -> Option<LocalIdentity> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_TOKEN_FILE_BYTES {
        return None;
    }
    let mut raw = std::fs::read_to_string(path).ok()?;
    let snap = profile::parse_native_token_text(&raw);
    raw.zeroize();
    let snap = snap?;
    let identity = LocalIdentity {
        refresh_token: snap.refresh_token,
        email: snap.email.to_ascii_lowercase(),
    };
    (!identity.is_empty()).then_some(identity)
}

fn read_file_slot_identity(gemini_dir: &Path, unified: bool) -> Option<LocalIdentity> {
    let candidates = if unified {
        [UNIFIED_CLI_TOKEN_REL, UNIFIED_STANDALONE_TOKEN_FILE]
    } else {
        [LEGACY_CLI_TOKEN_REL, LEGACY_STANDALONE_TOKEN_FILE]
    };
    for rel in candidates {
        if let Some(identity) = read_token_file_identity(&gemini_dir.join(rel)) {
            return Some(identity);
        }
    }
    None
}

fn read_classic_or_cli_identity() -> Option<LocalIdentity> {
    let gemini_dir = home_dir().map(|home| home.join(".gemini"));
    let unified = gemini_dir.as_deref().is_some_and(is_unified_session_active);
    let keyring_target = if unified {
        UNIFIED_KEYRING_TARGET
    } else {
        LEGACY_KEYRING_TARGET
    };
    if let Ok(Some(cred)) = super::super::desktop_launch::windows::read_credential(keyring_target) {
        if let Some(identity) = parse_keyring_bytes(&cred.bytes) {
            return Some(identity);
        }
    }
    let gemini_dir = gemini_dir?;
    read_file_slot_identity(&gemini_dir, unified)
}

fn parse_keyring_bytes(bytes: &[u8]) -> Option<LocalIdentity> {
    if bytes.is_empty() {
        return None;
    }
    let mut text = decode_credential_text(bytes)?;
    let snap = profile::parse_native_token_text(&text);
    text.zeroize();
    let snap = snap?;
    let identity = LocalIdentity {
        refresh_token: snap.refresh_token,
        email: snap.email.to_ascii_lowercase(),
    };
    (!identity.is_empty()).then_some(identity)
}

fn decode_credential_text(bytes: &[u8]) -> Option<String> {
    if !bytes.contains(&0) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return Some(text.to_string());
        }
    }
    if bytes.len() % 2 == 0 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if let Ok(text) = String::from_utf16(&units) {
            return Some(text.trim_end_matches('\0').to_string());
        }
    }
    String::from_utf8(bytes.to_vec()).ok()
}

fn read_ide_identity() -> Option<LocalIdentity> {
    let db_path = find_latest_ide_state_db()?;
    read_ide_identity_from_db(&db_path)
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

fn find_latest_ide_state_db() -> Option<PathBuf> {
    let app_data = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| home_dir().map(|h| h.join(".config")))?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir_name in ["Antigravity IDE", "antigravity-ide", "antigravity_ide"] {
        let candidate = app_data
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_STATE_DB_BYTES {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(prev, _)| modified > *prev) {
            best = Some((modified, candidate));
        }
    }
    best.map(|(_, path)| path)
}

fn read_ide_identity_from_db(path: &Path) -> Option<LocalIdentity> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = db.busy_timeout(Duration::from_millis(200));
    let mut stmt = db
        .prepare(
            "SELECT key, value FROM ItemTable WHERE key IN (\
             'antigravityUnifiedStateSync.oauthToken',\
             'antigravityUnifiedStateSync.userStatus',\
             'antigravityAuthStatus')",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |row| {
            let key: String = row.get(0)?;
            let value: Option<String> = row.get(1)?;
            Ok((key, value))
        })
        .ok()?;

    let mut oauth_raw: Option<String> = None;
    let mut status_raw: Option<String> = None;
    let mut auth_json: Option<String> = None;
    for row in rows.flatten() {
        let (key, Some(val)) = row else {
            continue;
        };
        if val.len() > MAX_STATE_VALUE_BYTES {
            continue;
        }
        match key.as_str() {
            "antigravityUnifiedStateSync.oauthToken" => oauth_raw = Some(val),
            "antigravityUnifiedStateSync.userStatus" => status_raw = Some(val),
            "antigravityAuthStatus" => auth_json = Some(val),
            _ => {}
        }
    }
    let identity = parse_ide_state_rows(
        oauth_raw.as_deref(),
        status_raw.as_deref(),
        auth_json.as_deref(),
    );
    if let Some(mut raw) = oauth_raw {
        raw.zeroize();
    }
    if let Some(mut raw) = status_raw {
        raw.zeroize();
    }
    if let Some(mut raw) = auth_json {
        raw.zeroize();
    }
    identity
}

fn parse_ide_state_rows(
    oauth_raw: Option<&str>,
    status_raw: Option<&str>,
    auth_json: Option<&str>,
) -> Option<LocalIdentity> {
    let mut identity = LocalIdentity::default();

    if let Some(raw) = oauth_raw {
        if let Some(mut payload) = extract_sync_entry(raw, "oauthTokenInfoSentinelKey") {
            let (refresh, id_token) = parse_oauth_token_proto(&payload);
            payload.zeroize();
            if !refresh.is_empty() {
                identity.refresh_token = refresh;
            }
            if identity.email.is_empty() && !id_token.is_empty() {
                if let Some(email) = profile::jwt_email(&id_token) {
                    identity.email = email.to_ascii_lowercase();
                }
            }
        }
    }

    if identity.email.is_empty() {
        if let Some(raw) = status_raw {
            if let Some(payload) = extract_sync_entry(raw, "userStatusSentinelKey") {
                if let Some(email) = parse_user_status_email(&payload) {
                    identity.email = email.to_ascii_lowercase();
                }
            }
        }
    }

    if identity.email.is_empty() {
        if let Some(raw) = auth_json {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                if let Some(email) = parsed["email"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| valid_email(s))
                {
                    identity.email = email.to_ascii_lowercase();
                }
            }
        }
    }

    (!identity.is_empty()).then_some(identity)
}

fn valid_email(value: &str) -> bool {
    value.len() <= 480
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
        && value
            .split_once('@')
            .is_some_and(|(l, r)| !l.is_empty() && !r.is_empty() && !r.contains('@'))
}

fn read_varint(bytes: &[u8], offset: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    for shift in (0..=63).step_by(7) {
        let byte = *bytes.get(*offset)?;
        *offset += 1;
        if shift == 63 && byte > 1 {
            return None;
        }
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
    }
    None
}

fn read_proto_field<'a>(bytes: &'a [u8], offset: &mut usize) -> Option<(u32, u8, &'a [u8])> {
    let tag = read_varint(bytes, offset)?;
    let wire = (tag & 7) as u8;
    let field_no = (tag >> 3) as u32;
    if field_no == 0 {
        return None;
    }
    let content = match wire {
        0 => {
            let start = *offset;
            read_varint(bytes, offset)?;
            bytes.get(start..*offset)?
        }
        1 => {
            let start = *offset;
            *offset = start.checked_add(8)?;
            bytes.get(start..*offset)?
        }
        2 => {
            let len = usize::try_from(read_varint(bytes, offset)?).ok()?;
            let start = *offset;
            *offset = start.checked_add(len)?;
            bytes.get(start..*offset)?
        }
        5 => {
            let start = *offset;
            *offset = start.checked_add(4)?;
            bytes.get(start..*offset)?
        }
        _ => return None,
    };
    Some((field_no, wire, content))
}

/// 从 Antigravity IDE 的 `UnifiedStateSync` base64 protobuf 容器中解出指定 sentinel key 的内层字节。
fn extract_sync_entry(encoded: &str, target_key: &str) -> Option<Vec<u8>> {
    let outer = STANDARD.decode(encoded.trim()).ok()?;
    let mut offset = 0;
    while offset < outer.len() {
        let (field_no, wire, content) = read_proto_field(&outer, &mut offset)?;
        if field_no != 1 || wire != 2 {
            continue;
        }
        let mut entry_off = 0;
        let mut key_name: Option<&str> = None;
        let mut val_wrapper: Option<&[u8]> = None;
        while entry_off < content.len() {
            let (id, w, data) = read_proto_field(content, &mut entry_off)?;
            match (id, w) {
                (1, 2) => key_name = std::str::from_utf8(data).ok(),
                (2, 2) => val_wrapper = Some(data),
                _ => {}
            }
        }
        if key_name == Some(target_key) {
            let wrapper = val_wrapper?;
            let mut wrap_off = 0;
            while wrap_off < wrapper.len() {
                let (id, w, data) = read_proto_field(wrapper, &mut wrap_off)?;
                if id == 1 && w == 2 {
                    let b64 = std::str::from_utf8(data).ok()?;
                    return STANDARD.decode(b64.trim()).ok();
                }
            }
        }
    }
    None
}

fn parse_oauth_token_proto(bytes: &[u8]) -> (String, String) {
    let mut offset = 0;
    let mut refresh = String::new();
    let mut id_token = String::new();
    while offset < bytes.len() {
        let Some((field_no, wire, content)) = read_proto_field(bytes, &mut offset) else {
            break;
        };
        if wire != 2 {
            continue;
        }
        if field_no == 3 && refresh.is_empty() {
            if let Ok(s) = std::str::from_utf8(content) {
                refresh = s.trim().to_string();
            }
        } else if field_no == 5 && id_token.is_empty() {
            if let Ok(s) = std::str::from_utf8(content) {
                id_token = s.trim().to_string();
            }
        }
    }
    (refresh, id_token)
}

fn parse_user_status_email(bytes: &[u8]) -> Option<String> {
    let mut offset = 0;
    while offset < bytes.len() {
        let (field_no, wire, content) = read_proto_field(bytes, &mut offset)?;
        if wire == 2 && matches!(field_no, 3 | 7) {
            if let Ok(text) = std::str::from_utf8(content) {
                let trimmed = text.trim();
                if valid_email(trimmed) {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn proto_varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            out.push((v as u8 & 0x7f) | if v > 0x7f { 0x80 } else { 0 });
            v >>= 7;
            if v == 0 {
                break;
            }
        }
        out
    }

    fn proto_bytes(field: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = proto_varint(((field << 3) | 2) as u64);
        out.extend(proto_varint(payload.len() as u64));
        out.extend(payload);
        out
    }

    fn sync_container(key: &str, payload: &[u8]) -> String {
        let row = proto_bytes(1, STANDARD.encode(payload).as_bytes());
        let entry = [proto_bytes(1, key.as_bytes()), proto_bytes(2, &row)].concat();
        STANDARD.encode(proto_bytes(1, &entry))
    }

    #[test]
    fn parses_keyring_json_go_base64_and_utf16le() {
        let raw_json = json!({
            "token": { "access_token": "ya29.a", "refresh_token": "1//refresh-abc" },
            "id_token_email": "Alice@Example.com"
        })
        .to_string();

        let id1 = parse_keyring_bytes(raw_json.as_bytes()).expect("plain json");
        assert_eq!(id1.refresh_token, "1//refresh-abc");
        assert_eq!(id1.email, "alice@example.com");

        let b64 = format!("go-keyring-base64:{}", STANDARD.encode(raw_json.as_bytes()));
        let id2 = parse_keyring_bytes(b64.as_bytes()).expect("go-keyring-base64");
        assert_eq!(id2.refresh_token, "1//refresh-abc");
        assert_eq!(id2.email, "alice@example.com");

        let utf16: Vec<u8> = raw_json
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let id3 = parse_keyring_bytes(&utf16).expect("utf16le");
        assert_eq!(id3.refresh_token, "1//refresh-abc");
        assert_eq!(id3.email, "alice@example.com");
    }

    #[test]
    fn parses_ide_unified_state_sync_protobuf() {
        let token_proto = [
            proto_bytes(1, b"ya29.access"),
            proto_bytes(2, b"Bearer"),
            proto_bytes(3, b"1//ide-refresh"),
        ]
        .concat();
        let status_proto = [
            proto_bytes(3, b"bob@example.com"),
            proto_bytes(7, b"bob@example.com"),
        ]
        .concat();
        let oauth_b64 = sync_container("oauthTokenInfoSentinelKey", &token_proto);
        let status_b64 = sync_container("userStatusSentinelKey", &status_proto);

        let id = parse_ide_state_rows(Some(&oauth_b64), Some(&status_b64), None).expect("ide");
        assert_eq!(id.refresh_token, "1//ide-refresh");
        assert_eq!(id.email, "bob@example.com");
    }

    #[test]
    fn matches_by_refresh_token_first_then_email() {
        let candidates = vec![
            AntigravityMatchCandidate {
                id: "acc-1".into(),
                enabled: true,
                refresh_tokens: vec!["1//rt-1".into()],
                emails: vec!["alice@example.com".into()],
            },
            AntigravityMatchCandidate {
                id: "acc-2".into(),
                enabled: true,
                refresh_tokens: vec!["1//rt-2".into()],
                emails: vec!["bob@example.com".into()],
            },
        ];
        let detected = vec![
            (
                "Antigravity",
                LocalIdentity {
                    refresh_token: "1//rt-1".into(),
                    email: String::new(),
                },
            ),
            (
                "Antigravity IDE",
                LocalIdentity {
                    refresh_token: "1//rotated-new-rt".into(),
                    email: "bob@example.com".into(),
                },
            ),
        ];
        let matched = match_identities(&detected, &candidates);
        assert_eq!(matched.get("acc-1"), Some(&vec!["Antigravity".to_string()]));
        assert_eq!(
            matched.get("acc-2"),
            Some(&vec!["Antigravity IDE".to_string()])
        );
    }

    #[test]
    fn selects_unified_or_legacy_file_slot_by_session_flag() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let gemini = dir.path();
        let cli_dir = gemini.join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).expect("mkdir cli");
        std::fs::write(
            cli_dir.join("antigravity-oauth-token"),
            json!({
                "token": { "access_token": "ya29.old", "refresh_token": "1//legacy-rt" },
                "id_token_email": "legacy@example.com"
            })
            .to_string(),
        )
        .expect("write legacy");

        // 无统一会话标记时走旧槽
        assert!(!is_unified_session_active(gemini));
        let legacy = read_file_slot_identity(gemini, false).expect("legacy slot");
        assert_eq!(legacy.email, "legacy@example.com");
        assert_eq!(legacy.refresh_token, "1//legacy-rt");

        // 存在统一会话标记但统一槽为空时，不得回退到旧槽
        std::fs::write(gemini.join(UNIFIED_SESSION_FLAG), b"").expect("write flag");
        assert!(is_unified_session_active(gemini));
        assert!(read_file_slot_identity(gemini, true).is_none());

        // 统一槽有凭据时，精确读取统一槽
        std::fs::write(
            cli_dir.join("antigravity-oauth-token-unified"),
            json!({
                "token": { "access_token": "ya29.uni", "refresh_token": "1//unified-rt" },
                "unified": true,
                "id_token_email": "unified@example.com"
            })
            .to_string(),
        )
        .expect("write unified");
        let unified = read_file_slot_identity(gemini, true).expect("unified slot");
        assert_eq!(unified.email, "unified@example.com");
        assert_eq!(unified.refresh_token, "1//unified-rt");
    }
}
