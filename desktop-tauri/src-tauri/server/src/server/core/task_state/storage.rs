use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};

use super::{database, TaskState};
use crate::server::logging;

const KV_KEY: &str = "backgroundTaskState";
// 本机诊断快照不参与配置或云同步；只保留最近一次，避免无限增长。
const RECOVERY_KEY: &str = "backgroundTaskStateRecovery";
/// 大体积缓存值的伴生键（见 [`split_heavy_values`]）：目录类任务的 `value`
/// 整份 base64 图标动辄几百 KB，与排期状态分开存，排期心跳才不必反复重写它。
const VALUES_KEY: &str = "backgroundTaskValues";

/// `value` 体积大、且只在目录刷新时才变动的任务键前缀。
///
/// 判据是「值是整份缓存」而不是「任务是什么」：这些键的 `value` 装的是插件目录
/// （含图标），每次刷新整体替换；而排期字段（上次尝试 / 下次执行 / 占位）每 30 秒
/// 心跳一次。把两者塞同一行 JSON，等于每次心跳都把整份目录重新序列化并写盘 ——
/// 在机械盘上这一笔写入（加上 WAL checkpoint 的 fsync）会把唯一的 SQLite 连锁
/// 拖住几秒到几十秒，表现为整个网关冻结（issue #1226）。
const HEAVY_VALUE_PREFIXES: &[&str] = &[
    "pluginCatalog:",
    "pluginCommunityWasmCatalog",
    "pluginCustomSource:",
];

fn is_heavy_value_key(key: &str) -> bool {
    HEAVY_VALUE_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

type States = HashMap<String, TaskState>;
/// 从伴生键读出来的大体积值：`任务键 → value`。
type HeavyValues = BTreeMap<String, Value>;

struct CachedStates {
    file: PathBuf,
    data_version: i64,
    states: Arc<States>,
}

fn cache() -> &'static Mutex<Option<CachedStates>> {
    static CACHE: OnceLock<Mutex<Option<CachedStates>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn query_data_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
        .unwrap_or(0)
}

fn update_cache(file: PathBuf, data_version: i64, states: Arc<States>) {
    if file.as_os_str().is_empty() || data_version <= 0 {
        return;
    }
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(CachedStates {
        file,
        data_version,
        states,
    });
}

fn lookup_cache(file: &std::path::Path, data_version: i64) -> Option<Arc<States>> {
    if file.as_os_str().is_empty() || data_version <= 0 {
        return None;
    }
    let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .filter(|entry| entry.file == file && entry.data_version == data_version)
        .map(|entry| Arc::clone(&entry.states))
}

/// 伴生键上次落盘的编码结果：内容没变就不写（按库文件区分，开发版与正式版
/// 可能共用进程内的静态变量但指向不同库）。
fn last_written_values() -> &'static Mutex<Option<(PathBuf, String)>> {
    static LAST: OnceLock<Mutex<Option<(PathBuf, String)>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}

/// 测试用：伴生键实际写盘次数。
#[cfg(test)]
pub(super) static VALUES_WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 读回伴生键：解析失败按「没有缓存」处理 —— 代价是插件商店多拉一次目录，
/// 不该让整份排期状态跟着读不出来。
fn read_heavy_values(conn: &Connection) -> HeavyValues {
    let text: Option<String> = conn
        .query_row("SELECT value FROM kv WHERE key = ?1", [VALUES_KEY], |row| row.get(0))
        .optional()
        .ok()
        .flatten();
    text.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// 伴生键只在内容变化时写。目录刷新一小时一次，排期心跳 30 秒一次 ——
/// 没有这一步，拆键只是把同一笔大写入换了个地方。
fn write_heavy_values(conn: &Connection, file: &std::path::Path, heavy: &HeavyValues) -> Result<(), String> {
    let text = serde_json::to_string(heavy)
        .map_err(|error| format!("编码任务缓存值失败: {error}"))?;
    let unchanged = last_written_values()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .is_some_and(|(last_file, last_text)| last_file == file && last_text == &text);
    if unchanged {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![VALUES_KEY, text],
    )
    .map_err(|error| format!("保存任务缓存值失败: {error}"))?;
    #[cfg(test)]
    VALUES_WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *last_written_values().lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((file.to_path_buf(), text));
    Ok(())
}

/// 清理历史 `pluginOperation:*` 记录中残留的内联 `pack.icon` 与大字段，
/// 避免单条 `backgroundTaskState` 因几十条已完成安装记录里的重复图标持续膨胀。
fn compact_operation_entry(key: &str, state: &mut TaskState) -> bool {
    if !key.starts_with("pluginOperation:") {
        return false;
    }
    let Some(pack) = state
        .value
        .as_mut()
        .and_then(|v| v.get_mut("result"))
        .and_then(|v| v.get_mut("pack"))
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    for heavy in ["icon", "wasmOrigins", "wasmRequires", "description", "startup", "host", "ui"] {
        if pack.remove(heavy).is_some() {
            changed = true;
        }
    }
    changed
}

#[derive(Default)]
struct StoredStates {
    states: States,
    damaged: Option<Damage>,
    migrated: bool,
}

struct Damage {
    raw: String,
    error: String,
}

fn read_states(conn: &Connection) -> Result<StoredStates, String> {
    let text: Option<String> = conn
        .query_row("SELECT value FROM kv WHERE key = ?1", [KV_KEY], |row| row.get(0))
        .optional()
        .map_err(|error| format!("读取任务状态失败: {error}"))?;
    let Some(text) = text else { return Ok(StoredStates::default()) };
    let mut stored = match serde_json::from_str::<States>(&text) {
        Ok(states) => StoredStates { states, ..StoredStates::default() },
        Err(error) => {
            let states = match serde_json::from_str::<serde_json::Map<String, Value>>(&text) {
                Ok(entries) => entries
                    .into_iter()
                    .filter_map(|(key, value)| {
                        serde_json::from_value::<TaskState>(value).ok().map(|state| (key, state))
                    })
                    .collect(),
                Err(_) => States::new(),
            };
            StoredStates { states, damaged: Some(Damage { raw: text, error: error.to_string() }), migrated: false }
        }
    };
    // 伴生键里的目录值并回各自的任务（内存形态与拆键前完全一致，调用方无感）。
    // 旧库里目录还内联在排期行中：伴生键没有这一项时保留内联值，首次写入时再搬走。
    let mut heavy = read_heavy_values(conn);
    if !heavy.is_empty() {
        for (key, state) in stored.states.iter_mut() {
            if let Some(value) = heavy.remove(key) {
                state.value = Some(value);
            }
        }
    }
    for (key, state) in &mut stored.states {
        if source_managed(key) {
            stored.migrated |= state.use_source_backoff();
        }
        stored.migrated |= compact_operation_entry(key, state);
        // 旧形态（目录内联在排期行）：标记一次迁移，让下一次写入把它搬到伴生键。
        if is_heavy_value_key(key) && state.value.is_some() {
            stored.migrated = true;
        }
    }
    Ok(stored)
}

fn source_managed(key: &str) -> bool {
    ["updateCheck:", "pluginCatalog:", "pluginRequirement:", "pluginGithub:"]
        .iter().any(|prefix| key.starts_with(prefix))
}

/// 写排期行；大体积 `value` 同一事务里写伴生键（内容不变则跳过）。
///
/// 排期行序列化时要把大值抹掉：用一份 `value` 置 `None` 的投影，不动调用方那份。
fn write_states(conn: &Connection, file: &std::path::Path, states: &States) -> Result<(), String> {
    let heavy: HeavyValues = states
        .iter()
        .filter(|(key, state)| is_heavy_value_key(key) && state.value.is_some())
        .map(|(key, state)| (key.clone(), state.value.clone().unwrap_or(Value::Null)))
        .collect();
    let schedule_only: States = states
        .iter()
        .map(|(key, state)| {
            let mut bare = state.clone();
            if is_heavy_value_key(key) {
                bare.value = None;
            }
            (key.clone(), bare)
        })
        .collect();
    write_heavy_values(conn, file, &heavy)?;
    let text = serde_json::to_string(&schedule_only)
        .map_err(|error| format!("编码任务状态失败: {error}"))?;
    conn.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KV_KEY, text],
    )
    .map_err(|error| format!("保存任务状态失败: {error}"))?;
    Ok(())
}

fn preserve_damage(tx: &Transaction<'_>, stored: &StoredStates) -> Result<Option<String>, String> {
    let Some(damage) = &stored.damaged else { return Ok(None) };
    let snapshot = serde_json::to_string(&json!({
        "recoveredAt": logging::now_ms(),
        "error": damage.error,
        "raw": damage.raw,
        "retainedTasks": stored.states.len(),
    }))
    .map_err(|error| format!("编码损坏任务状态备份失败: {error}"))?;
    tx.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![RECOVERY_KEY, snapshot],
    )
    .map_err(|error| format!("备份损坏任务状态失败，未重置原数据: {error}"))?;
    Ok(Some(format!(
        "后台任务状态格式异常，已自动恢复，保留 {} 条有效任务；原文已备份至 kv.{RECOVERY_KEY}",
        stored.states.len(),
    )))
}

fn log_recovery(message: Option<String>) {
    if let Some(message) = message {
        logging::log_with_level("[Tasks]", &message, "warn");
    }
}

pub(super) fn read_all_shared() -> Result<Arc<States>, String> {
    let db = database()?;
    let file = db.file().to_path_buf();
    enum ReadOutcome {
        Hit(Arc<States>),
        Clean(Arc<States>),
        NeedsWrite,
    }
    let outcome = db
        .with(|conn| {
            let version = query_data_version(conn);
            if let Some(hit) = lookup_cache(&file, version) {
                return Ok::<_, String>(ReadOutcome::Hit(hit));
            }
            let stored = read_states(conn)?;
            if stored.damaged.is_none() && !stored.migrated {
                let shared = Arc::new(stored.states);
                update_cache(file.clone(), version, Arc::clone(&shared));
                return Ok(ReadOutcome::Clean(shared));
            }
            Ok(ReadOutcome::NeedsWrite)
        })
        .ok_or_else(|| "任务状态数据库不可用".to_string())??;
    match outcome {
        ReadOutcome::Hit(shared) | ReadOutcome::Clean(shared) => return Ok(shared),
        ReadOutcome::NeedsWrite => {}
    }
    let (shared, recovered) = db
        .with_mut(|conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| format!("锁定任务状态失败: {error}"))?;
            // 读锁交还后其他实例可能已修复或更新，必须在写事务内重新读取。
            let stored = read_states(&tx)?;
            let recovered = preserve_damage(&tx, &stored)?;
            if recovered.is_some() || stored.migrated {
                write_states(&tx, &file, &stored.states)?;
            }
            tx.commit().map_err(|error| format!("提交任务状态失败: {error}"))?;
            let version = query_data_version(conn);
            let shared = Arc::new(stored.states);
            update_cache(file.clone(), version, Arc::clone(&shared));
            Ok::<_, String>((shared, recovered))
        })
        .ok_or_else(|| "任务状态数据库不可用".to_string())??;
    log_recovery(recovered);
    Ok(shared)
}

pub(super) fn change(
    key: &str,
    mutate: impl FnOnce(&mut TaskState),
) -> Result<TaskState, String> {
    let db = database()?;
    let file = db.file().to_path_buf();
    let (result, recovered) = db
        .with_mut(|conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| format!("锁定任务状态失败: {error}"))?;
            let mut stored = read_states(&tx)?;
            let recovered = preserve_damage(&tx, &stored)?;
            let state = stored.states.entry(key.to_string()).or_default();
            if source_managed(key) {
                state.use_source_backoff();
            }
            mutate(state);
            compact_operation_entry(key, state);
            let result = state.clone();
            write_states(&tx, &file, &stored.states)?;
            tx.commit().map_err(|error| format!("提交任务状态失败: {error}"))?;
            let version = query_data_version(conn);
            update_cache(file.clone(), version, Arc::new(stored.states));
            Ok::<_, String>((result, recovered))
        })
        .ok_or_else(|| "任务状态数据库不可用".to_string())??;
    log_recovery(recovered);
    Ok(result)
}

pub(super) fn mutate_all(mutate: impl FnOnce(&mut States) -> bool) -> Result<bool, String> {
    let db = database()?;
    let file = db.file().to_path_buf();
    let (changed, recovered) = db
        .with_mut(|conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| format!("锁定任务状态失败: {error}"))?;
            let mut stored = read_states(&tx)?;
            let recovered = preserve_damage(&tx, &stored)?;
            let changed = mutate(&mut stored.states);
            if recovered.is_some() || stored.migrated || changed {
                write_states(&tx, &file, &stored.states)?;
                tx.commit().map_err(|error| format!("提交任务状态失败: {error}"))?;
                let version = query_data_version(conn);
                update_cache(file.clone(), version, Arc::new(stored.states));
            }
            Ok::<_, String>((changed, recovered))
        })
        .ok_or_else(|| "任务状态数据库不可用".to_string())??;
    log_recovery(recovered);
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::test_temp::TempDb;

    fn kv_value(conn: &Connection, key: &str) -> String {
        conn.query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| row.get(0))
            .expect("kv 行应当存在")
    }

    fn heavy_value() -> Value {
        json!({ "plugins": [{ "id": "demo", "icon": "data:image/png;base64,AAAA" }], "channels": { "stable": true } })
    }

    #[test]
    fn heavy_value_lives_in_sidecar_row_and_survives_heartbeat_without_rewrite() {
        crate::test_support::isolated(concat!(module_path!(), "::heavy_value_lives_in_sidecar_row_and_survives_heartbeat_without_rewrite"), || {
            let (db, _guard) = TempDb::open("task-state-sidecar");
            super::super::install(Some(db.clone()));
            let catalog_key = "pluginCatalog:https://example.invalid/api/plugins:stable";

            super::super::store_value(catalog_key, heavy_value()).expect("写入目录缓存");
            assert_eq!(super::super::read(catalog_key).expect("读取").value, Some(heavy_value()));
            assert_eq!(VALUES_WRITES.load(std::sync::atomic::Ordering::Relaxed), 1);
            db.with(|conn| {
                let schedule = kv_value(conn, KV_KEY);
                assert!(!schedule.contains("base64"), "排期行不应再携带目录图标：{schedule}");
                assert!(kv_value(conn, VALUES_KEY).contains("demo"), "目录应在伴生键里");
                Some(())
            })
            .expect("库可用");

            // 排期心跳：只动占位时间，不该再重写几百 KB 的目录。
            change("credentialMaintenance", |state| state.lease_until = 42).expect("心跳");
            change("pluginTask:demo:run:acc-1", |state| state.failures = 1).expect("心跳");
            assert_eq!(VALUES_WRITES.load(std::sync::atomic::Ordering::Relaxed), 1, "心跳不应重写伴生键");
            assert_eq!(super::super::read(catalog_key).expect("读取").value, Some(heavy_value()));

            // 目录真的变了才写。
            let mut next = heavy_value();
            next["checkedAt"] = json!(7);
            super::super::store_value(catalog_key, next.clone()).expect("刷新目录");
            assert_eq!(VALUES_WRITES.load(std::sync::atomic::Ordering::Relaxed), 2);
            assert_eq!(super::super::read(catalog_key).expect("读取").value, Some(next));
        });
    }

    #[test]
    fn legacy_inline_catalog_moves_to_sidecar_on_first_write() {
        crate::test_support::isolated(concat!(module_path!(), "::legacy_inline_catalog_moves_to_sidecar_on_first_write"), || {
            let (db, _guard) = TempDb::open("task-state-legacy");
            super::super::install(Some(db.clone()));
            let catalog_key = "pluginCommunityWasmCatalog";
            // 旧形态：目录整份内联在排期行里，伴生键不存在。
            let legacy = json!({ catalog_key: { "value": heavy_value(), "lastRunAt": 5 }, "updateCheck": { "lastRunAt": 9 } });
            db.with(|conn| {
                conn.execute("INSERT INTO kv (key, value) VALUES (?1, ?2)", params![KV_KEY, legacy.to_string()]).expect("写入旧形态");
                Some(())
            })
            .expect("库可用");

            assert_eq!(super::super::read(catalog_key).expect("读取").value, Some(heavy_value()), "旧内联值仍应读得到");
            change("updateCheck", |state| state.failures = 1).expect("任意一次排期写入");
            db.with(|conn| {
                assert!(!kv_value(conn, KV_KEY).contains("base64"), "首次写入后排期行应不再携带目录");
                assert!(kv_value(conn, VALUES_KEY).contains("demo"), "目录应已搬到伴生键");
                Some(())
            })
            .expect("库可用");
            assert_eq!(super::super::read(catalog_key).expect("读取").value, Some(heavy_value()));
            assert_eq!(super::super::read("updateCheck").expect("读取").failures, 1);
        });
    }
}
