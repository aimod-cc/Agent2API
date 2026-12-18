use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::super::declaration::{Resource, Storage};
use super::super::{paths, windows};
use crate::server::core::agents::files;

const MAX_PRESENCE_FILE_BYTES: u64 = 4096;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    JsonFile {
        path: PathBuf,
        fields: Vec<String>,
        #[serde(default)]
        prefixes: Vec<String>,
        create: bool,
    },
    Sqlite { path: PathBuf, table: String, key_column: String, value_column: String, keys: Vec<String> },
    Keyring { target: String, username: String },
    PresenceFile { path: PathBuf },
}

fn json_managed(fields: &[String], prefixes: &[String], key: &str) -> bool {
    super::super::declaration::json_field(key)
        && (fields.iter().any(|field| field == key)
            || prefixes.iter().any(|prefix| key.starts_with(prefix)))
}

impl Target {
    pub fn from_resource(resource: &Resource, executable: &Path) -> Result<Self, String> {
        Ok(match &resource.storage {
            Storage::JsonFile { location, base_from, fields, prefixes, create } => Self::JsonFile {
                path: paths::location_with_base(location, base_from.as_ref(), Some(executable))?,
                fields: fields.clone(),
                prefixes: prefixes.clone(),
                create: *create,
            },
            Storage::Sqlite { location, variants, table, key_column, value_column, keys } => {
                let existing = std::iter::once(location).chain(variants).map(|location| paths::location(location, Some(executable)))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut selected: Vec<PathBuf> = Vec::new();
                for path in existing.into_iter().filter(|path| path.exists()) {
                    if !selected.iter().any(|previous| paths::same(previous, &path)) { selected.push(path); }
                }
                if selected.len() != 1 { return Err("客户端数据库位置缺失或存在多份，请先确认正在使用的客户端配置".into()); }
                Self::Sqlite { path: selected.remove(0), table: table.clone(), key_column: key_column.clone(), value_column: value_column.clone(), keys: keys.clone() }
            },
            Storage::Keyring { target, username } => Self::Keyring { target: target.clone(), username: username.clone() },
            Storage::PresenceFile { location } => Self::PresenceFile { path: paths::location(location, Some(executable))? },
        })
    }

    pub fn same_resource(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Keyring { target: a, .. }, Self::Keyring { target: b, .. }) => a.eq_ignore_ascii_case(b),
            (Self::JsonFile { path: a, .. } | Self::Sqlite { path: a, .. } | Self::PresenceFile { path: a },
             Self::JsonFile { path: b, .. } | Self::Sqlite { path: b, .. } | Self::PresenceFile { path: b }) => paths::same(a, b),
            _ => false,
        }
    }

    pub fn display(&self) -> String {
        match self {
            Self::JsonFile { path, .. } | Self::Sqlite { path, .. } | Self::PresenceFile { path } => path.display().to_string(),
            Self::Keyring { target, .. } => format!("Windows 凭据库 · {target}"),
        }
    }

    pub fn probe(&self) -> Result<(), String> {
        match self {
            Self::JsonFile { path, create, .. } => {
                paths::checked(path, *create)?;
                if path.exists() && !path.is_file() { return Err("客户端凭证不是普通文件".into()); }
                if !path.exists() && !create { return Err("客户端凭证文件尚未初始化，请先在官方客户端登录".into()); }
                Ok(())
            }
            Self::Sqlite { .. } => self.connection(false).map(|_| ()),
            Self::Keyring { .. } => Ok(()),
            Self::PresenceFile { path } => {
                paths::checked(path, true)?;
                if path.exists() {
                    let meta = std::fs::metadata(path).map_err(|_| "客户端会话标记文件不可读")?;
                    if !meta.is_file() { return Err("客户端会话标记不是普通文件".into()); }
                    if meta.len() > MAX_PRESENCE_FILE_BYTES { return Err("客户端会话标记文件过大，拒绝操作".into()); }
                }
                Ok(())
            }
        }
    }

    fn connection(&self, writable: bool) -> Result<Connection, String> {
        let Self::Sqlite { path, table, key_column, value_column, .. } = self else { return Err("不是客户端数据库资源".into()); };
        paths::checked(path, false)?;
        if !path.is_file() || std::fs::metadata(path).map_err(|_| "客户端数据库不可读")?.len() > 128 * 1024 * 1024 {
            return Err("客户端数据库不在支持范围内".into());
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", path.to_string_lossy()));
            if sidecar.exists() { paths::checked(&sidecar, false)?; }
        }
        let flags = if writable { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
        let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|_| "客户端数据库不可读或正在使用")?;
        db.busy_timeout(std::time::Duration::from_secs(2)).map_err(|_| "客户端数据库等待配置失败")?;
        let mut statement = db.prepare(&format!("PRAGMA table_info(\"{table}\")")).map_err(|_| "客户端数据库布局不支持")?;
        let fields = statement.query_map([], |row| Ok((row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(5)?)))
            .map_err(|_| "客户端数据库布局不支持")?.collect::<rusqlite::Result<Vec<_>>>().map_err(|_| "客户端数据库布局不支持")?;
        let key = fields.iter().find(|(name, _, _)| name == key_column);
        let value = fields.iter().find(|(name, _, _)| name == value_column);
        if fields.len() != 2 || key.is_none_or(|(_, kind, _)| !kind.eq_ignore_ascii_case("TEXT"))
            || value.is_none_or(|(_, kind, _)| !["TEXT", "BLOB"].iter().any(|allowed| kind.eq_ignore_ascii_case(allowed))) {
            return Err("客户端数据库布局不支持，未尝试其他写入方式".into());
        }
        let mut unique = key.is_some_and(|(_, _, primary)| *primary > 0 && fields.iter().filter(|(_, _, primary)| *primary > 0).count() == 1);
        let indexes = db.prepare("SELECT name FROM pragma_index_list(?1) WHERE \"unique\"=1 AND partial=0")
            .map_err(|_| "客户端数据库索引不可确认")?.query_map([table], |row| row.get::<_, String>(0))
            .map_err(|_| "客户端数据库索引不可确认")?.collect::<rusqlite::Result<Vec<_>>>().map_err(|_| "客户端数据库索引不可确认")?;
        for index in indexes {
            let columns = db.prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
                .map_err(|_| "客户端数据库索引不可确认")?.query_map([index], |row| row.get::<_, Option<String>>(0))
                .map_err(|_| "客户端数据库索引不可确认")?.collect::<rusqlite::Result<Vec<_>>>().map_err(|_| "客户端数据库索引不可确认")?;
            unique |= columns.len() == 1 && columns[0].as_deref() == Some(key_column.as_str());
        }
        if !unique { return Err("客户端账号键不是唯一索引，未写入凭证".into()); }
        drop(statement);
        Ok(db)
    }

    pub fn read(&self) -> Result<Value, String> {
        match self {
            Self::JsonFile { path, fields, prefixes, create } => {
                paths::checked(path, *create)?;
                let before = files::read_limited(path, 256 * 1024)?;
                let mut result = Map::new();
                if let Some(bytes) = before {
                    let value = super::super::Secret(serde_json::from_slice(&Zeroizing::new(bytes)).map_err(|_| "客户端凭证文件格式不支持")?);
                    let source = value.as_object().ok_or("客户端凭证文件格式不支持")?;
                    for field in fields { result.insert(field.clone(), source.get(field).cloned().unwrap_or(Value::Null)); }
                    for (key, item) in source {
                        if prefixes.iter().any(|prefix| key.starts_with(prefix)) && super::super::declaration::json_field(key) {
                            result.insert(key.clone(), item.clone());
                        }
                    }
                } else if !create { return Err("客户端凭证文件不存在".into()); }
                else { for field in fields { result.insert(field.clone(), Value::Null); } }
                Ok(Value::Object(result))
            }
            Self::Sqlite { table, key_column, value_column, keys, .. } => {
                let db = self.connection(false)?;
                let mut result = Map::new();
                for key in keys {
                    let value: Option<String> = db.query_row(&format!("SELECT \"{value_column}\" FROM \"{table}\" WHERE \"{key_column}\"=?1"), [key], |row| row.get(0))
                        .optional().map_err(|_| "客户端账号记录不可读")?;
                    if value.as_ref().is_some_and(|value| value.len() > 256 * 1024) { return Err("客户端账号记录过大".into()); }
                    result.insert(key.clone(), value.map(Value::String).unwrap_or(Value::Null));
                }
                Ok(Value::Object(result))
            }
            Self::Keyring { target, .. } => Ok(windows::read_credential(target)?.map(|credential|
                serde_json::to_value(&credential).map_err(|_| "系统凭证备份格式无效".to_string())).transpose()?.unwrap_or(Value::Null)),
            Self::PresenceFile { path } => {
                paths::checked(path, true)?;
                let bytes = files::read_limited(path, MAX_PRESENCE_FILE_BYTES)?.map(Zeroizing::new);
                Ok(match bytes {
                    Some(bytes) => serde_json::json!({
                        "exists": true,
                        "contentBase64": STANDARD.encode(bytes.as_slice()),
                    }),
                    None => serde_json::json!({ "exists": false, "contentBase64": Value::Null }),
                })
            }
        }
    }

    pub fn snapshot(&self) -> Result<Value, String> {
        let Self::JsonFile { path, fields, prefixes, create } = self else { return self.read(); };
        paths::checked(path, *create)?;
        let bytes = files::read_limited(path, 256 * 1024)?.map(Zeroizing::new);
        let exists = bytes.is_some();
        if !exists && !create { return Err("客户端凭证文件不存在".into()); }
        let value = super::super::Secret(bytes.as_ref().map(|bytes| serde_json::from_slice(bytes)).transpose()
            .map_err(|_| "客户端凭证文件格式不支持")?.unwrap_or_else(|| Value::Object(Map::new())));
        let source = value.as_object().ok_or("客户端凭证文件格式不支持")?;
        let mut recorded = fields.iter().map(|field| (field.clone(), serde_json::json!({
            "present": source.contains_key(field), "value": source.get(field).cloned().unwrap_or(Value::Null),
        }))).collect::<Map<_, _>>();
        for (key, item) in source {
            if prefixes.iter().any(|prefix| key.starts_with(prefix)) && super::super::declaration::json_field(key) {
                recorded.insert(key.clone(), serde_json::json!({ "present": true, "value": item.clone() }));
            }
        }
        Ok(serde_json::json!({ "exists": exists, "fields": recorded }))
    }

    pub fn exposed(&self, snapshot: &Value) -> Value {
        match self {
            Self::JsonFile { fields, .. } => {
                let mut map = Map::new();
                for field in fields {
                    map.insert(field.clone(), snapshot["fields"][field]["value"].clone());
                }
                if let Some(recorded) = snapshot["fields"].as_object() {
                    for (key, item) in recorded {
                        if !map.contains_key(key) && item["present"] == true {
                            map.insert(key.clone(), item["value"].clone());
                        }
                    }
                }
                Value::Object(map)
            }
            Self::PresenceFile { .. } => Value::Bool(snapshot["exists"] == true),
            _ => snapshot.clone(),
        }
    }

    pub fn desired(&self, value: &Value) -> Result<Value, String> {
        if value.to_string().len() > 256 * 1024 { return Err("客户端凭证修改方案过大".into()); }
        match self {
            Self::JsonFile { fields, prefixes, .. } => {
                let values = value.as_object().ok_or("凭证修改必须是对象")?;
                if values.len() > 128 || fields.iter().any(|field| !values.contains_key(field))
                    || values.keys().any(|key| !json_managed(fields, prefixes, key)) {
                    return Err("插件试图修改未授权的凭证字段".into());
                }
                let mut recorded = fields.iter().map(|field| (field.clone(), serde_json::json!({
                    "present": !values[field].is_null(), "value": values[field],
                }))).collect::<Map<_, _>>();
                for (key, item) in values {
                    if prefixes.iter().any(|prefix| key.starts_with(prefix)) && !item.is_null() {
                        recorded.insert(key.clone(), serde_json::json!({ "present": true, "value": item }));
                    }
                }
                Ok(serde_json::json!({ "exists": true, "fields": recorded }))
            }
            Self::Sqlite { keys, .. } => {
                let values = value.as_object().ok_or("数据库凭证修改必须是对象")?;
                if values.len() != keys.len() || keys.iter().any(|key| !values.contains_key(key))
                    || values.values().any(|value| !value.is_null() && !value.is_string()) { return Err("插件试图修改未授权的数据库记录".into()); }
                Ok(value.clone())
            }
            Self::Keyring { username, .. } => {
                if value.is_null() {
                    return Ok(Value::Null);
                }
                if !value.is_object() { return Err("系统凭证必须是对象或 null".into()); }
                let bytes = serde_json::to_vec(value).map_err(|_| "系统凭证无法编码")?;
                if bytes.is_empty() || bytes.len() > 2560 { return Err("客户端凭证超出 Windows 凭据库大小限制，未写入".into()); }
                serde_json::to_value(&windows::Credential { username: username.clone(), bytes, persist: 2 }).map_err(|_| "系统凭证无法编码".into())
            }
            Self::PresenceFile { .. } => {
                let present = value.as_bool().ok_or("会话标记修改必须是布尔值")?;
                if present {
                    Ok(serde_json::json!({ "exists": true, "contentBase64": "" }))
                } else {
                    Ok(serde_json::json!({ "exists": false, "contentBase64": Value::Null }))
                }
            }
        }
    }

    pub fn write(&self, expect: &Value, desired: &Value) -> Result<(), String> {
        let current = super::super::Secret(self.snapshot()?);
        if &current.0 != expect { return Err("客户端凭证已被其他程序修改，未覆盖".into()); }
        match self {
            Self::JsonFile { path, fields, prefixes, create } => {
                let before = files::read_limited(path, 256 * 1024)?.map(Zeroizing::new);
                let value: Value = before.as_ref().map(|bytes| serde_json::from_slice(bytes)).transpose().map_err(|_| "客户端凭证文件格式不支持")?.unwrap_or_else(|| Value::Object(Map::new()));
                let mut value = super::super::Secret(value);
                let source = value.as_object_mut().ok_or("客户端凭证文件格式不支持")?;
                let expect_fields = expect["fields"].as_object().ok_or("客户端凭证文件已变化，未覆盖")?;
                if expect["exists"] != Value::Bool(before.is_some())
                    || fields.iter().any(|field|
                        expect_fields.get(field).is_none_or(|item|
                            item["present"] != Value::Bool(source.contains_key(field))
                                || item["value"] != source.get(field).cloned().unwrap_or(Value::Null)))
                    || source.iter().any(|(key, item)|
                        prefixes.iter().any(|prefix| key.starts_with(prefix))
                            && super::super::declaration::json_field(key)
                            && expect_fields.get(key).is_none_or(|expected| expected["present"] != true || &expected["value"] != item))
                    || expect_fields.iter().any(|(key, expected)|
                        prefixes.iter().any(|prefix| key.starts_with(prefix))
                            && expected["present"] == true
                            && source.get(key) != Some(&expected["value"])) {
                    return Err("客户端凭证文件已变化，未覆盖".into());
                }
                source.retain(|key, _| !json_managed(fields, prefixes, key));
                if let Some(desired_fields) = desired["fields"].as_object() {
                    for (key, item) in desired_fields {
                        if json_managed(fields, prefixes, key) && item["present"] == true {
                            source.insert(key.clone(), item["value"].clone());
                        }
                    }
                }
                let latest = files::read_limited(path, 256 * 1024)?.map(Zeroizing::new);
                if latest != before { return Err("客户端凭证文件已变化，未覆盖".into()); }
                if before.is_none() && !create { return Err("客户端凭证文件不存在".into()); }
                paths::checked(path, *create)?;
                if desired["exists"] == false {
                    if !source.is_empty() { return Err("新建凭证文件已被其他程序添加内容，未删除".into()); }
                    if before.is_some() { std::fs::remove_file(path).map_err(|_| "新建凭证文件无法恢复为不存在")?; }
                } else {
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent).map_err(|_| "客户端凭证目录无法创建")?;
                    }
                    let encoded = Zeroizing::new(serde_json::to_vec_pretty(&value.0).map_err(|_| "客户端凭证无法编码")?);
                    files::write_atomic(path, &encoded)?;
                }
            }
            Self::Sqlite { table, key_column, value_column, keys, .. } => {
                let mut db = self.connection(true)?;
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|_| "客户端数据库仍在使用，未写入")?;
                for key in keys {
                    let current: Option<String> = tx.query_row(&format!("SELECT \"{value_column}\" FROM \"{table}\" WHERE \"{key_column}\"=?1"), [key], |row| row.get(0)).optional().map_err(|_| "客户端账号记录不可读")?;
                    if current.map(Value::String).unwrap_or(Value::Null) != expect[key] { return Err("客户端账号记录已变化，未覆盖".into()); }
                }
                for key in keys {
                    match desired[key].as_str() {
                        Some(value) => { tx.execute(&format!("INSERT INTO \"{table}\" (\"{key_column}\",\"{value_column}\") VALUES (?1,?2) ON CONFLICT(\"{key_column}\") DO UPDATE SET \"{value_column}\"=excluded.\"{value_column}\""), [key.as_str(), value]).map_err(|_| "客户端账号记录写入失败")?; }
                        None => { tx.execute(&format!("DELETE FROM \"{table}\" WHERE \"{key_column}\"=?1"), [key]).map_err(|_| "客户端旧账号记录清理失败")?; }
                    }
                }
                tx.commit().map_err(|_| "客户端数据库提交结果未确认")?;
            }
            Self::Keyring { target, .. } => {
                let value = if desired.is_null() { None } else { Some(serde_json::from_value::<windows::Credential>(desired.clone()).map_err(|_| "系统凭证恢复数据无效")?) };
                windows::write_credential(target, value.as_ref())?;
            }
            Self::PresenceFile { path } => {
                let desired_exists = desired["exists"].as_bool().ok_or("会话标记恢复数据无效")?;
                if !desired_exists {
                    if path.exists() {
                        paths::checked(path, false)?;
                        let meta = std::fs::metadata(path).map_err(|_| "客户端会话标记文件不可读")?;
                        if !meta.is_file() { return Err("客户端会话标记不是普通文件".into()); }
                        if meta.len() > MAX_PRESENCE_FILE_BYTES { return Err("客户端会话标记文件过大，拒绝删除".into()); }
                        match std::fs::remove_file(path) {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(_) => return Err("客户端会话标记文件清理失败".into()),
                        }
                    }
                } else {
                    let encoded = desired["contentBase64"].as_str().ok_or("会话标记恢复数据无效")?;
                    let bytes = Zeroizing::new(STANDARD.decode(encoded).map_err(|_| "会话标记恢复内容格式无效")?);
                    if bytes.len() as u64 > MAX_PRESENCE_FILE_BYTES {
                        return Err("会话标记恢复内容过大".into());
                    }
                    paths::checked(path, true)?;
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent).map_err(|_| "客户端会话标记目录无法创建")?;
                    }
                    files::write_atomic(path, &bytes)?;
                }
            }
        }
        let verified = super::super::Secret(self.snapshot()?);
        if &verified.0 != desired { return Err("客户端凭证写入后的校验未通过".into()); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presence_file_supports_delete_rollback_create_and_cas_conflict() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        // macOS 的默认临时目录位于 /var/folders（/var 为指向 /private/var 的软链接），先规范化为真实路径。
        let root = std::fs::canonicalize(dir.path()).expect("canonical temp dir");
        let flag = root.join(".gemini").join("antigravity-unified-session");
        std::fs::create_dir_all(flag.parent().unwrap()).expect("mkdir");
        std::fs::write(&flag, b"v1").expect("seed flag");

        let target = Target::PresenceFile { path: flag.clone() };
        target.probe().expect("probe existing");

        let before = target.snapshot().expect("snapshot existing");
        assert_eq!(target.exposed(&before), Value::Bool(true));

        let remove_desired = target.desired(&Value::Bool(false)).expect("desired false");
        target.write(&before, &remove_desired).expect("delete flag");
        assert!(!flag.exists());

        // 再次删除（本就不存在时）应保持幂等
        let empty_before = target.snapshot().expect("snapshot missing");
        assert_eq!(target.exposed(&empty_before), Value::Bool(false));
        target.write(&empty_before, &remove_desired).expect("idempotent delete");
        assert!(!flag.exists());

        // 回滚恢复原文件及原内容
        target.write(&remove_desired, &before).expect("rollback flag");
        assert_eq!(std::fs::read(&flag).expect("read restored"), b"v1");

        // 外部修改后 CAS 应拒绝覆盖
        std::fs::write(&flag, b"changed").expect("external write");
        assert!(target.write(&before, &remove_desired).is_err());

        // 创建新空标记文件
        std::fs::remove_file(&flag).expect("remove");
        let missing = target.snapshot().expect("missing");
        let create_desired = target.desired(&Value::Bool(true)).expect("desired true");
        target.write(&missing, &create_desired).expect("create flag");
        assert!(flag.exists());
        assert_eq!(std::fs::read(&flag).expect("read empty"), b"");
    }

    #[test]
    fn keyring_desired_accepts_null_for_deletion() {
        let target = Target::Keyring {
            target: "gemini:antigravity-unified".into(),
            username: "antigravity-unified".into(),
        };
        assert_eq!(target.desired(&Value::Null).expect("null desired"), Value::Null);
        assert!(target.desired(&json!("not-an-object")).is_err());
    }
}
