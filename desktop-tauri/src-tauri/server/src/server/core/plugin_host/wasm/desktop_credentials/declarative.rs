//! 通用声明式本机客户端凭据只读源（`desktop.credentials.declarative.v1`）。
//! 插件仅能声明受限系统根目录下的相对路径、JSON 字段投影路径、只读 SQLite 键或系统凭据库目标；
//! 严禁任意路径逃逸、符号链接、敏感目录与未声明字段透传。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use agent2api_provider_protocol as proto;
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::{absolute_env, app_data, database, home, invalid, object, regular};

pub const CAPABILITY: &str = "desktop.credentials.declarative.v1";

const MAX_SOURCES: usize = 8;
const MAX_FIELDS: usize = 32;
const MAX_SQL_KEYS: usize = 32;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_VALUE_BYTES: usize = 256 * 1024;
const MAX_KEYRING_BYTES: usize = 64 * 1024;
const MAX_GLOB_SCAN: usize = 2048;

const BLOCKED_FIRST_SEGMENTS: &[&str] = &[
    "microsoft",
    "windows",
    "programs",
    "temp",
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".kube",
    ".docker",
    ".npmrc",
    ".netrc",
    ".git-credentials",
    ".agent2api",
    "google",
    "mozilla",
    "brave",
    "edge",
    "chromium",
    "apple",
    "keychains",
];

const BLOCKED_KEYRING_PREFIXES: &[&str] = &[
    "windowslive",
    "microsoftaccount",
    "legacygeneric:target=git:",
    "git:",
    "agent2api",
    "gh:",
    "github:",
    "aws:",
    "azure:",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub version: u32,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub remote_snapshot: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: String,
    #[serde(default)]
    pub platforms: Vec<String>,
    pub storage: ReadStorage,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    Home,
    AppData,
    LocalAppData,
    XdgDataHome,
    XdgConfigHome,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub root: Root,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileGlob {
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadStorage {
    JsonFile {
        location: Location,
        #[serde(default)]
        file_glob: Option<FileGlob>,
        fields: Vec<String>,
    },
    Sqlite {
        location: Location,
        table: String,
        key_column: String,
        value_column: String,
        keys: Vec<String>,
    },
    Keyring {
        target: String,
        #[serde(default)]
        username: Option<String>,
    },
}

pub(crate) fn contract() -> Value {
    json!({
        "capability": CAPABILITY,
        "version": 1,
        "manifestField": "desktop_credentials",
        "method": "desktop.credentials.read",
        "roots": ["home", "app_data", "local_app_data", "xdg_data_home", "xdg_config_home"],
        "storageKinds": ["json_file", "sqlite", "keyring"],
        "limits": {
            "maxSources": MAX_SOURCES,
            "maxFields": MAX_FIELDS,
            "maxSqlKeys": MAX_SQL_KEYS,
            "maxFileBytes": MAX_FILE_BYTES,
            "maxKeyringBytes": MAX_KEYRING_BYTES,
            "maxGlobScan": MAX_GLOB_SCAN
        },
        "readOnly": true,
        "symlinksBlocked": true,
        "remoteSnapshotField": "remote_snapshot"
    })
}

fn valid_source_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !matches!(id, "__proto__" | "prototype" | "constructor")
}

fn valid_sql_ident(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn valid_field_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 256 || path.chars().any(char::is_control) {
        return false;
    }
    path.split('.').all(|segment| {
        !segment.is_empty()
            && segment.len() <= 128
            && segment.trim() == segment
            && !matches!(segment, "__proto__" | "prototype" | "constructor")
    })
}

fn valid_glob_part(part: &str) -> bool {
    part.len() <= 64
        && !part.contains(['/', '\\', '\0', '*', '?'])
        && !part.contains("..")
        && !part.chars().any(char::is_control)
}

fn valid_relative_location(location: &Location) -> Result<(), String> {
    let path = &location.path;
    if path.is_empty()
        || path.len() > 1024
        || path.contains(['\\', ':', '\0', '<', '>', '"', '|', '?', '*'])
        || path.chars().any(char::is_control)
    {
        return Err("本机凭据声明路径包含非法字符或过长".into());
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 {
        return Err("本机凭据声明路径至少需要两级相对目录".into());
    }
    for part in &parts {
        let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if part.is_empty()
            || *part == "."
            || *part == ".."
            || part.ends_with(['.', ' '])
            || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((base.starts_with("COM") || base.starts_with("LPT"))
                && base.len() == 4
                && matches!(base.as_bytes()[3], b'1'..=b'9'))
        {
            return Err("本机凭据声明路径包含不安全的路径段".into());
        }
    }
    let first = parts[0].to_ascii_lowercase();
    if BLOCKED_FIRST_SEGMENTS.contains(&first.as_str()) {
        return Err("本机凭据声明路径命中敏感系统或浏览器目录黑名单".into());
    }
    Ok(())
}

impl Declaration {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.sources.is_empty() || self.sources.len() > MAX_SOURCES {
            return Err(format!("声明式本机凭据版本无效或来源数量超出 1–{MAX_SOURCES}"));
        }
        let mut ids = HashSet::new();
        for source in &self.sources {
            if !valid_source_id(&source.id) || !ids.insert(source.id.as_str()) {
                return Err("声明式本机凭据来源标识无效或重复".into());
            }
            if source
                .platforms
                .iter()
                .any(|p| !matches!(p.as_str(), "windows" | "macos" | "linux"))
            {
                return Err("声明式本机凭据平台值仅支持 windows / macos / linux".into());
            }
            match &source.storage {
                ReadStorage::JsonFile {
                    location,
                    file_glob,
                    fields,
                } => {
                    valid_relative_location(location)?;
                    if let Some(glob) = file_glob {
                        if (glob.prefix.is_empty() && glob.suffix.is_empty())
                            || !valid_glob_part(&glob.prefix)
                            || !valid_glob_part(&glob.suffix)
                        {
                            return Err("声明式本机凭据 file_glob 前后缀无效".into());
                        }
                    }
                    if fields.is_empty() || fields.len() > MAX_FIELDS {
                        return Err(format!("声明式本机凭据 JSON fields 数量必须在 1–{MAX_FIELDS} 之间"));
                    }
                    if fields.iter().any(|field| !valid_field_path(field)) {
                        return Err("声明式本机凭据 JSON field 路径无效".into());
                    }
                }
                ReadStorage::Sqlite {
                    location,
                    table,
                    key_column,
                    value_column,
                    keys,
                } => {
                    valid_relative_location(location)?;
                    if !valid_sql_ident(table)
                        || !valid_sql_ident(key_column)
                        || !valid_sql_ident(value_column)
                    {
                        return Err("声明式本机凭据 SQLite 表名或列名必须是安全标识符".into());
                    }
                    if keys.is_empty()
                        || keys.len() > MAX_SQL_KEYS
                        || keys.iter().any(|key| {
                            key.is_empty() || key.len() > 256 || key.chars().any(char::is_control)
                        })
                    {
                        return Err(format!("声明式本机凭据 SQLite keys 数量必须在 1–{MAX_SQL_KEYS} 且无控制字符"));
                    }
                }
                ReadStorage::Keyring { target, username } => {
                    if target.trim().is_empty()
                        || target.len() > 128
                        || target.chars().any(char::is_control)
                    {
                        return Err("声明式本机凭据 Keyring 目标无效".into());
                    }
                    let lower = target.to_ascii_lowercase();
                    if BLOCKED_KEYRING_PREFIXES
                        .iter()
                        .any(|prefix| lower.starts_with(prefix))
                    {
                        return Err("声明式本机凭据 Keyring 目标命中系统敏感前缀黑名单".into());
                    }
                    if let Some(user) = username {
                        if user.is_empty() || user.len() > 128 || user.chars().any(char::is_control)
                        {
                            return Err("声明式本机凭据 Keyring 用户名无效".into());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn current_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn resolve_root(root: Root) -> Result<PathBuf, proto::WireError> {
    match root {
        Root::Home => home(),
        Root::AppData => app_data(),
        Root::LocalAppData => {
            #[cfg(windows)]
            {
                absolute_env("LOCALAPPDATA")
                    .or_else(|| home().ok().map(|p| p.join("AppData/Local")))
                    .ok_or_else(invalid)
            }
            #[cfg(target_os = "macos")]
            {
                Ok(home()?.join("Library/Application Support"))
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                absolute_env("XDG_DATA_HOME")
                    .or_else(|| home().ok().map(|p| p.join(".local/share")))
                    .ok_or_else(invalid)
            }
        }
        Root::XdgDataHome => absolute_env("XDG_DATA_HOME")
            .or_else(|| home().ok().map(|p| p.join(".local/share")))
            .ok_or_else(invalid),
        Root::XdgConfigHome => absolute_env("XDG_CONFIG_HOME")
            .or_else(|| home().ok().map(|p| p.join(".config")))
            .ok_or_else(invalid),
    }
}

fn resolve_location(location: &Location) -> Result<PathBuf, proto::WireError> {
    valid_relative_location(location).map_err(|_| invalid())?;
    let mut path = resolve_root(location.root)?;
    for segment in location.path.split('/') {
        path.push(segment);
    }
    Ok(path)
}

fn pick_glob_file(dir: &Path, glob: &FileGlob) -> Result<PathBuf, proto::WireError> {
    let meta = std::fs::symlink_metadata(dir).map_err(|_| invalid())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(invalid());
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|_| invalid())?
        .take(MAX_GLOB_SCAN + 1)
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|_| invalid())?;
    if entries.len() > MAX_GLOB_SCAN {
        return Err(invalid());
    }
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                name.starts_with(&glob.prefix)
                    && name.ends_with(&glob.suffix)
                    && name.len() >= glob.prefix.len() + glob.suffix.len()
            })
        })
        .collect();
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    for path in files {
        if regular(&path).is_ok() {
            return Ok(path);
        }
    }
    Err(invalid())
}

fn project_dotted_fields(root: &Value, fields: &[String]) -> Value {
    let mut result = Map::new();
    'fields: for field in fields {
        let segments: Vec<&str> = field.split('.').collect();
        let mut cursor = root;
        let mut found = true;
        for segment in &segments {
            match cursor.get(*segment) {
                Some(next) => cursor = next,
                None => {
                    found = false;
                    break;
                }
            }
        }
        if !found {
            continue;
        }
        let mut target = &mut result;
        for segment in &segments[..segments.len() - 1] {
            let entry = target
                .entry((*segment).to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            let Value::Object(map) = entry else {
                continue 'fields;
            };
            target = map;
        }
        if let Some(last) = segments.last() {
            target.insert((*last).to_string(), cursor.clone());
        }
    }
    Value::Object(result)
}

fn read_source_at(storage: &ReadStorage, resolved_root: Option<&Path>) -> Result<(String, Value), proto::WireError> {
    match storage {
        ReadStorage::JsonFile {
            location,
            file_glob,
            fields,
        } => {
            let base = match resolved_root {
                Some(root) => {
                    let mut p = root.to_path_buf();
                    for seg in location.path.split('/') {
                        p.push(seg);
                    }
                    p
                }
                None => resolve_location(location)?,
            };
            let path = match file_glob {
                Some(glob) => pick_glob_file(&base, glob)?,
                None => base,
            };
            let value = object(&path, MAX_FILE_BYTES)?;
            let projected = project_dotted_fields(&value, fields);
            if projected.as_object().is_none_or(|map| map.is_empty()) {
                return Err(invalid());
            }
            Ok((path.to_string_lossy().to_string(), projected))
        }
        ReadStorage::Sqlite {
            location,
            table,
            key_column,
            value_column,
            keys,
        } => {
            let path = match resolved_root {
                Some(root) => {
                    let mut p = root.to_path_buf();
                    for seg in location.path.split('/') {
                        p.push(seg);
                    }
                    p
                }
                None => resolve_location(location)?,
            };
            let db = database(&path)?;
            let sql = format!("SELECT \"{value_column}\" FROM \"{table}\" WHERE \"{key_column}\" = ?1");
            let mut stmt = db.prepare(&sql).map_err(|_| invalid())?;
            let mut out = Map::new();
            for key in keys {
                let row: Option<rusqlite::types::Value> = stmt
                    .query_row([key.as_str()], |row| row.get(0))
                    .optional()
                    .map_err(|_| invalid())?;
                if let Some(value) = row {
                    let json_val = match value {
                        rusqlite::types::Value::Text(s) if s.len() <= MAX_VALUE_BYTES => {
                            Value::String(s)
                        }
                        rusqlite::types::Value::Blob(b) if b.len() <= MAX_VALUE_BYTES => {
                            json!({ "base64": STANDARD.encode(b) })
                        }
                        rusqlite::types::Value::Integer(n) => json!(n),
                        rusqlite::types::Value::Real(f) => json!(f),
                        _ => continue,
                    };
                    out.insert(key.clone(), json_val);
                }
            }
            if out.is_empty() {
                return Err(invalid());
            }
            Ok((path.to_string_lossy().to_string(), Value::Object(out)))
        }
        ReadStorage::Keyring { target, username } => {
            let Some(cred) = super::super::desktop_launch::windows::read_credential(target)
                .map_err(|_| invalid())?
            else {
                return Err(invalid());
            };
            if let Some(expected) = username {
                if cred.username != *expected {
                    return Err(invalid());
                }
            }
            if cred.bytes.is_empty() || cred.bytes.len() > MAX_KEYRING_BYTES {
                return Err(invalid());
            }
            let data = match std::str::from_utf8(&cred.bytes) {
                Ok(text) => json!({ "username": cred.username, "value": text }),
                Err(_) => json!({ "username": cred.username, "base64": STANDARD.encode(&cred.bytes) }),
            };
            Ok((format!("keyring:{target}"), data))
        }
    }
}

pub(super) fn read_declaration(
    declaration: &Declaration,
    source_id: Option<&str>,
) -> Result<Value, proto::WireError> {
    let platform = current_platform();
    let mut last_err = invalid();
    let mut matched = false;
    for source in &declaration.sources {
        if let Some(wanted) = source_id {
            if source.id != wanted {
                continue;
            }
        }
        if !source.platforms.is_empty() && !source.platforms.iter().any(|p| p == platform) {
            continue;
        }
        matched = true;
        match read_source_at(&source.storage, None) {
            Ok((origin_key, data)) => {
                let content = serde_json::to_string(&data).map_err(|_| invalid())?;
                if content.len() > MAX_VALUE_BYTES {
                    return Err(invalid());
                }
                let src_digest = format!("{:x}", Sha256::digest(origin_key.as_bytes()));
                let rev_digest = format!("{:x}", Sha256::digest(content.as_bytes()));
                return Ok(json!({
                    "source": source.id,
                    "sourceId": src_digest,
                    "sourceRevision": rev_digest,
                    "data": data,
                    "content": content
                }));
            }
            Err(err) => last_err = err,
        }
    }
    if !matched {
        return Err(proto::WireError::with_code(
            "未找到适用于当前平台的声明式本机凭据来源",
            "desktop_credentials_unavailable",
        ));
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_safe_declaration_and_blocks_sensitive_paths() {
        let valid: Declaration = serde_json::from_value(json!({
            "version": 1,
            "remote_snapshot": true,
            "sources": [
                {
                    "id": "main-json",
                    "storage": {
                        "kind": "json_file",
                        "location": { "root": "home", "path": ".mytool/auth" },
                        "file_glob": { "prefix": "session-", "suffix": ".json" },
                        "fields": ["auth.accessToken", "account.email"]
                    }
                },
                {
                    "id": "main-db",
                    "storage": {
                        "kind": "sqlite",
                        "location": { "root": "app_data", "path": "mytool/state.sqlite" },
                        "table": "kv_store",
                        "key_column": "k",
                        "value_column": "v",
                        "keys": ["token"]
                    }
                },
                {
                    "id": "main-keyring",
                    "platforms": ["windows"],
                    "storage": {
                        "kind": "keyring",
                        "target": "mytool:oauth",
                        "username": "default"
                    }
                }
            ]
        }))
        .expect("parse valid");
        valid.validate().expect("valid declaration");

        for bad_path in [
            "onlyone",
            ".ssh/id_rsa",
            ".aws/credentials",
            ".agent2api/agent2api.db",
            "mytool/../secret.json",
            "Google/Chrome/Login Data",
        ] {
            let bad: Declaration = serde_json::from_value(json!({
                "version": 1,
                "sources": [{
                    "id": "bad",
                    "storage": {
                        "kind": "json_file",
                        "location": { "root": "home", "path": bad_path },
                        "fields": ["token"]
                    }
                }]
            }))
            .expect("parse");
            assert!(bad.validate().is_err(), "{bad_path} should be rejected");
        }

        let bad_sql: Declaration = serde_json::from_value(json!({
            "version": 1,
            "sources": [{
                "id": "bad-sql",
                "storage": {
                    "kind": "sqlite",
                    "location": { "root": "home", "path": ".mytool/state.db" },
                    "table": "kv; DROP TABLE x",
                    "key_column": "k",
                    "value_column": "v",
                    "keys": ["token"]
                }
            }]
        }))
        .expect("parse");
        assert!(bad_sql.validate().is_err());

        let bad_keyring: Declaration = serde_json::from_value(json!({
            "version": 1,
            "sources": [{
                "id": "bad-kr",
                "storage": {
                    "kind": "keyring",
                    "target": "agent2api:secret"
                }
            }]
        }))
        .expect("parse");
        assert!(bad_keyring.validate().is_err());
    }

    #[test]
    fn reads_json_glob_projected_fields_and_sqlite_readonly() {
        let temp = tempfile::tempdir().expect("tempdir");
        // macOS 的临时目录位于 /var/folders 下，而 /var 是指向 /private/var 的系统符号链接，
        // 需先规范化测试根目录再交由严禁祖先符号链接的 regular() 校验。
        #[cfg(not(windows))]
        let root = std::fs::canonicalize(temp.path()).expect("canonicalize tempdir");
        #[cfg(windows)]
        let root = temp.path().to_path_buf();
        let dir = root.join(".mytool").join("auth");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("session-001.json"),
            r#"{"auth":{"accessToken":"old","secret":"ignored"},"account":{"email":"old@x.com"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("session-002.json"),
            r#"{"auth":{"accessToken":"new","secret":"ignored"},"account":{"email":"new@x.com"}}"#,
        )
        .unwrap();

        let json_storage = ReadStorage::JsonFile {
            location: Location {
                root: Root::Home,
                path: ".mytool/auth".into(),
            },
            file_glob: Some(FileGlob {
                prefix: "session-".into(),
                suffix: ".json".into(),
            }),
            fields: vec!["auth.accessToken".into(), "account.email".into()],
        };
        let (_, projected) = read_source_at(&json_storage, Some(&root)).expect("read json glob");
        assert_eq!(
            projected,
            json!({ "auth": { "accessToken": "new" }, "account": { "email": "new@x.com" } })
        );
        assert!(projected["auth"].get("secret").is_none());

        let db_path = root.join(".mytool").join("state.sqlite");
        let conn = rusqlite::Connection::open(&db_path).expect("create db");
        conn.execute("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT)", []).unwrap();
        conn.execute("INSERT INTO kv (k, v) VALUES ('tok', 'abc'), ('other', 'nope')", []).unwrap();
        drop(conn);

        let sql_storage = ReadStorage::Sqlite {
            location: Location {
                root: Root::Home,
                path: ".mytool/state.sqlite".into(),
            },
            table: "kv".into(),
            key_column: "k".into(),
            value_column: "v".into(),
            keys: vec!["tok".into()],
        };
        let (_, sql_data) = read_source_at(&sql_storage, Some(&root)).expect("read sqlite");
        assert_eq!(sql_data, json!({ "tok": "abc" }));
    }
}
