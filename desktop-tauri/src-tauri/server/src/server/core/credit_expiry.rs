//! 积分消耗报表「使用 vs 过期」拆分底座。
//!
//! ── 为什么需要独立拆分 ────────────────────────────────────────
//! 仅返回剩余余额（`balance:remaining`）的提供商（AutoClaw / 智谱清言 / WorkBuddy /
//! Trae / Qoder / ModelScope 等）在免费或签到赠送的限时积分到期清零时，剩余余额同样会
//! 下降。单纯按「相邻快照余额下降量」统计会把过期清零误算成调用消耗。
//!
//! ── 三层识别策略（按精度从高到低，始终保证 全部 = 使用 + 过期）────────
//! 1. **写入时上游明示过期**（精确到包 / 流水）：
//!    - 显式过期流水（如智谱清言 `credits[]` 里 `amount < 0` 且名称含「过期」/ `expire`）；
//!    - 带到期时间的余额包（`credits[].expireAt` / `quotaSources[].expiresAt`）：到点消失或
//!      余额归零且 `used` 未同步增加时，按原剩余量记入过期。
//! 2. **写入时内存活跃度判定**（零 SQL 开销，支持同日「先过期、后使用」精准拆分）：
//!    - 进程内追踪每个账号最近一次非测试请求时间；若进程已持续运行超过结算缓冲期且
//!      `[prev_ts - SETTLE_LAG_MS, now_ms]` 内该账号无任何真实请求，直接将本次未解释的余额
//!      下降标记为过期。
//! 3. **读取 / 汇总时日报兜底**（覆盖所有历史快照及重启后的首段窗口，30 天扫描 < 1ms）：
//!    - 读 `request_daily.account_stats`（已排除 `is_test = 1` 的签到保活与模型测试）：
//!      账号当天无真实请求（且跨零点 30 分钟内也无前一天延迟结算的可能）时，未标记的
//!      `balance:remaining` 下降归入 `credit_expired`，否则归入 `credit_used`。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::core::account_store::store_util::js_truthy;

/// 过滤浮点计算误差。
const EPSILON: f64 = 1e-6;
/// 上游扣费结算缓冲期（线上实测 WorkBuddy 最大延迟 ~16 分钟，留足 60 分钟余量）。
pub(crate) const SETTLE_LAG_MS: i64 = 60 * 60 * 1000;
/// 跨零点延迟结算缓冲期：次日 00:00–00:30 内的下降可沿用前一天活跃度。
const MIDNIGHT_SETTLE_MS: i64 = 30 * 60 * 1000;
/// 上游与本机时钟偏差容忍窗口（5 分钟）。
const CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
/// 仅跟踪未来 7 天内即将到期的积分包，控制状态 JSON 体积。
const TRACK_HORIZON_MS: i64 = 7 * 86_400_000;
/// 已处理过期流水事件键的最大保留数。
const MAX_SEEN_EVENTS: usize = 32;

const CREATE_EXPIRY_STATE_SQL: &str = "CREATE TABLE IF NOT EXISTS account_credit_expiry_state (
    account_id TEXT PRIMARY KEY,
    state_json TEXT NOT NULL
);";

const META_MIGRATION_KEY: &str = "expiry_split_v1";

/// 进程启动并开始记录内存活跃请求的时间戳（0 表示未初始化，单测直写快照时不误触发）。
static TRACKER_READY_SINCE_MS: AtomicI64 = AtomicI64::new(0);
static LAST_REAL_REQUEST_MS: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();

fn last_request_map() -> &'static Mutex<HashMap<String, i64>> {
    LAST_REAL_REQUEST_MS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 标记服务端已启动，开启进程内实时请求活跃度追踪。
pub fn mark_runtime_ready(now_ms: i64) {
    if now_ms > 0 {
        TRACKER_READY_SINCE_MS.store(now_ms, Ordering::Relaxed);
    }
}

/// 记录一次非测试真实请求的账号活跃时间（仅写内存，纳秒级）。
pub fn note_real_request(account_id: &str, ts_ms: i64) {
    let id = account_id.trim();
    if id.is_empty() || ts_ms <= 0 {
        return;
    }
    if let Ok(mut guard) = last_request_map().lock() {
        let slot = guard.entry(id.to_string()).or_insert(0);
        if ts_ms > *slot {
            *slot = ts_ms;
        }
    }
}

/// 进程持续覆盖了整段 `[prev_ts - SETTLE_LAG_MS, now_ms]` 且该账号无任何真实请求时返回 `true`。
pub(crate) fn had_no_recent_request_in_memory(account_id: &str, prev_ts: i64, now_ms: i64) -> bool {
    let ready_since = TRACKER_READY_SINCE_MS.load(Ordering::Relaxed);
    if ready_since <= 0 || now_ms < prev_ts || prev_ts < ready_since + SETTLE_LAG_MS {
        return false;
    }
    let last_ts = last_request_map()
        .lock()
        .ok()
        .and_then(|guard| guard.get(account_id).copied());
    match last_ts {
        Some(ts) => ts < prev_ts - SETTLE_LAG_MS,
        None => true,
    }
}

/// 幂等补齐 `credit_expired` 列与状态表（不碰 `db/schema.rs` 版本链）。
pub(crate) fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "account_credit_snapshots", "credit_expired", "REAL NOT NULL DEFAULT 0.0")?;
    ensure_column(conn, "account_credit_daily", "credit_expired", "REAL NOT NULL DEFAULT 0.0")?;
    conn.execute_batch(CREATE_EXPIRY_STATE_SQL)?;
    Ok(())
}

fn ensure_column(conn: &Connection, table: &str, column: &str, def: &str) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name == column);
    if !exists {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {def}"), [])?;
    }
    Ok(())
}

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
}

/// 一次性历史数据迁移：将旧版未区分「使用/过期」的已汇总日期重新打开等待按新口径重算；
/// 明细已被 90 天裁剪掉的极旧日期则按 `request_daily` 做兜底归类。
pub(crate) fn migrate_expiry_split_once(
    conn: &Connection,
    now_ms: i64,
    day_of: impl Fn(i64) -> NaiveDate,
) -> rusqlite::Result<()> {
    let done: bool = conn
        .query_row(
            "SELECT 1 FROM account_credit_meta WHERE key = ?1",
            [META_MIGRATION_KEY],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if done {
        return Ok(());
    }
    let apply = |c: &Connection| -> rusqlite::Result<()> {
        let earliest_ts: Option<i64> =
            c.query_row("SELECT MIN(ts) FROM account_credit_snapshots", [], |row| row.get(0))?;
        if let Some(ts) = earliest_ts {
            let earliest_key = day_of(ts).format("%Y-%m-%d").to_string();
            // 清掉明细尚在的旧汇总行及标记，让下一轮汇总/现算按新口径重算（使用 vs 过期）
            c.execute("DELETE FROM account_credit_daily WHERE day >= ?1", [&earliest_key])?;
            c.execute("DELETE FROM account_credit_daily_days WHERE day >= ?1", [&earliest_key])?;
            reclassify_pruned_daily_rows(c, Some(&earliest_key))?;
        } else {
            reclassify_pruned_daily_rows(c, None)?;
        }
        c.execute(
            "INSERT OR REPLACE INTO account_credit_meta (key, value) VALUES (?1, ?2)",
            params![META_MIGRATION_KEY, now_ms.to_string()],
        )?;
        Ok(())
    };
    if conn.is_autocommit() {
        let tx = conn.unchecked_transaction()?;
        apply(&tx)?;
        tx.commit()?;
    } else {
        apply(conn)?;
    }
    Ok(())
}

/// 对明细已被裁剪的历史汇总行（极少数超过 90 天的旧行），结合 `request_daily` 将零请求的
/// 非合计钱包消耗归类到 `credit_expired`。
fn reclassify_pruned_daily_rows(conn: &Connection, before_day: Option<&str>) -> rusqlite::Result<()> {
    if !table_exists(conn, "request_daily")? {
        return Ok(());
    }
    let total_wallet_accounts: HashSet<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT account_id FROM account_credit_snapshots WHERE wallet_type = ?1",
        )?;
        let items = stmt
            .query_map([crate::server::core::credit_snapshots::TOTAL_WALLET], |row| row.get(0))?
            .filter_map(Result::ok)
            .collect();
        items
    };
    let rows: Vec<(String, String, f64)> = match before_day {
        Some(day) => {
            let mut stmt = conn.prepare(
                "SELECT account_id, day, credit_used FROM account_credit_daily \
                 WHERE day < ?1 AND credit_used > 0 AND credit_expired = 0",
            )?;
            let items = stmt
                .query_map([day], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            items
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT account_id, day, credit_used FROM account_credit_daily \
                 WHERE credit_used > 0 AND credit_expired = 0",
            )?;
            let items = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            items
        }
    };
    if rows.is_empty() {
        return Ok(());
    }
    let mut day_cache: HashMap<String, HashSet<String>> = HashMap::new();
    let mut update = conn.prepare_cached(
        "UPDATE account_credit_daily SET credit_expired = ?1, credit_used = 0.0 \
         WHERE account_id = ?2 AND day = ?3",
    )?;
    for (account_id, day, credit_used) in rows {
        if total_wallet_accounts.contains(&account_id) {
            continue;
        }
        let active = match day_cache.entry(day.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(active_accounts_on_day_key(conn, &day)?)
            }
        };
        if !active.contains(&account_id) {
            update.execute(params![credit_used, account_id, day])?;
        }
    }
    Ok(())
}

// ─── 日报活跃度读取（0.1ms 级）─────────────────────────────────

/// 某一天内有真实调用的账号集合（当日 + 前一日，用于跨零点延迟结算缓冲）。
#[derive(Debug, Default)]
pub(crate) struct DayActiveAccounts {
    today: HashSet<String>,
    yesterday: HashSet<String>,
}

impl DayActiveAccounts {
    /// 判断 `account_id` 在当天 `curr_ts` 时刻是否应视为有真实调用活动。
    pub(crate) fn is_active_at(&self, account_id: &str, curr_ts: i64, day_start_ts: i64) -> bool {
        if self.today.contains(account_id) {
            return true;
        }
        curr_ts >= day_start_ts
            && curr_ts - day_start_ts <= MIDNIGHT_SETTLE_MS
            && self.yesterday.contains(account_id)
    }
}

pub(crate) fn load_day_active_accounts(
    conn: &Connection,
    day: NaiveDate,
) -> rusqlite::Result<DayActiveAccounts> {
    if !table_exists(conn, "request_daily")? {
        return Ok(DayActiveAccounts::default());
    }
    let today_key = day.format("%Y-%m-%d").to_string();
    let today = active_accounts_on_day_key(conn, &today_key)?;
    let yesterday = match day.pred_opt() {
        Some(prev) => active_accounts_on_day_key(conn, &prev.format("%Y-%m-%d").to_string())?,
        None => HashSet::new(),
    };
    Ok(DayActiveAccounts { today, yesterday })
}

fn active_accounts_on_day_key(conn: &Connection, day_key: &str) -> rusqlite::Result<HashSet<String>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT account_stats FROM request_daily WHERE date = ?1",
            [day_key],
            |row| row.get(0),
        )
        .optional()?;
    let mut out = HashSet::new();
    let Some(text) = raw else { return Ok(out) };
    let Ok(items) = serde_json::from_str::<Vec<Value>>(&text) else {
        return Ok(out);
    };
    for item in items {
        let Some(id) = item
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let requests = item.get("requests").and_then(Value::as_i64).unwrap_or(0);
        let successful = item.get("successful").and_then(Value::as_i64).unwrap_or(0);
        let tokens = item.get("tokens").and_then(Value::as_i64).unwrap_or(0);
        // `request_daily` 已过滤 `is_test = 1`；再排除全部报错且 0 token 的坏账号调用。
        if requests > 0 && (successful > 0 || tokens > 0) {
            out.insert(id.to_string());
        }
    }
    Ok(out)
}

// ─── 写入时上游明示过期追踪 ──────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ExpiryTrackState {
    last_ts: i64,
    pending_expired: f64,
    seen_events: Vec<String>,
    tracked_packs: Vec<TrackedPack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct TrackedPack {
    key: String,
    expire_at: i64,
    remain: f64,
    used: Option<f64>,
}

struct ExpiryLedgerEvent {
    key: String,
    at: i64,
    amount: f64,
}

/// 在写入（或节流跳过）`balance:remaining` 快照时，结合当前 `usage` JSON 与进程内存活跃度
/// 计算应标注在本次快照上的 `credit_expired`。
pub(crate) fn observe_balance_expiry(
    conn: &Connection,
    account_id: &str,
    usage: Option<&Value>,
    now_ms: i64,
    last_sample: Option<(i64, f64, f64)>,
    curr_remaining: f64,
    same_local_day: bool,
    will_write_snapshot: bool,
) -> rusqlite::Result<f64> {
    let mut state = load_state(conn, account_id)?;
    let original_state = state.clone();
    let prev_ts = if state.last_ts > 0 {
        Some(state.last_ts)
    } else {
        last_sample.map(|(ts, _, _)| ts)
    };

    if let Some(usage) = usage {
        let mut delta_explicit = 0.0;

        // 1. 显式过期流水（如智谱清言 `{"name":"积分过期","amount":-200,"at":...,"record":true}`）
        let events = extract_expiry_ledger_events(usage);
        for event in events {
            if state.seen_events.iter().any(|seen| seen == &event.key) {
                continue;
            }
            if let Some(after_ts) = prev_ts {
                if event.at > after_ts && event.at <= now_ms + CLOCK_SKEW_MS {
                    delta_explicit += event.amount;
                }
            }
            state.seen_events.push(event.key);
        }
        if state.seen_events.len() > MAX_SEEN_EVENTS {
            let drain = state.seen_events.len() - MAX_SEEN_EVENTS;
            state.seen_events.drain(0..drain);
        }

        // 2. 带到期时间的余额包（WorkBuddy / Trae / MiniMax Code 等）
        let current_packs = extract_expiring_packs(usage);
        let current_by_key: HashMap<&str, &TrackedPack> =
            current_packs.iter().map(|pack| (pack.key.as_str(), pack)).collect();
        if let Some(after_ts) = prev_ts {
            for prev_pack in &state.tracked_packs {
                if prev_pack.remain <= EPSILON {
                    continue;
                }
                let crossed_expiry = prev_pack.expire_at <= now_ms + CLOCK_SKEW_MS
                    && prev_pack.expire_at >= after_ts - CLOCK_SKEW_MS;
                if !crossed_expiry {
                    continue;
                }
                match current_by_key.get(prev_pack.key.as_str()) {
                    None => {
                        delta_explicit += prev_pack.remain;
                    }
                    Some(curr_pack) => {
                        let rem_drop = prev_pack.remain - curr_pack.remain;
                        if rem_drop > EPSILON {
                            let used_rise = match (prev_pack.used, curr_pack.used) {
                                (Some(pu), Some(cu)) if cu > pu => cu - pu,
                                _ => 0.0,
                            };
                            let unexplained = (rem_drop - used_rise).max(0.0);
                            if unexplained > EPSILON {
                                delta_explicit += unexplained;
                            }
                        }
                    }
                }
            }
        }
        state.tracked_packs = current_packs
            .into_iter()
            .filter(|pack| {
                pack.remain > EPSILON
                    && pack.expire_at > now_ms - CLOCK_SKEW_MS
                    && pack.expire_at <= now_ms + TRACK_HORIZON_MS
            })
            .collect();
        if delta_explicit > EPSILON {
            state.pending_expired += delta_explicit;
        }
        state.last_ts = now_ms;
    }

    let stamped = if will_write_snapshot {
        let drop = last_sample
            .map(|(_, _, prev_rem)| (prev_rem - curr_remaining).max(0.0))
            .unwrap_or(0.0);
        let mut expired = if drop > EPSILON {
            state.pending_expired.min(drop)
        } else {
            0.0
        };
        if same_local_day && drop - expired > EPSILON {
            if let Some((prev_ts, _, _)) = last_sample {
                if had_no_recent_request_in_memory(account_id, prev_ts, now_ms) {
                    expired = drop;
                }
            }
        }
        state.pending_expired = 0.0;
        expired
    } else {
        0.0
    };

    let has_worthwhile_state = !state.seen_events.is_empty()
        || !state.tracked_packs.is_empty()
        || state.pending_expired > EPSILON;
    if state != original_state {
        if has_worthwhile_state {
            save_state(conn, account_id, &state)?;
        } else if original_state != ExpiryTrackState::default() {
            conn.execute(
                "DELETE FROM account_credit_expiry_state WHERE account_id = ?1",
                [account_id],
            )?;
        }
    }
    Ok(stamped)
}

fn load_state(conn: &Connection, account_id: &str) -> rusqlite::Result<ExpiryTrackState> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT state_json FROM account_credit_expiry_state WHERE account_id = ?1",
            [account_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw
        .as_deref()
        .and_then(|text| serde_json::from_str::<ExpiryTrackState>(text).ok())
        .unwrap_or_default())
}

fn save_state(conn: &Connection, account_id: &str, state: &ExpiryTrackState) -> rusqlite::Result<()> {
    let text = serde_json::to_string(state).unwrap_or_else(|_| "{}".to_string());
    conn.execute(
        "INSERT OR REPLACE INTO account_credit_expiry_state (account_id, state_json) VALUES (?1, ?2)",
        params![account_id, text],
    )?;
    Ok(())
}

fn extract_expiry_ledger_events(usage: &Value) -> Vec<ExpiryLedgerEvent> {
    let Some(credits) = usage.get("credits").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in credits {
        let Some(obj) = item.as_object() else { continue };
        let Some(amount) = obj.get("amount").and_then(Value::as_f64).filter(|v| v.is_finite() && *v < -EPSILON) else {
            continue;
        };
        let Some(at) = obj.get("at").and_then(parse_ts_ms) else {
            continue;
        };
        let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let lower = name.to_ascii_lowercase();
        let is_expiry = name.contains("过期") || name.contains("到期") || lower.contains("expir");
        if !is_expiry {
            continue;
        }
        let positive = -amount;
        let key = format!("{at}:{:.4}:{name}", positive);
        out.push(ExpiryLedgerEvent { key, at, amount: positive });
    }
    out
}

fn extract_expiring_packs(usage: &Value) -> Vec<TrackedPack> {
    let mut out = Vec::new();
    if let Some(credits) = usage.get("credits").and_then(Value::as_array) {
        for item in credits {
            let Some(obj) = item.as_object() else { continue };
            // 流水记录（如智谱清言 `record: true`）走显式过期流水，不按余额包重复计。
            if obj.get("record").map(js_truthy).unwrap_or(false) {
                continue;
            }
            let Some(expire_at) = obj.get("expireAt").or_else(|| obj.get("expiresAt")).and_then(parse_ts_ms) else {
                continue;
            };
            let Some(remain) = obj.get("remain").and_then(Value::as_f64).filter(|v| v.is_finite()) else {
                continue;
            };
            let used = obj.get("used").and_then(Value::as_f64).filter(|v| v.is_finite());
            let grant_at = obj.get("grantAt").or_else(|| obj.get("startAt")).and_then(parse_ts_ms).unwrap_or(0);
            let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();
            let total = obj.get("total").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0);
            let key = format!("c:{expire_at}:{grant_at}:{total:.2}:{name}");
            out.push(TrackedPack { key, expire_at, remain, used });
        }
    }
    if let Some(sources) = usage.get("quotaSources").and_then(Value::as_array) {
        for source in sources {
            let Some(obj) = source.as_object() else { continue };
            let Some(expire_at) = obj.get("expiresAt").or_else(|| obj.get("expireAt")).and_then(parse_ts_ms) else {
                continue;
            };
            let Some(remain) = obj
                .get("expiresAmount")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > EPSILON)
            else {
                continue;
            };
            let id = obj.get("id").and_then(Value::as_str).unwrap_or("").trim();
            let key = format!("q:{id}:{expire_at}");
            out.push(TrackedPack { key, expire_at, remain, used: None });
        }
    }
    out
}

fn parse_ts_ms(value: &Value) -> Option<i64> {
    let raw = value
        .as_i64()
        .or_else(|| value.as_f64().filter(|v| v.is_finite()).map(|v| v as i64))?;
    if raw <= 0 {
        return None;
    }
    Some(if raw < 10_000_000_000 { raw * 1000 } else { raw })
}
