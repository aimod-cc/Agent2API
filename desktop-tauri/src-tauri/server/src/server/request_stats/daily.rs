//! `request_daily` 表（按天聚合）的**行级 SQL** —— 从 `sql.rs` 拆出的一支。
//!
//! ── 为什么独立成文件 ────────────────────────────────────────
//! `sql.rs` 同时装明细（`requests`）与聚合（`request_daily`）两张表的语句，
//! 「进行中行」与「原始正文」两轮改造后行数越过 800。聚合那一支天然自洽：
//! 一套列顺序常量、一对编解码、一组读-改-写语句，与明细侧唯一的耦合是
//! 「都在 `Db` 那把锁里跑」。拆开后 `sql.rs` 专注明细，本文件专注聚合 ——
//! 「聚合行的每个字段只由 `fold_into_daily` 累加而来」这条不变式的语句侧
//! 全部落点就在这一个文件（可见性同为 `pub(super)`，调用方与拆分前相同）。
//!
//! ── 三个 JSON 列为什么整体读写 ──────────────────────────────
//! `model_tokens` / `provider_stats` / `account_stats` 是 JSON 数组文本，
//! 累计必须**先读出整行、在 Rust 里累加、再整行写回**（见 `sql.rs` 模块头的
//! 「聚合行的读-改-写」）：总量列与三个维度列是同一批字段，增量 UPDATE 只
//! 推进总量会让「各维之和 = 当天总量」变成两处维护。一天只有一行、数组通常
//! 几十条，一个事务里读-改-写的代价可以接受。

use std::collections::{BTreeMap, HashMap};

use rusqlite::{params, Connection};

use super::record::{AccountAccum, DailyEntry, ModelAccum, ProviderAccum};
use super::source::{ApiKeyAccum, ClientAccum, ClientIpAccum};

/// `request_daily` 的列顺序（所有 SELECT 都按这个顺序取，`decode_daily`
/// 依赖它；不写 `SELECT *` 的理由同 `sql::REQUEST_COLUMNS`）
const DAILY_COLUMNS: &str = "date, requests, successful, tokens, cache_hit_tokens, \
     cache_input_tokens, model_tokens, provider_stats, account_stats, client_stats, api_key_stats, \
     source_stats_version, cost_usd, unpriced_requests, client_ip_stats";

/// JSON 数组列 → `Vec<T>`。解析失败或内容不是数组时退化成空表。
///
/// 与旧实现读文件时的取向一致（坏行跳过、坏字段回落）：这三个列是**整体读写**
/// 的补充维度，一个坏值不该让整天的报表读不出来 —— 退化成空表只是那一维少一段，
/// 而总量列还在。
fn decode_accum<T: serde::de::DeserializeOwned>(text: &str) -> Vec<T> {
    serde_json::from_str(text).unwrap_or_default()
}

/// JSON 数组列 ← `Vec<T>`。序列化失败给 `'[]'`（与 DDL 的默认值同一形态，
/// 于是「这一列没有数据」在库里只有一种表示）。
fn encode_accum<T: serde::Serialize>(items: &[T]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_string())
}

/// 行 → `DailyEntry`
fn decode_daily(row: &rusqlite::Row<'_>) -> rusqlite::Result<DailyEntry> {
    let model_tokens: String = row.get(6)?;
    let provider_stats: String = row.get(7)?;
    let account_stats: String = row.get(8)?;
    Ok(DailyEntry {
        date: row.get(0)?,
        requests: row.get(1)?,
        successful: row.get(2)?,
        tokens: row.get(3)?,
        cache_hit_tokens: row.get(4)?,
        cache_input_tokens: row.get(5)?,
        model_tokens: decode_accum::<ModelAccum>(&model_tokens),
        provider_stats: decode_accum::<ProviderAccum>(&provider_stats),
        account_stats: decode_accum::<AccountAccum>(&account_stats),
        client_stats: decode_accum::<ClientAccum>(&row.get::<_, String>(9)?),
        client_ip_stats: decode_accum::<ClientIpAccum>(&row.get::<_, Option<String>>(14)?.unwrap_or_default()),
        api_key_stats: decode_accum::<ApiKeyAccum>(&row.get::<_, String>(10)?),
        source_stats_version: row.get(11)?,
        cost_usd: row.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
        unpriced_requests: row.get::<_, Option<i64>>(13)?.unwrap_or(0),
    })
}

/// 仅读取来源明细视图（`view=sourceDetail`）所需的 8 个轻量列，跳过模型 / 提供商 / 账号 / IP 等
/// 无关 JSON 列解析；当 `range` 给定 `[start, end]` 时按主键 `date` 只读目标区间，避免每次
/// 读出并反序列化整张 `request_daily` 表。
pub(super) fn select_daily_sources(
    conn: &Connection,
    range: Option<(&str, &str)>,
) -> rusqlite::Result<BTreeMap<String, DailyEntry>> {
    const SOURCE_COLUMNS: &str = "date, requests, successful, tokens, client_stats, api_key_stats, cost_usd, unpriced_requests";
    let mut out = BTreeMap::new();
    let decode = |row: &rusqlite::Row<'_>| -> rusqlite::Result<DailyEntry> {
        let mut day = DailyEntry::new(row.get(0)?);
        day.requests = row.get(1)?;
        day.successful = row.get(2)?;
        day.tokens = row.get(3)?;
        day.client_stats = decode_accum::<ClientAccum>(&row.get::<_, String>(4)?);
        day.api_key_stats = decode_accum::<ApiKeyAccum>(&row.get::<_, String>(5)?);
        day.cost_usd = row.get::<_, Option<f64>>(6)?.unwrap_or(0.0);
        day.unpriced_requests = row.get::<_, Option<i64>>(7)?.unwrap_or(0);
        Ok(day)
    };
    if let Some((start, end)) = range {
        let sql = format!(
            "SELECT {SOURCE_COLUMNS} FROM request_daily WHERE date >= ?1 AND date <= ?2 ORDER BY date ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            let day = decode(row)?;
            out.insert(day.date.clone(), day);
        }
    } else {
        let sql = format!("SELECT {SOURCE_COLUMNS} FROM request_daily ORDER BY date ASC");
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let day = decode(row)?;
            out.insert(day.date.clone(), day);
        }
    }
    Ok(out)
}

/// 供筛选下拉排序使用的按日累计频次（仅反序列化键与 `requests`，跳过所有嵌套明细数组）。
#[derive(Default)]
pub(super) struct DailyFilterCounts {
    pub models: HashMap<String, i64>,
    pub providers: HashMap<String, i64>,
    pub clients: HashMap<String, i64>,
    pub api_keys: HashMap<(String, String), i64>,
}

#[derive(serde::Deserialize)]
struct ModelCountRow {
    #[serde(default)]
    model: String,
    #[serde(default)]
    requests: i64,
}

#[derive(serde::Deserialize)]
struct ProviderCountRow {
    #[serde(default)]
    provider: String,
    #[serde(default)]
    requests: i64,
}

#[derive(serde::Deserialize)]
struct ClientCountRow {
    #[serde(default)]
    client: String,
    #[serde(default)]
    requests: i64,
}

#[derive(serde::Deserialize)]
struct ApiKeyCountRow {
    #[serde(rename = "apiKeySource", default)]
    source: String,
    #[serde(rename = "apiKeyId", default)]
    id: String,
    #[serde(default)]
    requests: i64,
}

pub(super) fn select_filter_counts(conn: &Connection) -> rusqlite::Result<DailyFilterCounts> {
    let mut stmt = conn.prepare(
        "SELECT model_tokens, provider_stats, client_stats, api_key_stats FROM request_daily",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = DailyFilterCounts::default();
    while let Some(row) = rows.next()? {
        let models_json: String = row.get(0)?;
        for item in decode_accum::<ModelCountRow>(&models_json) {
            if !item.model.is_empty() && item.requests > 0 {
                *out.models.entry(item.model).or_default() += item.requests;
            }
        }
        let providers_json: String = row.get(1)?;
        for item in decode_accum::<ProviderCountRow>(&providers_json) {
            if !item.provider.is_empty() && item.requests > 0 {
                *out.providers.entry(item.provider).or_default() += item.requests;
            }
        }
        let clients_json: String = row.get(2)?;
        for item in decode_accum::<ClientCountRow>(&clients_json) {
            if !item.client.is_empty() && item.requests > 0 {
                *out.clients.entry(item.client).or_default() += item.requests;
            }
        }
        let keys_json: String = row.get(3)?;
        for item in decode_accum::<ApiKeyCountRow>(&keys_json) {
            if item.requests > 0 {
                *out.api_keys.entry((item.source, item.id)).or_default() += item.requests;
            }
        }
    }
    Ok(out)
}

/// 全部聚合行 → `BTreeMap`（报表的纯函数要的就是这个形状）。
///
/// 「聚合寿命独立于明细」这条契约在这里成立：报表的区间统计只读这张表，
/// 明细被手动清理之后历史曲线不会出现空洞。
pub(super) fn select_daily_map(conn: &Connection) -> rusqlite::Result<BTreeMap<String, DailyEntry>> {
    let sql = format!("SELECT {DAILY_COLUMNS} FROM request_daily ORDER BY date ASC");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut out = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let day = decode_daily(row)?;
        out.insert(day.date.clone(), day);
    }
    Ok(out)
}

/// 取某一天的聚合行（`record` 的读-改-写的「读」）
pub(super) fn select_daily_row(
    conn: &Connection,
    date: &str,
) -> rusqlite::Result<Option<DailyEntry>> {
    let sql = format!("SELECT {DAILY_COLUMNS} FROM request_daily WHERE date = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![date])?;
    match rows.next()? {
        Some(row) => Ok(Some(decode_daily(row)?)),
        None => Ok(None),
    }
}

pub(super) fn request_count(conn: &Connection, date: &str) -> rusqlite::Result<i64> {
    use rusqlite::OptionalExtension;
    conn.query_row("SELECT requests FROM request_daily WHERE date = ?1", [date], |row| row.get(0))
        .optional().map(|count| count.unwrap_or(0))
}

/// 整行写入（存在即覆盖）。
///
/// `date` 是主键，所以「同一天重复记账」天然是覆盖而不是插入两行 ——
/// 这正是选它当主键的理由（见 `schema.rs`）。三个 JSON 列由
/// [`encode_accum`] 编码，总量列直接取 `DailyEntry` 的字段值。
pub(super) fn upsert_daily(conn: &Connection, day: &DailyEntry) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO request_daily (date, requests, successful, tokens, cache_hit_tokens, \
         cache_input_tokens, model_tokens, provider_stats, account_stats, client_stats, api_key_stats, \
         source_stats_version, cost_usd, unpriced_requests, client_ip_stats) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
         ON CONFLICT(date) DO UPDATE SET requests = excluded.requests, \
         successful = excluded.successful, tokens = excluded.tokens, \
         cache_hit_tokens = excluded.cache_hit_tokens, \
         cache_input_tokens = excluded.cache_input_tokens, \
         model_tokens = excluded.model_tokens, provider_stats = excluded.provider_stats, \
         account_stats = excluded.account_stats, client_stats = excluded.client_stats, \
         api_key_stats = excluded.api_key_stats, source_stats_version = excluded.source_stats_version, \
         cost_usd = excluded.cost_usd, unpriced_requests = excluded.unpriced_requests, \
         client_ip_stats = excluded.client_ip_stats",
        params![
            day.date,
            day.requests,
            day.successful,
            day.tokens,
            day.cache_hit_tokens,
            day.cache_input_tokens,
            encode_accum(&day.model_tokens),
            encode_accum(&day.provider_stats),
            encode_accum(&day.account_stats),
            encode_accum(&day.client_stats),
            encode_accum(&day.api_key_stats),
            day.source_stats_version,
            day.cost_usd,
            day.unpriced_requests,
            encode_accum(&day.client_ip_stats),
        ],
    )?;
    Ok(())
}

/// 删掉某一天的聚合行（重算后发现那天一条明细都不剩）
pub(super) fn delete_daily(conn: &Connection, date: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM request_daily WHERE date = ?1", params![date])
}

/// 删掉 `date < cutoff_key` 的聚合行（时间维度保留；定长日期串字典序即时间序）。
/// 保留期裁剪用：`record` 每次记账与 `prune` 都走它（边界由调用方算好传入）。
pub(super) fn delete_daily_before(conn: &Connection, cutoff_key: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM request_daily WHERE date < ?1", params![cutoff_key])
}

/// 聚合行数（存储概况的 `dailyDays` 读数）
pub(super) fn count_daily(conn: &Connection) -> rusqlite::Result<usize> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM request_daily", [], |row| row.get(0))?;
    Ok(count.max(0) as usize)
}

/// 清空全部聚合行（`clear()` 用）
pub(super) fn delete_all_daily(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM request_daily", [])
}

/// 为历史日报中尚未记录 `provider` 的账号补查所属提供商：
/// 先查 `accounts` 表（主键定位，覆盖已启用及插件停用/隐藏的账号），
/// 未命中时再按 `idx_requests_account_ts` 查最近一条带提供商的明细（覆盖已删除账号）。
pub(super) fn resolve_account_providers(
    conn: &Connection,
    account_ids: &[String],
) -> rusqlite::Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    if account_ids.is_empty() {
        return Ok(out);
    }
    let mut stmt_account = conn
        .prepare("SELECT provider FROM accounts WHERE id = ?1 LIMIT 1")
        .ok();
    let mut stmt_request = conn
        .prepare(
            "SELECT provider FROM requests \
             WHERE account_id = ?1 AND provider <> '' AND provider <> 'local-direct' \
             ORDER BY ts DESC LIMIT 1",
        )
        .ok();
    for id in account_ids {
        let trimmed = id.trim();
        if trimmed.is_empty() || out.contains_key(trimmed) {
            continue;
        }
        let from_account = stmt_account.as_mut().and_then(|stmt| {
            stmt.query_row(params![trimmed], |row| row.get::<_, String>(0))
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty() && value != "local-direct")
        });
        if let Some(provider) = from_account {
            out.insert(trimmed.to_string(), provider);
            continue;
        }
        let from_request = stmt_request.as_mut().and_then(|stmt| {
            stmt.query_row(params![trimmed], |row| row.get::<_, String>(0))
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty() && value != "local-direct")
        });
        if let Some(provider) = from_request {
            out.insert(trimmed.to_string(), provider);
        }
    }
    Ok(out)
}
