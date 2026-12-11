//! 账号页「今日消耗积分」的采样与实时汇总。
//!
//! ── 与 `credit_snapshots`（统计报表）的分工 ─────────────────────
//! * `credit_snapshots` 面向多日历史报表，按 5 分钟节流并按天汇总，兼容 CodeArts 合计钱包
//!   与无 `creditUsed` 的剩余积分形状（WorkBuddy / Raccoon / 智谱清言等）；
//! * 本模块面向账号页「今日消耗」列：覆盖所有返回数值余额（`totalLeft` / `available`
//!   或 CodeArts 合计钱包）的提供商（WorkBuddy / CodeArts / 智谱清言 / Trae / Qoder 等），
//!   数值有变化即刻落点（手动查完余额立刻反映），并常驻当日内存缓存供余额快照接口零 SQL 读取。
//!
//! ── 算法口径 ────────────────────────────────────────────────────
//! * 带 `creditUsed`（如 CodeArts 合计钱包）：累加相邻两次 `creditUsed` 的上升量；
//!   `creditUsed` 回落视为套餐到期或重置，跳过该段并计入 `resets`（界面提示略偏低）。
//! * 通用剩余余额（无 `creditUsed`）：相邻两次余额下降量累加为今日消耗；余额上升
//!   （签到领积分 / 充值 / 新礼包到账）计入 `added`，不把加分算成负消耗。
//! * 不限额度（`unlimited: true`）与纯百分比读数（`unit: "%"` / 分窗口）跳过不记录。
//!
//! ── 数据保留与建表 ──────────────────────────────────────────────
//! 表 `account_daily_balance_samples` 使用 `CREATE TABLE IF NOT EXISTS` 幂等自建，
//! 不占 `db/schema.rs` 的 schema 版本号；只保留最近 2 天明细，旧数据自动清理。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use chrono::{Duration, Local, NaiveDate, TimeZone};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::server::core::account_store::store_util::js_truthy;
use crate::server::core::credit_snapshots::TOTAL_WALLET;
use crate::server::core::usage_records;
use crate::server::db::Db;
use crate::server::logging;

/// 同一数值未变化时，补记心跳的间隔（毫秒）。
const HEARTBEAT_MS: i64 = 30 * 60 * 1000;
/// 仅用于过滤浮点计算误差。
const EPSILON: f64 = 1e-6;
/// 返回给弹窗时间轴的最大变动节点数（不含首条基准）。
const MAX_TIMELINE_EVENTS: usize = 6;

const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS account_daily_balance_samples (
    account_id  TEXT    NOT NULL,
    day         TEXT    NOT NULL,
    ts          INTEGER NOT NULL,
    remaining   REAL    NOT NULL,
    credit_used REAL,
    unit        TEXT    NOT NULL,
    PRIMARY KEY (account_id, day, ts)
);
CREATE INDEX IF NOT EXISTS idx_account_daily_balance_day ON account_daily_balance_samples(day);";

#[derive(Debug, Clone, PartialEq)]
pub struct BalanceReading {
    pub remaining: f64,
    pub credit_used: Option<f64>,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq)]
struct DailySample {
    ts: i64,
    remaining: f64,
    credit_used: Option<f64>,
    unit: String,
}

#[derive(Debug, Clone, Default)]
struct AccountDayState {
    samples: Vec<DailySample>,
    checks: u32,
    last_seen_ts: i64,
}

#[derive(Debug, Default)]
struct DailyCache {
    day: String,
    accounts: HashMap<String, AccountDayState>,
}

static DB: OnceLock<Option<Db>> = OnceLock::new();
static CACHE: OnceLock<Mutex<DailyCache>> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(1);

fn cache_slot() -> &'static Mutex<DailyCache> {
    CACHE.get_or_init(|| Mutex::new(DailyCache::default()))
}

fn database() -> Option<&'static Db> {
    DB.get().and_then(Option::as_ref)
}

fn bump_revision() {
    REVISION.fetch_add(1, Ordering::Relaxed);
}

pub fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

/// 注入数据库句柄并加载当日缓存。
pub fn install(db: Option<Db>) {
    let _ = DB.set(db);
    reload();
}

/// 重新从数据库加载当日样本（启动、跨天、云同步恢复时调用）。
pub fn reload() {
    let now_ms = logging::now_ms();
    let today = day_key_of(now_ms);
    let loaded = load_day_from_db(&today, now_ms);
    if let Ok(mut guard) = cache_slot().lock() {
        guard.day = today;
        guard.accounts = loaded;
    }
    bump_revision();
}

/// 从归一化余额 JSON 提取可统计的余额读数。
pub fn extract_reading(usage: &Value) -> Option<BalanceReading> {
    let fields = usage.as_object()?;
    if fields.get("unlimited").map(js_truthy).unwrap_or(false) {
        return None;
    }
    let raw_unit = fields
        .get("unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw_unit == "%" {
        return None;
    }

    // 优先认 CodeArts 合计钱包（同时带精确已用量与剩余量）。
    if let Some(wallets) = fields.get("wallets").and_then(Value::as_array) {
        for wallet in wallets {
            let Some(obj) = wallet.as_object() else { continue };
            let wallet_type = obj.get("type").and_then(Value::as_str).map(str::trim);
            if wallet_type != Some(TOTAL_WALLET) {
                continue;
            }
            let Some(used) = finite(obj.get("creditUsed")) else { continue };
            let remaining = finite(obj.get("creditRemaining"))
                .or_else(|| usage_records::extract_remaining(usage).0)
                .unwrap_or(0.0);
            let unit = if raw_unit.is_empty() {
                "积分".to_string()
            } else {
                raw_unit.to_string()
            };
            return Some(BalanceReading {
                remaining,
                credit_used: Some(used),
                unit,
            });
        }
    }

    let (remaining, unlimited) = usage_records::extract_remaining(usage);
    if unlimited {
        return None;
    }
    let remaining = remaining?;
    let unit = if !raw_unit.is_empty() {
        raw_unit.to_string()
    } else if fields.contains_key("totalLeft") || fields.contains_key("credits") {
        "积分".to_string()
    } else {
        String::new()
    };
    Some(BalanceReading {
        remaining,
        credit_used: None,
        unit,
    })
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|item| item.is_finite())
}

fn round2(value: f64) -> f64 {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded.abs() < 0.005 { 0.0 } else { rounded }
}

fn day_of_local(ts: i64) -> NaiveDate {
    Local
        .timestamp_millis_opt(ts)
        .single()
        .or_else(|| Local.timestamp_millis_opt(0).single())
        .unwrap_or_else(Local::now)
        .date_naive()
}

fn day_key_of(ts: i64) -> String {
    day_of_local(ts).format("%Y-%m-%d").to_string()
}

fn day_bounds_local(day: NaiveDate) -> Option<(i64, i64)> {
    let start = day_start_local(day)?;
    let end = day_start_local(day.succ_opt()?)?;
    Some((start, end))
}

fn day_start_local(day: NaiveDate) -> Option<i64> {
    let midnight = day.and_hms_opt(0, 0, 0)?;
    Local
        .from_local_datetime(&midnight)
        .earliest()
        .or_else(|| {
            day.and_hms_opt(1, 0, 0)
                .and_then(|t| Local.from_local_datetime(&t).single())
        })
        .map(|time| time.timestamp_millis())
}

/// 记一次余额查询成功后的当日样本（由 `usage_records::write_result` 在 DB 锁外调用）。
pub fn record(account_id: &str, usage: &Value, now_ms: i64) {
    let Some(reading) = extract_reading(usage) else {
        return;
    };
    let today = day_key_of(now_ms);
    ensure_cache_day(&today, now_ms);

    let (should_persist, persist_ts, state_changed) = {
        let Ok(mut guard) = cache_slot().lock() else { return };
        if guard.day != today {
            guard.day = today.clone();
            guard.accounts.clear();
        }
        let state = guard.accounts.entry(account_id.to_string()).or_default();
        let (persist, ts, changed) = apply_reading(state, &reading, now_ms);
        (persist, ts, changed)
    };

    if should_persist {
        if let Some(db) = database() {
            let outcome = db.with_mut(|conn| {
                persist_sample(conn, account_id, &today, persist_ts, &reading)
            });
            if let Some(Err(error)) = outcome {
                logging::verbose(
                    "[DailyBurn]",
                    &format!("账号 {account_id} 今日余额样本写入失败：{error}"),
                );
            }
        }
    }

    if state_changed {
        bump_revision();
    }
}

/// 把新读数并入账号当日状态，返回 `(是否落库, 落库时间戳, 展示状态是否变化)`。
fn apply_reading(state: &mut AccountDayState, reading: &BalanceReading, now_ms: i64) -> (bool, i64, bool) {
    state.checks = state.checks.saturating_add(1);
    state.last_seen_ts = state.last_seen_ts.max(now_ms);

    let Some(last) = state.samples.last() else {
        state.samples.push(DailySample {
            ts: now_ms,
            remaining: reading.remaining,
            credit_used: reading.credit_used,
            unit: reading.unit.clone(),
        });
        return (true, now_ms, true);
    };

    let ts = if now_ms <= last.ts { last.ts + 1 } else { now_ms };
    let value_changed = (reading.remaining - last.remaining).abs() > EPSILON
        || option_changed(reading.credit_used, last.credit_used)
        || reading.unit != last.unit;

    // 数值有变立刻落库；仅有 1 条基准且再次核对时补落第 2 条（确保重启后不再退回「采样中」）；
    // 其余无变化按 HEARTBEAT_MS 节流。
    let should_append = value_changed
        || state.samples.len() == 1
        || now_ms - last.ts >= HEARTBEAT_MS;

    if should_append {
        state.samples.push(DailySample {
            ts,
            remaining: reading.remaining,
            credit_used: reading.credit_used,
            unit: reading.unit.clone(),
        });
        return (true, ts, true);
    }

    // 未追加行但最近核对时间前移了，不需要刷写库也不需要强制重算。
    (false, ts, false)
}

fn option_changed(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => (a - b).abs() > EPSILON,
        (None, None) => false,
        _ => true,
    }
}

fn persist_sample(
    conn: &rusqlite::Connection,
    account_id: &str,
    day: &str,
    ts: i64,
    reading: &BalanceReading,
) -> rusqlite::Result<()> {
    conn.execute_batch(CREATE_TABLE_SQL)?;
    conn.execute(
        "INSERT OR REPLACE INTO account_daily_balance_samples
           (account_id, day, ts, remaining, credit_used, unit)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            account_id,
            day,
            ts,
            reading.remaining,
            reading.credit_used,
            reading.unit,
        ],
    )?;
    Ok(())
}

fn ensure_cache_day(today: &str, now_ms: i64) {
    let needs_reload = cache_slot()
        .lock()
        .map(|guard| guard.day != today)
        .unwrap_or(false);
    if needs_reload {
        let loaded = load_day_from_db(today, now_ms);
        if let Ok(mut guard) = cache_slot().lock() {
            if guard.day != today {
                guard.day = today.to_string();
                guard.accounts = loaded;
                drop(guard);
                bump_revision();
            }
        }
    }
}

fn load_day_from_db(today: &str, now_ms: i64) -> HashMap<String, AccountDayState> {
    let Some(db) = database() else {
        return HashMap::new();
    };
    let outcome = db.with_mut(|conn| read_and_prune_day(conn, today, now_ms));
    match outcome {
        Some(Ok(map)) => map,
        Some(Err(error)) => {
            logging::verbose("[DailyBurn]", &format!("加载今日余额样本失败：{error}"));
            HashMap::new()
        }
        None => HashMap::new(),
    }
}

fn read_and_prune_day(
    conn: &rusqlite::Connection,
    today: &str,
    now_ms: i64,
) -> rusqlite::Result<HashMap<String, AccountDayState>> {
    conn.execute_batch(CREATE_TABLE_SQL)?;
    let cutoff = (day_of_local(now_ms) - Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let _ = conn.execute(
        "DELETE FROM account_daily_balance_samples WHERE day < ?1",
        [cutoff],
    );

    let mut out: HashMap<String, AccountDayState> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT account_id, ts, remaining, credit_used, unit
             FROM account_daily_balance_samples
             WHERE day = ?1
             ORDER BY account_id, ts",
        )?;
        let rows = stmt.query_map([today], |row| {
            Ok((
                row.get::<_, String>(0)?,
                DailySample {
                    ts: row.get(1)?,
                    remaining: row.get(2)?,
                    credit_used: row.get(3)?,
                    unit: row.get(4)?,
                },
            ))
        })?;
        for row in rows {
            let (account_id, sample) = row?;
            let state = out.entry(account_id).or_default();
            state.checks = state.checks.saturating_add(1);
            state.last_seen_ts = state.last_seen_ts.max(sample.ts);
            state.samples.push(sample);
        }
    }

    // 平滑兼容：若旧表 account_credit_snapshots 今天已有 CodeArts 合计钱包记录而本表尚无，
    // 只读补进今日内存视图，避免升级当天丢失历史读数。
    backfill_today_from_credit_snapshots(conn, now_ms, &mut out);
    Ok(out)
}

fn backfill_today_from_credit_snapshots(
    conn: &rusqlite::Connection,
    now_ms: i64,
    out: &mut HashMap<String, AccountDayState>,
) {
    let table_exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'account_credit_snapshots'",
            [],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some();
    if !table_exists {
        return;
    }
    let Some((start_ts, end_ts)) = day_bounds_local(day_of_local(now_ms)) else {
        return;
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT account_id, ts, credit_remaining, credit_used
         FROM account_credit_snapshots
         WHERE wallet_type = ?1 AND ts >= ?2 AND ts < ?3
         ORDER BY account_id, ts",
    ) else {
        return;
    };
    let Ok(rows) = stmt.query_map(params![TOTAL_WALLET, start_ts, end_ts], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, f64>(3)?,
        ))
    }) else {
        return;
    };
    let existing_keys: HashSet<String> = out.keys().cloned().collect();
    for row in rows.flatten() {
        let (account_id, ts, remaining, credit_used) = row;
        if existing_keys.contains(&account_id) {
            continue;
        }
        let state = out.entry(account_id).or_default();
        state.checks = state.checks.saturating_add(1);
        state.last_seen_ts = state.last_seen_ts.max(ts);
        state.samples.push(DailySample {
            ts,
            remaining,
            credit_used: Some(credit_used),
            unit: "积分".to_string(),
        });
    }
}

/// 清理已删除账号的当日样本（与 `usage_records::prune_orphans` 同节奏）。
pub fn prune_orphans() {
    let Some(db) = database() else { return };
    let removed = db.with_mut(|conn| {
        conn.execute_batch(CREATE_TABLE_SQL).ok()?;
        conn.execute(
            "DELETE FROM account_daily_balance_samples
             WHERE account_id NOT IN (SELECT id FROM accounts)",
            [],
        )
        .ok()
    });
    if matches!(removed, Some(Some(count)) if count > 0) {
        reload();
    }
}

/// 返回全部账号的今日消耗摘要映射（供全量 `/api/accounts/usage/snapshot` 使用）。
pub fn snapshot_all(now_ms: i64) -> Map<String, Value> {
    let today = day_key_of(now_ms);
    ensure_cache_day(&today, now_ms);
    let Ok(guard) = cache_slot().lock() else {
        return Map::new();
    };
    let mut map = Map::new();
    for (account_id, state) in &guard.accounts {
        if let Some(summary) = summarize_state(state) {
            map.insert(account_id.clone(), summary);
        }
    }
    map
}

/// 返回指定账号列表的今日消耗摘要映射（供分页/可视范围 `POST /api/accounts/usage/snapshot` 使用）。
pub fn snapshot_for_ids(ids: &[String], now_ms: i64) -> Map<String, Value> {
    let today = day_key_of(now_ms);
    ensure_cache_day(&today, now_ms);
    let Ok(guard) = cache_slot().lock() else {
        return Map::new();
    };
    let mut map = Map::new();
    for id in ids {
        if let Some(state) = guard.accounts.get(id) {
            if let Some(summary) = summarize_state(state) {
                map.insert(id.clone(), summary);
            }
        }
    }
    map
}

/// 返回一组账号的今日消耗合计（供服务端分页时的分组带汇总使用；不同单位不混加）。
pub fn group_summary(ids: &[&str], now_ms: i64) -> Value {
    let today = day_key_of(now_ms);
    ensure_cache_day(&today, now_ms);
    let Ok(guard) = cache_slot().lock() else {
        return Value::Null;
    };
    let mut used = 0.0_f64;
    let mut counted = 0_usize;
    let mut sampling = 0_usize;
    let mut low_estimate = false;
    let mut unit: Option<String> = None;

    for id in ids {
        let Some(state) = guard.accounts.get(*id) else {
            continue;
        };
        let Some(summary) = summarize_state(state) else {
            continue;
        };
        let status = summary["status"].as_str().unwrap_or("");
        let item_unit = summary["unit"].as_str().unwrap_or("").trim().to_string();
        if status == "sampling" {
            sampling += 1;
            if unit.is_none() && !item_unit.is_empty() {
                unit = Some(item_unit);
            }
            continue;
        }
        if status != "normal" {
            continue;
        }
        match (&unit, item_unit.is_empty()) {
            (Some(existing), false) if existing != &item_unit => continue,
            (None, false) => unit = Some(item_unit),
            _ => {}
        }
        used += summary["used"].as_f64().unwrap_or(0.0);
        if summary["resets"].as_u64().unwrap_or(0) > 0 {
            low_estimate = true;
        }
        counted += 1;
    }

    if counted == 0 && sampling == 0 {
        return Value::Null;
    }
    json!({
        "used": round2(used),
        "counted": counted,
        "sampling": sampling,
        "total": ids.len(),
        "unit": unit.unwrap_or_default(),
        "lowEstimate": low_estimate,
    })
}

fn summarize_state(state: &AccountDayState) -> Option<Value> {
    let last = state.samples.last()?;
    let active_unit = &last.unit;
    // 若当天中途发生过单位变更，仅取最后一段同单位子序列，避免跨单位相减。
    let mut start_idx = state.samples.len() - 1;
    while start_idx > 0 && state.samples[start_idx - 1].unit == *active_unit {
        start_idx -= 1;
    }
    let slice = &state.samples[start_idx..];
    let first = slice.first()?;
    let current = slice.last()?;
    let current_at = state.last_seen_ts.max(current.ts);

    if slice.len() < 2 && state.checks < 2 {
        return Some(json!({
            "status": "sampling",
            "used": 0.0,
            "added": 0.0,
            "resets": 0,
            "unit": active_unit,
            "firstAt": first.ts,
            "firstBalance": round2(first.remaining),
            "currentAt": current_at,
            "currentBalance": round2(current.remaining),
            "samples": [
                { "at": first.ts, "kind": "first", "balance": round2(first.remaining) }
            ]
        }));
    }

    let mut used = 0.0_f64;
    let mut added = 0.0_f64;
    let mut resets = 0_u32;
    let mut changes: Vec<Value> = Vec::new();

    for pair in slice.windows(2) {
        let prev = &pair[0];
        let curr = &pair[1];
        match (prev.credit_used, curr.credit_used) {
            (Some(prev_used), Some(curr_used)) => {
                let delta_used = curr_used - prev_used;
                if delta_used > EPSILON {
                    used += delta_used;
                    let implied_gain = (curr.remaining - prev.remaining) + delta_used;
                    if implied_gain > EPSILON {
                        added += implied_gain;
                    }
                    changes.push(json!({
                        "at": curr.ts,
                        "kind": "burn",
                        "delta": -round2(delta_used),
                        "balance": round2(curr.remaining),
                    }));
                } else if delta_used < -EPSILON {
                    resets += 1;
                    changes.push(json!({
                        "at": curr.ts,
                        "kind": "reset",
                        "balance": round2(curr.remaining),
                    }));
                } else {
                    let delta_rem = curr.remaining - prev.remaining;
                    if delta_rem > EPSILON {
                        added += delta_rem;
                        changes.push(json!({
                            "at": curr.ts,
                            "kind": "gain",
                            "delta": round2(delta_rem),
                            "balance": round2(curr.remaining),
                        }));
                    }
                }
            }
            _ => {
                let delta_rem = curr.remaining - prev.remaining;
                if delta_rem < -EPSILON {
                    let burn = -delta_rem;
                    used += burn;
                    changes.push(json!({
                        "at": curr.ts,
                        "kind": "burn",
                        "delta": -round2(burn),
                        "balance": round2(curr.remaining),
                    }));
                } else if delta_rem > EPSILON {
                    added += delta_rem;
                    changes.push(json!({
                        "at": curr.ts,
                        "kind": "gain",
                        "delta": round2(delta_rem),
                        "balance": round2(curr.remaining),
                    }));
                }
            }
        }
    }

    let mut timeline = Vec::with_capacity(MAX_TIMELINE_EVENTS + 2);
    timeline.push(json!({
        "at": first.ts,
        "kind": "first",
        "balance": round2(first.remaining),
    }));
    if changes.len() > MAX_TIMELINE_EVENTS {
        timeline.extend(changes.drain(changes.len() - MAX_TIMELINE_EVENTS..));
    } else {
        timeline.extend(changes);
    }
    if timeline.len() == 1 && current_at > first.ts {
        timeline.push(json!({
            "at": current_at,
            "kind": "unchanged",
            "balance": round2(current.remaining),
        }));
    }

    Some(json!({
        "status": "normal",
        "used": round2(used),
        "added": round2(added),
        "resets": resets,
        "unit": active_unit,
        "firstAt": first.ts,
        "firstBalance": round2(first.remaining),
        "currentAt": current_at,
        "currentBalance": round2(current.remaining),
        "samples": timeline,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(remaining: f64, credit_used: Option<f64>, unit: &str) -> BalanceReading {
        BalanceReading {
            remaining,
            credit_used,
            unit: unit.to_string(),
        }
    }

    #[test]
    fn extracts_workbuddy_and_generic_and_codearts_readings() {
        let wb = json!({ "totalLeft": 4320.5, "credits": [{ "remain": 4320.5 }] });
        assert_eq!(extract_reading(&wb), Some(reading(4320.5, None, "积分")));

        let zhipu = json!({ "available": 71145.0, "unit": "积分" });
        assert_eq!(extract_reading(&zhipu), Some(reading(71145.0, None, "积分")));

        let codearts = json!({
            "available": 5172.5,
            "unit": "积分",
            "wallets": [
                { "type": TOTAL_WALLET, "creditUsed": 342.8, "creditRemaining": 5172.5, "creditTotal": 8500.0 }
            ]
        });
        assert_eq!(extract_reading(&codearts), Some(reading(5172.5, Some(342.8), "积分")));

        // 跳过无限额、百分比和纯窗口读数
        assert_eq!(extract_reading(&json!({ "unlimited": true, "available": 100 })), None);
        assert_eq!(extract_reading(&json!({ "available": 80, "unit": "%" })), None);
        assert_eq!(extract_reading(&json!({ "windows": [{ "remainingPercent": 84 }] })), None);
    }

    #[test]
    fn excludes_checkin_gains_when_summing_daily_burn() {
        let mut state = AccountDayState::default();
        let base = 1_764_806_700_000_i64;
        apply_reading(&mut state, &reading(4448.5, None, "积分"), base);
        let first = summarize_state(&state).unwrap();
        assert_eq!(first["status"], "sampling");

        // 签到 +100
        apply_reading(&mut state, &reading(4548.5, None, "积分"), base + 60_000);
        // 消费 -136.5
        apply_reading(&mut state, &reading(4412.0, None, "积分"), base + 120_000);
        // 消费 -92
        apply_reading(&mut state, &reading(4320.0, None, "积分"), base + 180_000);

        let summary = summarize_state(&state).unwrap();
        assert_eq!(summary["status"], "normal");
        assert_eq!(summary["used"].as_f64(), Some(228.5));
        assert_eq!(summary["added"].as_f64(), Some(100.0));
        assert_eq!(summary["resets"].as_u64(), Some(0));
        assert_eq!(summary["firstBalance"].as_f64(), Some(4448.5));
        assert_eq!(summary["currentBalance"].as_f64(), Some(4320.0));
    }

    #[test]
    fn tracks_codearts_resets_without_negative_burn() {
        let mut state = AccountDayState::default();
        let base = 1_764_806_700_000_i64;
        apply_reading(&mut state, &reading(8835.0, Some(100.0), "积分"), base);
        apply_reading(&mut state, &reading(8790.0, Some(145.0), "积分"), base + 60_000);
        // 套餐到期导致 creditUsed 回落
        apply_reading(&mut state, &reading(8690.0, Some(45.0), "积分"), base + 120_000);
        apply_reading(&mut state, &reading(8640.0, Some(95.0), "积分"), base + 180_000);

        let summary = summarize_state(&state).unwrap();
        assert_eq!(summary["status"], "normal");
        assert_eq!(summary["used"].as_f64(), Some(95.0));
        assert_eq!(summary["resets"].as_u64(), Some(1));
    }

    #[test]
    fn transitions_from_sampling_to_zero_burn_after_second_unchanged_check() {
        let mut state = AccountDayState::default();
        let base = 1_764_806_700_000_i64;
        let (persist1, _, _) = apply_reading(&mut state, &reading(900.0, None, "积分"), base);
        assert!(persist1);
        assert_eq!(summarize_state(&state).unwrap()["status"], "sampling");

        let (persist2, _, _) = apply_reading(&mut state, &reading(900.0, None, "积分"), base + 60_000);
        assert!(persist2);
        let summary = summarize_state(&state).unwrap();
        assert_eq!(summary["status"], "normal");
        assert_eq!(summary["used"].as_f64(), Some(0.0));
        assert_eq!(summary["samples"].as_array().unwrap().len(), 2);

        // 第三次无变化且在心跳间隔内不重复写盘
        let (persist3, _, _) = apply_reading(&mut state, &reading(900.0, None, "积分"), base + 120_000);
        assert!(!persist3);
    }

    #[test]
    fn persists_and_prunes_older_days() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let now = Local::now().timestamp_millis();
        let today = day_key_of(now);
        let three_days_ago = (day_of_local(now) - Duration::days(3))
            .format("%Y-%m-%d")
            .to_string();

        persist_sample(&conn, "a1", &three_days_ago, now - 3 * 86_400_000, &reading(500.0, None, "积分")).unwrap();
        persist_sample(&conn, "a1", &today, now - 120_000, &reading(400.0, None, "积分")).unwrap();
        persist_sample(&conn, "a1", &today, now - 60_000, &reading(350.0, None, "积分")).unwrap();

        let loaded = read_and_prune_day(&conn, &today, now).unwrap();
        let summary = summarize_state(loaded.get("a1").unwrap()).unwrap();
        assert_eq!(summary["used"].as_f64(), Some(50.0));

        let remaining_old: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM account_daily_balance_samples WHERE day = ?1",
                [three_days_ago],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining_old, 0);
    }
}
