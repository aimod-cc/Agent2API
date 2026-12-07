mod strict;

use serde_json::{json, Value};
use super::{read_rows, sql, AccountStore};

pub(crate) struct CatalogStateChanges {
    pub revision: u64,
    pub data_version: i64,
    pub replace: bool,
    pub has_key_error: bool,
    pub rows: Vec<(i64, Option<(String, Value)>)>,
}

impl AccountStore {
    pub(crate) fn plugin_state_revision(&self) -> u64 {
        self.database().map(|db| db.account_revision()).unwrap_or(0)
    }
    pub(crate) fn plugin_state(&self, provider: &str, id: &str, key: &str) -> Result<Value, String> {
        let record = self.read_record(id).ok_or("账号不存在")?;
        if record.provider() != provider { return Err("账号不属于当前提供商".into()); }
        Ok(record.get("pluginState").and_then(|state| state.get(key)).cloned()
            .unwrap_or_else(|| json!({ "revision": 0, "schema": 1, "value": null })))
    }

    pub(crate) fn plugin_state_compare_exchange(
        &self, provider: &str, id: &str, key: &str, expected: u64, schema: u32, value: Value,
    ) -> Result<Value, String> {
        if key.is_empty() || key.len() > 160 || schema == 0 || value.to_string().len() > 256 * 1024 {
            return Err("插件状态名称、版本或大小无效".into());
        }
        let guard = self.guard();
        self.with_conn_mut(&guard, |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let Some(mut record) = sql::load_by_id(&tx, id)? else { return Ok(Err("账号不存在".to_string())) };
            if record.provider() != provider { return Ok(Err("账号归属已变化".to_string())); }
            let mut state = record.get("pluginState").and_then(Value::as_object).cloned().unwrap_or_default();
            let revision = state.get(key).and_then(|entry| entry["revision"].as_u64()).unwrap_or(0);
            if revision != expected { return Ok(Ok(json!({ "updated": false, "revision": revision }))); }
            if !state.contains_key(key) && state.len() >= 128 { return Ok(Err("账号插件状态条数超过上限".into())); }
            let revision = revision.checked_add(1).ok_or(rusqlite::Error::InvalidQuery)?;
            state.insert(key.into(), json!({ "revision": revision, "schema": schema, "value": value }));
            if serde_json::to_vec(&state).map(|bytes| bytes.len()).unwrap_or(usize::MAX) > 2 * 1024 * 1024 {
                return Ok(Err("账号插件状态总量超过 2 MiB".into()));
            }
            record.set("pluginState", Value::Object(state));
            sql::update_in_place(&tx, &record)?;
            tx.commit()?;
            Ok(Ok(json!({ "updated": true, "revision": revision })))
        }).map_err(|error| error.message)?
    }

    /// 在库锁内仅复制发生变更的密文行，锁外再解密与提取插件目录；
    /// 外部写入或变更日志溢出时退回当前提供商的全量读取。
    pub(crate) fn catalog_state_changes(
        &self, provider: &str, key: &str, previous: Option<(u64, i64)>,
    ) -> Option<CatalogStateChanges> {
        let db = self.database()?;
        let (revision, data_version, replace, rows) = db.with(|conn| -> rusqlite::Result<_> {
            let data_version: i64 = conn.pragma_query_value(None, "data_version", |row| row.get(0))?;
            let since = previous
                .filter(|(_, version)| *version == data_version)
                .map(|(revision, _)| revision);
            let changes = db.account_changes(since);
            let (replace, rows) = match changes.rows {
                Some(ids) => (false, read_rows::changed(conn, &ids)?),
                None => (
                    true,
                    read_rows::provider(conn, provider)?
                        .into_iter()
                        .map(|row| (row.rowid, Some(row)))
                        .collect(),
                ),
            };
            Ok((changes.revision, data_version, replace, rows))
        }).and_then(Result::ok)?;
        let mut failed = 0;
        let mut has_key_error = false;
        let rows = rows.into_iter().map(|(rowid, row)| {
            let entry = row.and_then(|row| match read_rows::decode(row) {
                Ok(record) => Some(record),
                Err(error) => {
                    failed += 1;
                    if error == sql::DecodeError::Key {
                        has_key_error = true;
                    }
                    None
                }
            })
                .map(|(_, record)| record)
                .filter(|record| record.provider() == provider && record.enabled() && record.has_credentials())
                .and_then(|record| {
                    record.get("pluginState")
                        .and_then(|state| state.get(key))
                        .and_then(|state| state.get("value"))
                        .map(|value| (record.id().to_string(), value.clone()))
                });
            (rowid, entry)
        }).collect();
        if failed > 0 {
            sql::warn_load_failure(
                "读取插件账号目录",
                &format!("{failed} 条账号记录解密或解析失败，已跳过；原始数据未修改"),
            );
        }
        Some(CatalogStateChanges { revision, data_version, replace, has_key_error, rows })
    }
}

#[cfg(test)]
mod cpu_cache_tests {
    use super::*;
    use crate::server::db::{test_temp::TempDb, Db};

    const KEY: &str = "host.catalog.v1";

    fn account(id: &str) -> Value {
        json!({
            "id": id, "provider": "trae", "enabled": true, "pluginSecret": {},
            "pluginState": { (KEY): { "value": {
                "models": [{ "id": "model" }],
                "meta": { "remote": true, "refreshed_at": 1 }
            }}}
        })
    }

    fn put(db: &Db, row: i64, value: &Value) {
        db.with(|conn| conn.execute(
            "INSERT INTO accounts(rowid,id,provider,priority,data) VALUES(?1,?2,?3,0,?4)
             ON CONFLICT(rowid) DO UPDATE SET data=excluded.data",
            rusqlite::params![row, value["id"].as_str().unwrap(), value["provider"].as_str().unwrap(), value.to_string()],
        )).unwrap().unwrap();
    }

    #[test]
    fn reads_only_changed_rows_and_preserves_catalog_on_tracking_updates() {
        let (db, _directory) = TempDb::open("cpu-catalog-incremental");
        let store = AccountStore::with_db(Some(db.clone()));
        let mut one = account("one");
        put(&db, 1, &one);
        put(&db, 2, &account("two"));
        let initial = store.catalog_state_changes("trae", KEY, None).unwrap();
        assert!(initial.replace);
        assert!(!initial.has_key_error);
        assert_eq!(initial.rows.len(), 2);
        one["pluginState"]["plugin:intl-chat-tracking"] = json!({"revision": 2});
        put(&db, 1, &one);
        let changed = store.catalog_state_changes("trae", KEY, Some((initial.revision, initial.data_version))).unwrap();
        assert!(!changed.replace);
        assert!(!changed.has_key_error);
        assert_eq!(changed.rows.len(), 1);
        assert_eq!(changed.rows[0], initial.rows[0]);
        let unchanged = store.catalog_state_changes("trae", KEY, Some((changed.revision, changed.data_version))).unwrap();
        assert!(unchanged.rows.is_empty());
        one["enabled"] = false.into();
        put(&db, 1, &one);
        let disabled = store.catalog_state_changes("trae", KEY, Some((changed.revision, changed.data_version))).unwrap();
        assert_eq!(disabled.rows, vec![(1, None)]);
        one["enabled"] = true.into();
        one["pluginSecret"] = Value::Null;
        put(&db, 1, &one);
        let credentials = store.catalog_state_changes("trae", KEY, Some((disabled.revision, disabled.data_version))).unwrap();
        assert_eq!(credentials.rows, vec![(1, None)]);
        db.with(|conn| conn.execute("DELETE FROM accounts WHERE rowid=2", [])).unwrap().unwrap();
        let deleted = store.catalog_state_changes("trae", KEY, Some((credentials.revision, credentials.data_version))).unwrap();
        assert_eq!(deleted.rows, vec![(2, None)]);
    }

    #[test]
    fn external_writer_forces_reload_even_without_internal_revision_change() {
        let (db, directory) = TempDb::open("cpu-catalog-external");
        let store = AccountStore::with_db(Some(db.clone()));
        let one = account("one");
        put(&db, 1, &one);
        let initial = store.catalog_state_changes("trae", KEY, None).unwrap();
        let external = rusqlite::Connection::open(directory.path()).unwrap();
        external.execute("DELETE FROM accounts", []).unwrap();
        let changed = store.catalog_state_changes("trae", KEY, Some((initial.revision, initial.data_version))).unwrap();
        assert!(changed.replace);
        assert!(changed.rows.is_empty());
    }

    #[test]
    fn key_decode_error_marks_retryable_flag() {
        let (db, _directory) = TempDb::open("cpu-catalog-key-error");
        let store = AccountStore::with_db(Some(db.clone()));
        db.with(|conn| conn.execute(
            "INSERT INTO accounts(rowid,id,provider,priority,data) VALUES(1,'enc','trae',0,'enc1:broken')",
            [],
        )).unwrap().unwrap();
        let batch = store.catalog_state_changes("trae", KEY, None).unwrap();
        assert!(batch.has_key_error);
        assert_eq!(batch.rows, vec![(1, None)]);
    }
}
