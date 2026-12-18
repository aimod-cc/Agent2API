//! 模型行为指纹探测结果的持久化存储（写入本地 SQLite `kv` 表）。
//!
//! 设计目标（对应 Issue #976）：
//!   1. 探测完成后将结果固化到本地数据库，刷新页面或重启服务/客户端后依然保留展示；
//!   2. 再次手动探测成功时，新结果覆盖并更新同一 `(provider, model)` 的旧标记；
//!   3. 拒绝写入 `error` 等失败态，确保探测失败、超时或取消时不会清除或冲掉已有标记；
//!   4. 记录生成该标记时的 `bank_built_at`，参考库更新后前端可据此温和提示过期而不丢弃旧标记。

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::server::db::Db;

const KV_KEY: &str = "modelFingerprintRecords";

const ALLOWED_VERDICTS: &[&str] = &[
    "match",
    "mismatch",
    "drift",
    "blind",
    "not_model",
    "unscorable",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedFingerprintRecord {
    pub provider: String,
    pub model: String,
    pub verdict: String,
    #[serde(default)]
    pub top_model: String,
    #[serde(default)]
    pub probability: Option<f64>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub reference_model: Option<String>,
    #[serde(default)]
    pub bank_built_at: String,
    #[serde(default)]
    pub updated_at_ms: i64,
}

fn record_key(provider: &str, model: &str) -> String {
    format!("{}\u{0001}{}", provider.trim(), model.trim())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn read_map(conn: &Connection) -> Result<BTreeMap<String, SavedFingerprintRecord>, String> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM kv WHERE key = ?1", params![KV_KEY], |row| row.get(0))
        .optional()
        .map_err(|err| format!("读取指纹记录失败：{err}"))?;
    let Some(text) = raw else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_str::<BTreeMap<String, SavedFingerprintRecord>>(&text)
        .map_err(|err| format!("解析已保存的指纹记录失败：{err}"))
}

fn write_map(conn: &Connection, map: &BTreeMap<String, SavedFingerprintRecord>) -> Result<(), String> {
    let encoded = serde_json::to_string(map).map_err(|err| format!("序列化指纹记录失败：{err}"))?;
    conn.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KV_KEY, encoded],
    )
    .map_err(|err| format!("写入指纹记录失败：{err}"))?;
    Ok(())
}

/// 读取全部已固化的指纹标记（按更新时间倒序）。
pub fn list(db: &Db) -> Vec<SavedFingerprintRecord> {
    let mut items: Vec<SavedFingerprintRecord> = db
        .with(|conn| match read_map(conn) {
            Ok(map) => map.into_values().collect(),
            Err(err) => {
                eprintln!("[fingerprint] {err}");
                Vec::new()
            }
        })
        .unwrap_or_default();
    items.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
    items
}

/// 固化或覆盖单条指纹标记。拒绝 `error` 等非有效结论，避免失败/超时冲掉已有记录。
pub fn upsert(db: &Db, mut record: SavedFingerprintRecord) -> Result<SavedFingerprintRecord, String> {
    record.provider = record.provider.trim().to_string();
    record.model = record.model.trim().to_string();
    record.verdict = record.verdict.trim().to_string();
    record.top_model = record.top_model.trim().to_string();
    record.summary = record.summary.trim().to_string();
    record.bank_built_at = record.bank_built_at.trim().to_string();
    record.reference_model = record
        .reference_model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if record.provider.is_empty() || record.model.is_empty() {
        return Err("provider 与 model 不能为空".to_string());
    }
    if !ALLOWED_VERDICTS.contains(&record.verdict.as_str()) {
        return Err(format!(
            "不支持固化 verdict={}（失败或超时结果不会覆盖已有指纹标记）",
            record.verdict
        ));
    }
    if let Some(prob) = record.probability {
        if !prob.is_finite() {
            record.probability = None;
        }
    }
    if record.updated_at_ms <= 0 {
        record.updated_at_ms = now_ms();
    }

    let key = record_key(&record.provider, &record.model);
    let saved = record.clone();

    let result = db.with_mut(|conn| {
        let tx = conn
            .unchecked_transaction()
            .map_err(|err| format!("开启事务失败：{err}"))?;
        let mut map = read_map(&tx)?;
        map.insert(key, saved.clone());
        write_map(&tx, &map)?;
        tx.commit().map_err(|err| format!("提交指纹记录失败：{err}"))?;
        Ok::<SavedFingerprintRecord, String>(saved)
    });

    match result {
        Some(res) => res,
        None => Err("本地数据库不可用".to_string()),
    }
}

/// 手动清除单条已固化的指纹标记。
pub fn delete(db: &Db, provider: &str, model: &str) -> Result<bool, String> {
    let p = provider.trim();
    let m = model.trim();
    if p.is_empty() || m.is_empty() {
        return Err("provider 与 model 不能为空".to_string());
    }
    let key = record_key(p, m);

    let result = db.with_mut(|conn| {
        let tx = conn
            .unchecked_transaction()
            .map_err(|err| format!("开启事务失败：{err}"))?;
        let mut map = read_map(&tx)?;
        let removed = map.remove(&key).is_some();
        if removed {
            write_map(&tx, &map)?;
        }
        tx.commit().map_err(|err| format!("提交删除失败：{err}"))?;
        Ok::<bool, String>(removed)
    });

    match result {
        Some(res) => res,
        None => Err("本地数据库不可用".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::test_temp::TempDb;

    fn sample(provider: &str, model: &str, verdict: &str, bank_built_at: &str) -> SavedFingerprintRecord {
        SavedFingerprintRecord {
            provider: provider.to_string(),
            model: model.to_string(),
            verdict: verdict.to_string(),
            top_model: "Claude Opus 4.6".to_string(),
            probability: Some(0.95),
            summary: "行为指纹一致".to_string(),
            reference_model: Some("claude-opus-4-6".to_string()),
            bank_built_at: bank_built_at.to_string(),
            updated_at_ms: 1_766_000_000_000,
        }
    }

    #[test]
    fn save_and_reload_persists_across_reopen() {
        let (db, temp) = TempDb::open("fp-persist");
        let saved = upsert(&db, sample("anthropic", "claude-opus-4-6", "match", "2026-12-18"))
            .expect("upsert should succeed");
        assert_eq!(saved.verdict, "match");
        assert_eq!(saved.bank_built_at, "2026-12-18");
        drop(db);

        let reopened = Db::open(temp.path()).expect("reopen db");
        let items = list(&reopened);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].provider, "anthropic");
        assert_eq!(items[0].model, "claude-opus-4-6");
        assert_eq!(items[0].top_model, "Claude Opus 4.6");
        assert_eq!(items[0].bank_built_at, "2026-12-18");
    }

    #[test]
    fn reprobe_overwrites_existing_record() {
        let (db, _temp) = TempDb::open("fp-overwrite");
        upsert(&db, sample("relay-a", "claude-sonnet-4-6", "mismatch", "2026-12-10")).unwrap();

        let mut updated = sample("relay-a", "claude-sonnet-4-6", "match", "2026-12-18");
        updated.top_model = "Claude Sonnet 4.6".to_string();
        updated.updated_at_ms = 1_766_100_000_000;
        upsert(&db, updated).unwrap();

        let items = list(&db);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].verdict, "match");
        assert_eq!(items[0].top_model, "Claude Sonnet 4.6");
        assert_eq!(items[0].bank_built_at, "2026-12-18");
    }

    #[test]
    fn error_verdict_is_rejected_and_preserves_existing() {
        let (db, _temp) = TempDb::open("fp-error-reject");
        upsert(&db, sample("relay-a", "gpt-5.2-codex", "drift", "2026-12-10")).unwrap();

        let err = upsert(&db, sample("relay-a", "gpt-5.2-codex", "error", "2026-12-18"));
        assert!(err.is_err());

        let items = list(&db);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].verdict, "drift");
        assert_eq!(items[0].bank_built_at, "2026-12-10");
    }

    #[test]
    fn delete_removes_only_target_record() {
        let (db, _temp) = TempDb::open("fp-delete");
        upsert(&db, sample("p1", "m1", "match", "2026-12-18")).unwrap();
        upsert(&db, sample("p1", "m2", "blind", "2026-12-18")).unwrap();

        assert!(delete(&db, "p1", "m1").unwrap());
        assert!(!delete(&db, "p1", "m1").unwrap());

        let items = list(&db);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].model, "m2");
    }

    #[test]
    fn kv_key_is_reserved_and_survives_gateway_config_save() {
        assert!(
            crate::server::db::schema::is_reserved(KV_KEY),
            "modelFingerprintRecords must be in RESERVED_KV_KEYS"
        );
        let (db, _temp) = TempDb::open("fp-reserved");
        upsert(&db, sample("anthropic", "claude-opus-4-6", "match", "2026-12-18")).unwrap();
        let mut cfg = serde_json::Map::new();
        cfg.insert("logRetentionDays".to_string(), serde_json::json!(14));
        db.with_mut(|conn| crate::server::config::sql::write_conn(conn, &cfg))
            .expect("db available")
            .expect("config save should succeed");
        let items = list(&db);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].model, "claude-opus-4-6");
    }
}
