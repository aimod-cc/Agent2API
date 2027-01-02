//! 积分余额快照：把余额查询结果里的积分钱包记成时间序列，并按天汇总成积分报表。
//!
//! 为什么要存：上游按积分计费（CodeArts / WorkBuddy），但请求响应只回 token
//! 不回积分（`requests.credit` 只有上游主动上报才有），宿主侧也没有积分单价。
//! 唯一可靠的来源是**余额差分**：相邻两条快照之间某账号 `creditUsed` 的上升量
//! 之和，就是这段时间的积分消耗。要做到这一点，余额就不能只留「最新一行」。
//!
//! ── 两层：明细 + 按天汇总（与请求报表的 `requests` / `request_daily` 同一架构）──
//! * `account_credit_snapshots`：明细。**不是每次余额查询都记**。2026-11-27 线上实测：
//!   148 个账号每分钟各 4 行 = 76.7 万行 / 天，每行连同主键索引 309 字节 = 237 MB / 天，
//!   90 天就是 21 GB。规则是「变了就记，但两条之间至少隔 [`MIN_GAP_MS`]；没变每
//!   [`HEARTBEAT_MS`] 记一条」—— 每次上升迟早都有一条样本记下它，按天的合计不受
//!   影响，行数降到约十分之一。
//! * `account_credit_daily`：过了零点的日子各汇总成「每账号每天一行」，由
//!   [`refresh_daily_rollup`] 从明细算出来、幂等。报表读它 + 「今天」的明细现算，
//!   所以不管选多长的区间，每次读的都不超过一万多行 + 一天的明细。
//!   明细按 [`RETENTION_DAYS`] 裁剪；汇总表不裁（148 个账号一年约 5 万行）。
//!
//! 已知的误差（都是低估，不会多算）：零点前后那一步不归任何一天（最多 5 分钟的
//! 消耗）；一次重置之后 5 分钟内已用量就超过重置前水平的话，那一步会被看成普通的
//! 上升（线上 4 小时内 3 次回落，一次都没有出现这种情况）。
//!
//! 刻意**不走 schema 版本链**（`db/schema.rs` 的 `apply_version`）：版本号是
//! 上游的序列，分支自己占一个号会在合并时与上游撞（库已是 37、上游代码也
//! 是 37，上游的 v37 迁移就被静默跳过；或库比上游新，二进制拒绝启动）。
//! 表用 `CREATE TABLE IF NOT EXISTS` 幂等自建，对上游的 diff 最小。

use serde_json::Value;

use crate::server::core::account_store::store_util::js_truthy;
use crate::server::core::credit_expiry::{self, DayActiveAccounts};
use crate::server::core::usage_records;

/// 明细表名。建表 / 写入 / 裁剪共用。
pub const TABLE: &str = "account_credit_snapshots";

/// 明细保留天数。报表能看的区间不受它限制（过完的日子都在汇总表里）；
/// 明细只用于「今天」的现算和事后核对。
pub const RETENTION_DAYS: i64 = 90;

/// 余额**有变化**时，两条明细之间的最小间隔（毫秒）。变化不会丢：到点后的第一条
/// 样本带着这段时间的全部上升量（差分只看相邻两条，不看中间查了多少次）。
pub const MIN_GAP_MS: i64 = 5 * 60 * 1000;

/// 余额**没有变化**时的记录间隔（毫秒）。它不为算消耗，只为了让「重置」当天就被
/// 看见、让闲置账号每天都有样本 —— 否则一天只有一条变化样本的日子会被标成「不完整」。
pub const HEARTBEAT_MS: i64 = 30 * 60 * 1000;

/// 报表优先统计的合计钱包（带累计已用量）。已对线上数据核实它等于三个子钱包之和
/// （`usageOnDemand / Bonus / BasicPackageCredit`），所以只取它一个就不会重复计。
pub const TOTAL_WALLET: &str = "meter:usageTotalPackageCredit";

/// 仅返回剩余余额、无累计已用量（`creditUsed`）的提供商使用的合成钱包类型。
/// 报表按相邻快照的 `credit_remaining` 下降量之和算消耗，余额上升（签到 / 充值 / 礼包）不计入。
pub const BALANCE_WALLET: &str = "balance:remaining";

/// 过滤浮点计算误差。
const EPSILON: f64 = 1e-6;

/// 一条积分钱包快照（数值全是积分单位）。
#[derive(Debug, Clone, PartialEq)]
pub struct CreditSnapshot {
    pub wallet_type: String,
    pub credit_used: f64,
    pub credit_remaining: f64,
    pub credit_total: f64,
}

/// 从余额查询结果里提取积分快照行。
///
/// 优先认带 `creditUsed` 的 `wallets[]`（如 CodeArts 合计钱包）；若没有可用的
/// `creditUsed` 钱包，则回退提取非积分单位之外的剩余积分（排除百分比、货币、token、
/// 次数、时长等非积分单位，支持 `totalLeft` / `available` / 单来源 / `wallets[].balance`；
/// 脚本插件顶层 `available: null`、余额只在 `quotaSources` / `windows` 里的形状，
/// 在恰好一个有效积分源时也认），记为 [`BALANCE_WALLET`]，由报表按相邻快照剩余
/// 余额的下降量累加消耗。
/// 数值不是有限数的（NaN / 缺失）整条跳过，不写 0 进去冒充「用完了」。
pub fn extract_wallets(usage: &Value) -> Vec<CreditSnapshot> {
    let mut out = Vec::new();
    if let Some(wallets) = usage.get("wallets").and_then(Value::as_array) {
        for wallet in wallets {
            let Some(wallet) = wallet.as_object() else { continue };
            let wallet_unit = wallet.get("unit").and_then(Value::as_str).unwrap_or("");
            if is_non_credit_unit(wallet_unit) {
                continue;
            }
            let Some(credit_used) = finite(wallet.get("creditUsed")) else { continue };
            // 已用量在就认这条；剩余 / 总量缺失时记 0.0 而不是跳过 —— 差分只用已用量，
            // 不能因为上游少给一个字段就丢掉整条可用的样本。
            let credit_remaining = finite(wallet.get("creditRemaining")).unwrap_or(0.0);
            let credit_total = finite(wallet.get("creditTotal")).unwrap_or(0.0);
            let wallet_type = wallet
                .get("type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("default")
                .to_string();
            out.push(CreditSnapshot {
                wallet_type,
                credit_used,
                credit_remaining,
                credit_total,
            });
        }
    }
    if !out.is_empty() {
        return out;
    }
    if let Some(remaining) = extract_remaining_balance(usage) {
        out.push(CreditSnapshot {
            wallet_type: BALANCE_WALLET.to_string(),
            credit_used: 0.0,
            credit_remaining: remaining,
            credit_total: 0.0,
        });
    }
    out
}

/// 从无 `creditUsed` 的余额形状里提取可统计的剩余积分。
/// 跳过无限额以及非积分单位（如百分比、货币、token、次数、时长等），避免把非积分余额混入积分报表。
fn extract_remaining_balance(usage: &Value) -> Option<f64> {
    let fields = usage.as_object()?;
    if fields.get("unlimited").map(js_truthy).unwrap_or(false) {
        return None;
    }
    let unit = usage_records::extract_unit(usage);
    if is_non_credit_unit(&unit) {
        return None;
    }
    let (remaining, unlimited) = usage_records::extract_remaining(usage);
    if unlimited {
        return None;
    }
    if let Some(value) = remaining {
        return Some(value);
    }
    // 脚本插件（raccoon-plugin / trae-cn / codearts-plugin / officeace-plugin 等）的
    // 归一化报告（`usageReport`）在插件没报顶层余额时恒写 `available: null`，数字只挂在
    // `quotaSources[]` / `windows[]` 里 —— 而 `extract_remaining` 见到 `available` 键
    // （哪怕值是 null）就提前返回，走不到它自己的兜底链，这些渠道永远记不上快照。
    // 在「尊重显式 null」之前加一条白名单式窄回退：恰好一个有效积分源才认，认不出
    // 仍走下面的显式 null / `wallets[]` 兜底，不扩大其余形状的语义。
    // 只在 `available` **显式为 null** 时启用：脚本插件的报告恒带该键（null 或数字），
    // 键缺省的形状留给原有兜底链，不为「缺省」再多开一条口子。
    if matches!(fields.get("available"), Some(Value::Null)) {
        if let Some(value) = single_script_credit_balance(fields) {
            return Some(value);
        }
    }
    // 插件显式声明 `available: null`（如纯百分比/窗口制订阅）时尊重声明，不强行兜底。
    if matches!(fields.get("available"), Some(Value::Null)) {
        return None;
    }
    // 兜底：部分上游只在 `wallets[]` 里给 `balance` / `creditRemaining`（如 Raccoon）。
    let wallets = fields.get("wallets").and_then(Value::as_array)?;
    let mut sum = 0.0;
    let mut matched = false;
    for wallet in wallets {
        let Some(obj) = wallet.as_object() else { continue };
        let wallet_unit = obj.get("unit").and_then(Value::as_str).unwrap_or("");
        if is_non_credit_unit(wallet_unit) {
            continue;
        }
        let Some(balance) = finite(obj.get("balance")).or_else(|| finite(obj.get("creditRemaining"))) else {
            continue;
        };
        sum += balance;
        matched = true;
    }
    matched.then_some(sum)
}

/// 脚本插件窄回退：从 `quotaSources[]` / `windows[]` 里找**恰好一个**可统计的积分余额。
///
/// 判据与 `plugin_host/script/host/reports.mjs` 的 `buildQuotaSources` 产出对齐：
///   - `quotaSources[]` 非空时只看它（它就是非 aside 窗口的派生视图），缺失或为空才
///     回退原始 `windows[]`；两份数据同源，不混着数；
///   - 排除 `localOnly` / `localEstimate`（本地估算不是上游余额）、`aside`（仅展示窗口）、
///     `routingAside`（池窗口：`reports.mjs` 会把带 `pool` 的窗口改写成
///     `aside: false` + `routingAside: true`，它因此会进 `quotaSources`，不排掉会把
///     每日回满的池子当总余额记账）与 `unlimited`（无上限没有可差分余额）；
///   - `quotaSources[]` 不带 `aside` / `routingAside` 标记（`buildQuotaSources` 只拷数值
///     字段），按 `window:<key>` 回查同名 `windows` 项补齐这两条判据；
///   - 候选按「有效积分源」过滤后必须**恰好一个**：多个来源分不清哪个是总余额，
///     不猜也不相加；
///   - 单位必须非空且不是百分比 / 货币 / token / 次数 / 时长。窗口的 `unit` 可能是
///     空串（`buildQuotaSources` 对没申报单位的数字窗口就是空串）—— 空单位连计量
///     口径都没有，宁可漏记也不把 token 数、调用次数当积分记进报表；
///   - `remaining` 必须是有限数字：纯百分比窗口（只有 `remainingPercent`、
///     `remaining` 为 null）只是比例，不能当余额；
///   - 不排除带 `resetsAt` 的窗口：线上 trae-cn 的 `Credits`、codearts 的 `总积分` 这类
///     真余额本身就带重置 / 到期时刻，按 rolling 排掉会把本次要修的渠道一起漏掉。
fn single_script_credit_balance(fields: &serde_json::Map<String, Value>) -> Option<f64> {
    let windows = fields.get("windows").and_then(Value::as_array);
    // 池窗口在 windows 里挂着 routingAside / aside 标记，quotaSources 的 id 是
    // `window:<key>`，按 key 回查就能把进了 quotaSources 的池窗口也排掉。
    let mut pool_keys: Vec<&str> = Vec::new();
    for window in windows.into_iter().flatten() {
        let Some(window) = window.as_object() else { continue };
        let pooled = window.get("routingAside").and_then(Value::as_bool) == Some(true)
            || window.get("aside").and_then(Value::as_bool) == Some(true);
        if pooled {
            if let Some(key) = window.get("key").and_then(Value::as_str) {
                pool_keys.push(key);
            }
        }
    }
    let valid = |row: &serde_json::Map<String, Value>| -> Option<f64> {
        if row.get("localOnly").and_then(Value::as_bool) == Some(true)
            || row.get("localEstimate").and_then(Value::as_bool) == Some(true)
            || row.get("aside").and_then(Value::as_bool) == Some(true)
            || row.get("routingAside").and_then(Value::as_bool) == Some(true)
            || row.get("unlimited").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        let unit = row.get("unit").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if unit.is_empty() || is_non_credit_unit(unit) {
            return None;
        }
        finite(row.get("remaining"))
    };
    let rows: &[Value] = match fields.get("quotaSources").and_then(Value::as_array) {
        Some(sources) if !sources.is_empty() => sources,
        _ => windows?,
    };
    let mut found: Option<f64> = None;
    for row in rows {
        let Some(row) = row.as_object() else { continue };
        let from_pool = row
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| id.strip_prefix("window:"))
            .is_some_and(|key| pool_keys.contains(&key));
        if from_pool {
            continue;
        }
        if let Some(value) = valid(row) {
            // 已经认过一条：再冒出第二条有效积分源就分不清谁是总余额，整条放弃。
            if found.is_some() {
                return None;
            }
            found = Some(value);
        }
    }
    found
}

fn is_non_credit_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "%" | "percent"
            | "百分比"
            | "$"
            | "usd"
            | "¥"
            | "￥"
            | "cny"
            | "rmb"
            | "€"
            | "eur"
            | "元"
            | "美元"
            | "token"
            | "tokens"
            | "次"
            | "次数"
            | "条"
            | "request"
            | "requests"
            | "req"
            | "reqs"
            | "call"
            | "calls"
            | "time"
            | "times"
            | "秒"
            | "sec"
            | "secs"
            | "second"
            | "seconds"
            | "分钟"
            | "min"
            | "mins"
            | "minute"
            | "minutes"
            | "小时"
            | "hr"
            | "hrs"
            | "hour"
            | "hours"
    )
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|value| value.is_finite())
}

fn primary_snapshot(snapshots: &[CreditSnapshot]) -> Option<&CreditSnapshot> {
    snapshots
        .iter()
        .find(|snapshot| snapshot.wallet_type == TOTAL_WALLET)
        .or_else(|| snapshots.iter().find(|snapshot| snapshot.wallet_type == BALANCE_WALLET))
}

// ─── 落库 ──────────────────────────────────────────────────────

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;

use chrono::{Duration, Local, NaiveDate, TimeZone};
use rusqlite::params;
use serde_json::json;

use crate::server::db::Db;
use crate::server::logging;

/// 建表语句。幂等：已存在时什么都不做。
///
/// 明细的主键含 `ts`：同一账号同一钱包一个时刻一行。`(account_id, wallet_type, ts)`
/// 的主键索引覆盖「某账号某钱包某段时间按时间取相邻两条」的查询；单独的 `ts` 索引给
/// 裁剪和「最早一条」用。
///
/// `account_credit_seen` 是「有过合计钱包快照的账号」名册：按天取数时逐账号走主键
/// 索引（不排序、不扫全表），名册就是账号清单的来源。`account_credit_daily` 是按天
/// 汇总，`account_credit_daily_days` 记哪些日子已经汇总过，`account_credit_meta` 记
/// 一次性的迁移标记（名册补登记做过没有）。
const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS account_credit_snapshots (
    account_id       TEXT    NOT NULL,
    wallet_type      TEXT    NOT NULL,
    ts               INTEGER NOT NULL,
    credit_used      REAL    NOT NULL,
    credit_remaining REAL    NOT NULL,
    credit_total     REAL    NOT NULL,
    credit_expired   REAL    NOT NULL DEFAULT 0.0,
    PRIMARY KEY (account_id, wallet_type, ts)
);
CREATE INDEX IF NOT EXISTS idx_account_credit_snapshots_ts ON account_credit_snapshots(ts);
CREATE TABLE IF NOT EXISTS account_credit_seen (
    account_id TEXT    PRIMARY KEY,
    first_ts   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS account_credit_daily (
    account_id     TEXT    NOT NULL,
    day            TEXT    NOT NULL,
    credit_used    REAL    NOT NULL,
    credit_expired REAL    NOT NULL DEFAULT 0.0,
    resets         INTEGER NOT NULL,
    samples        INTEGER NOT NULL,
    PRIMARY KEY (account_id, day)
);
CREATE TABLE IF NOT EXISTS account_credit_daily_days (
    day TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS account_credit_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);";

fn ensure_tables(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(CREATE_TABLE_SQL)?;
    credit_expiry::ensure_schema(conn)
}

static DB: OnceLock<Option<Db>> = OnceLock::new();

/// 注入数据库句柄（与 `usage_records::install` 同一模式、同一个库）。
pub fn install(db: Option<Db>) {
    if db.is_some() {
        credit_expiry::mark_runtime_ready(Local::now().timestamp_millis());
    }
    let _ = DB.set(db);
}

fn database() -> Option<&'static Db> {
    DB.get().and_then(Option::as_ref)
}

/// 记一次余额查询成功的快照：每个积分钱包一行。没有 `wallets[]`（或都缺已用量）
/// 时什么都不写——余额查询每分钟对 149 个账号各跑一次，没有钱包的账号每次都会
/// 落在这里，不能让它们去碰库。
///
/// 不是每次都落行：读数没变、离上一条又不到间隔的，见 [`should_write`]。
///
/// 失败不向上冒泡：快照是统计用途，写不进去只该少一条样本，不该影响余额查询
/// 本身（那关系到选路）。
pub fn record(account_id: &str, usage: &Value, now_ms: i64) {
    let snapshots = extract_wallets(usage);
    if snapshots.is_empty() {
        return;
    }
    let Some(db) = database() else { return };
    let outcome = db.with(|conn| write_snapshots_with_usage(conn, account_id, &snapshots, Some(usage), now_ms));
    if let Some(Err(error)) = outcome {
        logging::verbose("[Credits]", &format!("账号 {account_id} 积分快照写入失败：{error}"));
    }
}

/// 把一批快照写进库（建表 → 判断要不要记 → 逐行写入 → 顺手裁剪、按天汇总）。
/// 拆出来是为了能用临时库直接测。
///
/// 建表每次都执行：`CREATE TABLE IF NOT EXISTS` 对已存在的表只是一次 schema 查找
/// （微秒级），比维护一个「表已就绪」的进程级标志简单，也不会在换库 / 测试里出错。
#[cfg(test)]
fn write_snapshots(
    conn: &rusqlite::Connection,
    account_id: &str,
    snapshots: &[CreditSnapshot],
    now_ms: i64,
) -> rusqlite::Result<()> {
    write_snapshots_with_usage(conn, account_id, snapshots, None, now_ms)
}

fn write_snapshots_with_usage(
    conn: &rusqlite::Connection,
    account_id: &str,
    snapshots: &[CreditSnapshot],
    usage: Option<&Value>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    ensure_tables(conn)?;
    let primary = primary_snapshot(snapshots);
    let last_sample = match primary {
        Some(primary) => last_wallet_sample(conn, account_id, &primary.wallet_type)?,
        None => None,
    };
    let will_write = should_write_from_last(primary, last_sample, now_ms);
    let balance_expired = match primary {
        Some(primary) if primary.wallet_type == BALANCE_WALLET => {
            let same_local_day = last_sample
                .is_some_and(|(last_ts, _, _)| day_of_local(last_ts) == day_of_local(now_ms));
            credit_expiry::observe_balance_expiry(
                conn,
                account_id,
                usage,
                now_ms,
                last_sample,
                primary.credit_remaining,
                same_local_day,
                will_write,
            )?
        }
        _ => 0.0,
    };
    if !will_write {
        return Ok(());
    }
    for snapshot in snapshots {
        let credit_expired = if snapshot.wallet_type == BALANCE_WALLET { balance_expired } else { 0.0 };
        conn.execute(
            "INSERT OR REPLACE INTO account_credit_snapshots
               (account_id, wallet_type, ts, credit_used, credit_remaining, credit_total, credit_expired)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                account_id,
                snapshot.wallet_type,
                now_ms,
                snapshot.credit_used,
                snapshot.credit_remaining,
                snapshot.credit_total,
                credit_expired,
            ],
        )?;
    }
    // 名册：有合计钱包或剩余余额快照就登记，首次时刻取明细里最早的一条（主键索引上的
    // MIN 是一次定位，不是扫描）。INSERT OR IGNORE：登记过的账号不动。
    if let Some(primary) = primary {
        conn.execute(
            "INSERT OR IGNORE INTO account_credit_seen (account_id, first_ts) \
             VALUES (?1, (SELECT MIN(ts) FROM account_credit_snapshots \
                          WHERE account_id = ?1 AND wallet_type = ?2))",
            params![account_id, primary.wallet_type],
        )?;
    }
    // 裁剪：只删**已经成功汇总**的完整日期对应的明细。如果汇总没跟上（每轮最多 7 天），
    // 未汇总的明细必须保留到成功汇总后再删——否则历史报表会永久少算。
    prune_rolled(conn, now_ms)?;
    reopen_rolled_days(conn, now_ms)?;
    rollup_if_due(conn, now_ms, &NEXT_ROLLUP_MS);
    Ok(())
}

/// 样本落在了**已经汇总过**的日子里：撤掉那一天及之后的「已汇总」标记，让下一轮
/// [`refresh_daily_rollup`] 按新的明细重算（`INSERT OR REPLACE`，重算是幂等的）。
///
/// 正常不会发生 —— 样本的时间戳就是写入那一刻，永远落在「今天」；只有系统时钟被
/// 往回拨过了零点才会出现。不处理的话那一天的汇总就悄悄少算，事后看不出来。
fn reopen_rolled_days(conn: &rusqlite::Connection, now_ms: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM account_credit_daily_days WHERE day >= ?1",
        [date_key(day_of_local(now_ms))],
    )
}

/// 这次余额查询要不要落快照。以合计钱包的已用量或合成钱包的剩余余额为准（报表只认它）：
///
/// * 这个账号还没有对应主钱包的明细 → 记（第一次见到它）；
/// * 读数变了 → 离上一条满 [`MIN_GAP_MS`] 才记。中间几次查询的变化不会丢，
///   到点那条样本带着全部差值；
/// * 读数没变 → 每 [`HEARTBEAT_MS`] 记一条。
///
/// 快照里没有合计钱包也没有剩余余额钱包的（报表用不上）不判断，照旧每次都记。
fn should_write_from_last(
    primary: Option<&CreditSnapshot>,
    last: Option<(i64, f64, f64)>,
    now_ms: i64,
) -> bool {
    let Some(primary) = primary else {
        return true;
    };
    let Some((last_ts, last_used, last_remaining)) = last else {
        return true;
    };
    let since_last = now_ms - last_ts;
    let unchanged = if primary.wallet_type == BALANCE_WALLET {
        (last_remaining - primary.credit_remaining).abs() <= EPSILON
    } else {
        last_used == primary.credit_used
    };
    if unchanged {
        since_last >= HEARTBEAT_MS
    } else {
        since_last >= MIN_GAP_MS
    }
}

const LAST_TOTAL_SQL: &str = "SELECT ts, credit_used, credit_remaining FROM account_credit_snapshots \
     WHERE account_id = ?1 AND wallet_type = ?2 ORDER BY ts DESC LIMIT 1";

/// 某账号指定钱包的最后一条明细 `(时间戳, 已用积分, 剩余积分)`；没有时为 `None`。
/// 走主键索引 `(account_id, wallet_type, ts)` 倒着取第一条，不排序。
fn last_wallet_sample(
    conn: &rusqlite::Connection,
    account_id: &str,
    wallet_type: &str,
) -> rusqlite::Result<Option<(i64, f64, f64)>> {
    conn.query_row(LAST_TOTAL_SQL, params![account_id, wallet_type], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .optional()
}

/// 删掉已成功汇总的完整日期对应的明细（保留期 [`RETENTION_DAYS`] 以内的也不删，
/// 因为汇总表只按天存，明细对「今天」的现算和事后核对还有用）。
///
/// 只删「已汇总」标记存在且已过期的日子：如果汇总没跟上（每轮最多 7 天），
/// 未汇总的明细保留到成功汇总后再删。这样历史报表不会永久少算。
fn prune_rolled(conn: &rusqlite::Connection, now_ms: i64) -> rusqlite::Result<usize> {
    let today = day_of_local(now_ms);
    let cutoff = today - Duration::days(RETENTION_DAYS);
    // 找到所有已汇总且已过期的日子
    let mut stmt = conn.prepare_cached(
        "SELECT day FROM account_credit_daily_days WHERE day < ?1",
    )?;
    let days: Vec<String> = stmt.query_map([date_key(cutoff)], |row| row.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    if days.is_empty() {
        return Ok(0);
    }
    // 逐日删除（走主键索引，不扫全表）
    let mut total = 0;
    for day in days {
        let Some(date) = parse_day(&day) else { continue };
        let Some((start, end)) = day_bounds(date) else { continue };
        total += conn.execute(
            "DELETE FROM account_credit_snapshots WHERE ts >= ?1 AND ts < ?2",
            params![start, end],
        )?;
    }
    Ok(total)
}

/// 下一次允许做「按天汇总」的时刻（毫秒），进程内有效；真正的进度记在库里的
/// `account_credit_daily_days`，重启不丢。
static NEXT_ROLLUP_MS: AtomicI64 = AtomicI64::new(0);

/// 按天汇总的检查间隔（毫秒）。没有新过完的日子时一次检查只查两三次索引；
/// 失败也要隔这么久再试，不会每次写入都去撞。
const ROLLUP_INTERVAL_MS: i64 = 10 * 60 * 1000;

/// 一轮最多汇总多少天。明细很久没人汇总时（面板长期没打开）分几轮追上，
/// 单次持锁时间有上限；报表请求那一路也调它，所以第一次打开报表就能补齐。
const ROLLUP_BATCH_DAYS: usize = 7;

/// 落库路径上的汇总节拍：到了间隔才做一轮。`next` 由调用方传入（生产是
/// [`NEXT_ROLLUP_MS`]），测试可以传自己的。
fn rollup_if_due(conn: &rusqlite::Connection, now_ms: i64, next: &AtomicI64) {
    if now_ms < next.load(Ordering::Relaxed) {
        return;
    }
    next.store(now_ms + ROLLUP_INTERVAL_MS, Ordering::Relaxed);
    if let Err(error) = refresh_daily_rollup(conn, now_ms) {
        logging::verbose("[Credits]", &format!("积分按天汇总失败：{error}"));
    }
}

// ─── 报表（读侧）──────────────────────────────────────────────

use rusqlite::OptionalExtension as _;

/// 某个账号某一天的积分读数。
#[derive(Debug, Clone, PartialEq)]
pub struct DayUsage {
    /// 这一天实际使用消耗的积分。
    pub credit_used: f64,
    /// 这一天到期过期的积分（不含实际调用扣减）。
    pub credit_expired: f64,
    /// `creditUsed` 在这一天里出现**下降**的次数。正常只增不减；下降说明上游收走了一份
    /// 到期套餐（总额同步减少；线上实测每份 100 积分）或重置了额度 ——
    /// 上一条之后到这一条之间的消耗算不出来，当天的数只能当下限看（不到到期套餐的
    /// 已用量，最多几分钟的消耗）。充值只抬高余额和总额，不会让已用量下降，不影响读数。
    pub resets: u32,
    /// 这一天只有一条快照：没有可相减的相邻两条，`credit_used` 恒为 0，
    /// 但那不代表「没消耗」。
    pub partial: bool,
}

#[cfg(test)]
fn daily_usage(samples: &[(i64, f64)], day_of: impl Fn(i64) -> NaiveDate) -> BTreeMap<NaiveDate, DayUsage> {
    let points: Vec<(i64, f64, f64, f64)> = samples.iter().map(|&(ts, used)| (ts, used, 0.0, 0.0)).collect();
    daily_usage_from_used_series(&points, day_of)
}

/// 把一个账号按时间升序排好的合计钱包快照 `(ts, used, remaining, total)` 按天分桶，
/// 逐日算出使用消耗与套餐到期过期积分。
fn daily_usage_from_used_series(
    samples: &[(i64, f64, f64, f64)],
    day_of: impl Fn(i64) -> NaiveDate,
) -> BTreeMap<NaiveDate, DayUsage> {
    let mut out: BTreeMap<NaiveDate, DayUsage> = BTreeMap::new();
    let mut counts: BTreeMap<NaiveDate, usize> = BTreeMap::new();
    let mut previous: Option<(NaiveDate, f64, f64, f64)> = None;
    for &(ts, used, remaining, total) in samples {
        let day = day_of(ts);
        *counts.entry(day).or_insert(0) += 1;
        let entry = out.entry(day).or_insert_with(|| DayUsage {
            credit_used: 0.0,
            credit_expired: 0.0,
            resets: 0,
            partial: false,
        });
        if let Some((previous_day, prev_used, prev_rem, prev_total)) = previous {
            if previous_day == day {
                let delta = used - prev_used;
                let total_dropped = prev_total > EPSILON && total > EPSILON && prev_total - total > EPSILON;
                if delta >= 0.0 {
                    entry.credit_used += delta;
                    if total_dropped && prev_rem > remaining + EPSILON {
                        let expired = ((prev_rem - remaining) - delta).max(0.0);
                        if expired > EPSILON {
                            entry.credit_expired += expired;
                        }
                    }
                } else {
                    entry.resets += 1;
                    if total_dropped && prev_rem > remaining + EPSILON {
                        entry.credit_expired += prev_rem - remaining;
                    }
                }
            }
        }
        previous = Some((day, used, remaining, total));
    }
    for (day, usage) in &mut out {
        usage.partial = counts.get(day).copied().unwrap_or(0) < 2;
    }
    out
}

/// 按剩余余额时间序列 `(毫秒时间戳, 剩余积分, 快照显式过期积分)` 逐日拆分使用消耗与过期积分。
/// 余额上升（签到 / 充值 / 新礼包）不计入消耗，也不记为重置。
fn daily_usage_from_balance(
    account_id: &str,
    samples: &[(i64, f64, f64)],
    active: &DayActiveAccounts,
    day_of: impl Fn(i64) -> NaiveDate,
) -> BTreeMap<NaiveDate, DayUsage> {
    let mut out: BTreeMap<NaiveDate, DayUsage> = BTreeMap::new();
    let mut counts: BTreeMap<NaiveDate, usize> = BTreeMap::new();
    let mut previous: Option<(NaiveDate, f64)> = None;
    for &(ts, remaining, explicit_expired) in samples {
        let day = day_of(ts);
        *counts.entry(day).or_insert(0) += 1;
        let entry = out.entry(day).or_insert_with(|| DayUsage {
            credit_used: 0.0,
            credit_expired: 0.0,
            resets: 0,
            partial: false,
        });
        if let Some((previous_day, previous_remaining)) = previous {
            if previous_day == day {
                let drop = previous_remaining - remaining;
                if drop > EPSILON {
                    let explicit = explicit_expired.max(0.0).min(drop);
                    entry.credit_expired += explicit;
                    let rem_drop = drop - explicit;
                    if rem_drop > EPSILON {
                        let start_ts = day_start(day).unwrap_or(ts);
                        if active.is_active_at(account_id, ts, start_ts) {
                            entry.credit_used += rem_drop;
                        } else {
                            entry.credit_expired += rem_drop;
                        }
                    }
                }
            }
        }
        previous = Some((day, remaining));
    }
    for (day, usage) in &mut out {
        usage.partial = counts.get(day).copied().unwrap_or(0) < 2;
    }
    out
}

enum DaySeries {
    Used(Vec<(i64, f64, f64, f64)>),
    Remaining(Vec<(i64, f64, f64)>),
}

impl DaySeries {
    fn len(&self) -> usize {
        match self {
            Self::Used(points) => points.len(),
            Self::Remaining(points) => points.len(),
        }
    }
}

fn daily_usage_for_series(
    account_id: &str,
    series: &DaySeries,
    active: &DayActiveAccounts,
    day_of: impl Fn(i64) -> NaiveDate,
) -> BTreeMap<NaiveDate, DayUsage> {
    match series {
        DaySeries::Used(points) => daily_usage_from_used_series(points, day_of),
        DaySeries::Remaining(points) => daily_usage_from_balance(account_id, points, active, day_of),
    }
}

/// 毫秒时间戳 → 本地时区的日期。
///
/// 与 `request_stats::clock::day_of` 是同一口径（`chrono::Local`，即容器时区）；
/// 那边是 `pub(super)`、这里拿不到，所以换算重写一份 —— 「一天怎么切」必须
/// 跟请求报表一致，改其中一处时另一处要跟着改。
fn day_of_local(ts: i64) -> NaiveDate {
    Local
        .timestamp_millis_opt(ts)
        .single()
        .or_else(|| Local.timestamp_millis_opt(0).single())
        .unwrap_or_else(Local::now)
        .date_naive()
}

fn date_key(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

fn parse_day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// 本地日期 → `[零点, 次日零点)` 的毫秒区间（左闭右开，与请求报表同口径）。
/// 日期到头时（公元二十几万年）为 `None`。
fn day_bounds(day: NaiveDate) -> Option<(i64, i64)> {
    Some((day_start(day)?, day_start(day.succ_opt()?)?))
}

fn day_start(day: NaiveDate) -> Option<i64> {
    let midnight = day.and_hms_opt(0, 0, 0)?;
    // 夏令时切换日的本地零点可能不存在（春季跳时）或重复（秋季回拨）。
    // .earliest() 对不存在的本地时间返回 None，对重复时间取第一次——两种都正确。
    // 零点不存在时取 01:00（春季跳时的常见跳法）。
    Local.from_local_datetime(&midnight).earliest()
        .or_else(|| {
            day.and_hms_opt(1, 0, 0).and_then(|t| Local.from_local_datetime(&t).single())
        })
        .map(|time| time.timestamp_millis())
}

/// 明细里最早一条的时间戳；表还没建或还没有数据时为 `None`。
/// 日报表里最早的一天（用于「all」区间的起点，不受明细保留期限制）。
pub fn first_daily_day(conn: &rusqlite::Connection) -> rusqlite::Result<Option<NaiveDate>> {
    // 先建表（新库上第一次请求「all」时表可能还不存在）
    ensure_tables(conn)?;
    // MIN(day) 在表为空时返回 NULL：直接读成 Option<String>，不用 .optional()
    // （.optional() 只处理「没有行」，不处理「行里的列是 NULL」）
    let text: Option<String> = conn
        .query_row("SELECT MIN(day) FROM account_credit_daily", [], |row| row.get(0))?;
    Ok(text.as_deref().and_then(parse_day))
}

pub fn first_snapshot_ts(conn: &rusqlite::Connection) -> rusqlite::Result<Option<i64>> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [TABLE],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(None);
    }
    conn.query_row("SELECT MIN(ts) FROM account_credit_snapshots", [], |row| row.get(0))
}

const DAY_SERIES_SQL: &str = "SELECT ts, credit_used, credit_remaining, credit_total FROM account_credit_snapshots \
     WHERE account_id = ?1 AND wallet_type = ?2 AND ts >= ?3 AND ts < ?4 ORDER BY ts";

const DAY_BALANCE_SERIES_SQL: &str = "SELECT ts, credit_remaining, credit_expired FROM account_credit_snapshots \
     WHERE account_id = ?1 AND wallet_type = ?2 AND ts >= ?3 AND ts < ?4 ORDER BY ts";

/// 某一天里每个账号的主钱包明细（按时间升序），只列这一天有样本的账号。
/// 优先读带 `creditUsed` 的 [`TOTAL_WALLET`]，若当天无该钱包则回退读 [`BALANCE_WALLET`]。
///
/// 账号清单取名册，再逐账号走主键索引取一段 —— 不排序、不扫全表：连接没开内存
/// 临时表，大排序在只读根文件系统的容器里可能落不了盘；而全表按时间扫再过滤
/// 钱包类型，读的行是这里的 4 倍。
fn day_series(conn: &rusqlite::Connection, day: NaiveDate) -> rusqlite::Result<BTreeMap<String, DaySeries>> {
    let Some((start_ts, end_ts)) = day_bounds(day) else {
        return Ok(BTreeMap::new());
    };
    let accounts: Vec<String> = {
        let mut stmt = conn.prepare_cached(
            "SELECT account_id FROM account_credit_seen WHERE first_ts < ?1 ORDER BY account_id",
        )?;
        let rows = stmt.query_map([end_ts], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut out = BTreeMap::new();
    let mut used_stmt = conn.prepare_cached(DAY_SERIES_SQL)?;
    let mut balance_stmt = conn.prepare_cached(DAY_BALANCE_SERIES_SQL)?;
    for account_id in accounts {
        let used_rows = used_stmt.query_map(params![account_id, TOTAL_WALLET, start_ts, end_ts], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        let used_points: Vec<(i64, f64, f64, f64)> = used_rows.collect::<rusqlite::Result<_>>()?;
        if !used_points.is_empty() {
            out.insert(account_id, DaySeries::Used(used_points));
            continue;
        }
        let balance_rows = balance_stmt.query_map(params![account_id, BALANCE_WALLET, start_ts, end_ts], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let balance_points: Vec<(i64, f64, f64)> = balance_rows.collect::<rusqlite::Result<_>>()?;
        if !balance_points.is_empty() {
            out.insert(account_id, DaySeries::Remaining(balance_points));
        }
    }
    Ok(out)
}

/// 把一天的明细汇总进 `account_credit_daily`（每账号一行）。`INSERT OR REPLACE`：
/// 同一天重算一遍得到的是同一份结果。
fn rollup_day(conn: &rusqlite::Connection, day: NaiveDate) -> rusqlite::Result<()> {
    let active = credit_expiry::load_day_active_accounts(conn, day)?;
    let mut put = conn.prepare_cached(
        "INSERT OR REPLACE INTO account_credit_daily (account_id, day, credit_used, credit_expired, resets, samples) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (account_id, series) in day_series(conn, day)? {
        let samples = series.len() as i64;
        let Some(usage) = daily_usage_for_series(&account_id, &series, &active, day_of_local).remove(&day) else { continue };
        put.execute(params![
            account_id,
            date_key(day),
            usage.credit_used,
            usage.credit_expired,
            usage.resets,
            samples,
        ])?;
    }
    Ok(())
}

fn rollup_days(conn: &rusqlite::Connection, days: &[NaiveDate]) -> rusqlite::Result<usize> {
    let mut done = conn.prepare_cached("INSERT OR IGNORE INTO account_credit_daily_days (day) VALUES (?1)")?;
    for day in days {
        rollup_day(conn, *day)?;
        done.execute([date_key(*day)])?;
    }
    Ok(days.len())
}

/// 名册是空的、明细里却已经有合计钱包的行（名册之前写入的）：按时间顺序扫一遍明细，
/// 每个账号第一次出现的那条就是它的首次时刻。只在没有名册时做一次。
/// 按时间索引的顺序读，不排序。
const BACKFILL_SQL: &str = "SELECT account_id, ts FROM account_credit_snapshots WHERE wallet_type = ?1 ORDER BY ts";

fn backfill_registry(conn: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let mut first: BTreeMap<String, i64> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(BACKFILL_SQL)?;
        let rows = stmt.query_map([TOTAL_WALLET], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
        for row in rows {
            let (account_id, ts) = row?;
            first.entry(account_id).or_insert(ts);
        }
    }
    let mut put = conn.prepare_cached("INSERT OR IGNORE INTO account_credit_seen (account_id, first_ts) VALUES (?1, ?2)")?;
    for (account_id, ts) in &first {
        put.execute(params![account_id, ts])?;
    }
    Ok(first.len())
}

/// 已经汇总到哪一天：`account_credit_daily_days` 里最大的日期。按时间顺序汇总，
/// 所以「已汇总」总是从最早一天起连续的一段，最大的那天就是进度。
fn last_rolled_day(conn: &rusqlite::Connection) -> rusqlite::Result<Option<NaiveDate>> {
    let text: Option<String> = conn.query_row("SELECT MAX(day) FROM account_credit_daily_days", [], |row| row.get(0))?;
    Ok(text.as_deref().and_then(parse_day))
}

/// 区间内哪些日子已经汇总过了（用于判断哪些日子需要从明细现算）。
fn rolled_days_in_range(
    conn: &rusqlite::Connection,
    start: NaiveDate,
    end: NaiveDate,
) -> rusqlite::Result<std::collections::HashSet<NaiveDate>> {
    let mut stmt = conn.prepare_cached(
        "SELECT day FROM account_credit_daily_days WHERE day >= ?1 AND day <= ?2",
    )?;
    let rows = stmt.query_map(params![date_key(start), date_key(end)], |row| row.get::<_, String>(0))?;
    Ok(rows.filter_map(|r| r.ok()).filter_map(|d| parse_day(&d)).collect())
}

/// 区间内实际有明细的日期（去重，升序）。用于「对未汇总的日子从明细现算」：
/// 只遍历这些日子，不遍历没有明细的空白日期。
///
/// 利用时间索引逐日推进：每次只查当前游标之后的第一条记录，再把游标推进到
/// 该本地日期的结束边界。不逐行扫描全部明细，也不遍历空白日期。
fn actual_days_in_range(
    conn: &rusqlite::Connection,
    start: NaiveDate,
    end: NaiveDate,
) -> rusqlite::Result<Vec<NaiveDate>> {
    let Some(start_ts) = day_start(start) else { return Ok(Vec::new()) };
    let Some(end_ts) = day_start(end.succ_opt().unwrap_or(end)) else { return Ok(Vec::new()) };
    let mut days = Vec::new();
    let mut cursor = start_ts;
    loop {
        // 查游标之后的第一条记录
        let ts: Option<i64> = conn.query_row(
            "SELECT ts FROM account_credit_snapshots WHERE ts >= ?1 AND ts < ?2 ORDER BY ts LIMIT 1",
            params![cursor, end_ts],
            |row| row.get(0),
        ).optional()?;
        let Some(ts) = ts else { break };
        let day = day_of_local(ts);
        days.push(day);
        // 把游标推进到这一天的结束边界（下一天的零点）
        let Some(next_day) = day.succ_opt() else { break };
        let Some(next_ts) = day_start(next_day) else { break };
        cursor = next_ts;
    }
    days.dedup();
    Ok(days)
}

/// 名册只可能缺一种行：名册出现之前（更早的那版二进制）写下的明细。补登记每个库只做一次，
/// 做没做过记在库里的 `account_credit_meta`（进程重启不丢）。
///
/// **不能用「名册为空」来判断**：线上切换后的第一次调用来自落库路径，它已经先登记了自己
/// 那一个账号 —— 名册不为空、补登记却被跳过（2026-11-27 上线后名册只有 41 / 148，
/// 靠各账号之后自己登记才补齐）。补登记和标记在同一个事务里落库。
fn backfill_registry_once(conn: &rusqlite::Connection, now_ms: i64) -> rusqlite::Result<()> {
    const KEY: &str = "registry_backfilled";
    let done: bool = conn
        .query_row("SELECT 1 FROM account_credit_meta WHERE key = ?1", [KEY], |_| Ok(()))
        .optional()?
        .is_some();
    if done {
        return Ok(());
    }
    let mark = |conn: &rusqlite::Connection| {
        conn.execute(
            "INSERT OR REPLACE INTO account_credit_meta (key, value) VALUES (?1, ?2)",
            params![KEY, now_ms.to_string()],
        )
    };
    if conn.is_autocommit() {
        let tx = conn.unchecked_transaction()?;
        backfill_registry(&tx)?;
        mark(&tx)?;
        tx.commit()?;
    } else {
        backfill_registry(conn)?;
        mark(conn)?;
    }
    Ok(())
}

/// 把「已经过完的日子」（`now_ms` 所在的本地日期之前）从明细汇总进
/// `account_credit_daily`，返回这一轮汇总了几天。幂等：已经汇总过的日子不再动。
///
/// 明细和「已汇总」标记在同一个事务里落库，中途失败不会留下「标记写了、行没写全」。
fn refresh_daily_rollup(conn: &rusqlite::Connection, now_ms: i64) -> rusqlite::Result<usize> {
    ensure_tables(conn)?;
    credit_expiry::migrate_expiry_split_once(conn, now_ms, day_of_local)?;
    let Some(first) = first_snapshot_ts(conn)?.map(day_of_local) else {
        return Ok(0);
    };
    backfill_registry_once(conn, now_ms)?;
    let today = day_of_local(now_ms);
    let pending: Vec<NaiveDate> = {
        let mut day = match last_rolled_day(conn)? {
            Some(last) => last.succ_opt(),
            None => Some(first),
        };
        let mut days = Vec::new();
        while let Some(current) = day {
            if current >= today || days.len() == ROLLUP_BATCH_DAYS {
                break;
            }
            days.push(current);
            day = current.succ_opt();
        }
        days
    };
    if pending.is_empty() {
        return Ok(0);
    }
    if conn.is_autocommit() {
        let tx = conn.unchecked_transaction()?;
        let rolled = rollup_days(&tx, &pending)?;
        tx.commit()?;
        Ok(rolled)
    } else {
        rollup_days(conn, &pending)
    }
}

/// 某个账号连续几天的读数，日期升序。
type AccountDays = BTreeMap<NaiveDate, DayUsage>;

/// 读出区间内各账号每天的读数：过完的日子来自汇总表（先补齐汇总），`now_ms` 所在的
/// 「今天」从明细现算。
fn usage_by_day(
    conn: &rusqlite::Connection,
    start_date: NaiveDate,
    end_date: NaiveDate,
    now_ms: i64,
) -> rusqlite::Result<BTreeMap<String, AccountDays>> {
    refresh_daily_rollup(conn, now_ms)?;
    let today = day_of_local(now_ms);
    let mut out: BTreeMap<String, AccountDays> = BTreeMap::new();
    if let Some(last_finished) = today.pred_opt() {
        let last = end_date.min(last_finished);
        if start_date <= last {
            // 汇总可能没跟上（每轮最多 7 天）。对所选范围内尚未汇总的日子，
            // 从明细现算并纳入结果，不遗漏。
            let rolled = rolled_days_in_range(conn, start_date, last)?;
            let mut stmt = conn.prepare_cached(
                "SELECT account_id, day, credit_used, credit_expired, resets, samples FROM account_credit_daily \
                 WHERE day >= ?1 AND day <= ?2",
            )?;
            let rows = stmt.query_map(params![date_key(start_date), date_key(last)], |row| {
                let day: String = row.get(1)?;
                Ok((
                    row.get::<_, String>(0)?,
                    day,
                    row.get::<_, f64>(2)?,
                    row.get::<_, f64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (account_id, day, credit_used, credit_expired, resets, samples) = row?;
                let Some(date) = parse_day(&day) else { continue };
                if !rolled.contains(&date) {
                    continue;
                }
                out.entry(account_id).or_default().insert(
                    date,
                    DayUsage {
                        credit_used,
                        credit_expired,
                        resets: resets as u32,
                        partial: samples < 2,
                    },
                );
            }
            // 对未汇总的日子，从明细现算。
            // 只遍历实际有明细的日期：如果 custom 从 0001-01-01 开始，
            // 逐日遍历 74 万天会长时间占用数据库连接。
            let actual_days = actual_days_in_range(conn, start_date, last)?;
            for day in actual_days {
                if !rolled.contains(&day) {
                    let active = credit_expiry::load_day_active_accounts(conn, day)?;
                    for (account_id, series) in day_series(conn, day)? {
                        out.entry(account_id.clone()).or_default().extend(daily_usage_for_series(
                            &account_id,
                            &series,
                            &active,
                            day_of_local,
                        ));
                    }
                }
            }
        }
    }
    if start_date <= today && today <= end_date {
        let active = credit_expiry::load_day_active_accounts(conn, today)?;
        for (account_id, series) in day_series(conn, today)? {
            out.entry(account_id.clone()).or_default().extend(daily_usage_for_series(
                &account_id,
                &series,
                &active,
                day_of_local,
            ));
        }
    }
    Ok(out)
}

/// 积分报表所需的账号展示身份：展示名与归属提供商 id。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountIdentity {
    pub label: String,
    pub provider: String,
}

#[cfg(test)]
fn names_to_identities(names: &BTreeMap<String, String>) -> BTreeMap<String, AccountIdentity> {
    names
        .iter()
        .map(|(id, label)| {
            (
                id.clone(),
                AccountIdentity {
                    label: label.clone(),
                    provider: String::new(),
                },
            )
        })
        .collect()
}

/// `GET /api/stats/credits` 的响应正文：
///
/// ```text
/// { range, startDate, endDate, currency: "credit",
///   totalCreditUsed,                      // 区间内全部账号的消耗合计
///   firstSnapshotAt,                      // 库里最早一条快照（毫秒）；为 null 表示还没有数据
///   accounts: [{
///     id, label, [provider, providerLabel,] creditUsed, resets, partial,
///     daily: [{ date, creditUsed, resets, partial }]   // 只列有读数的日子
///   }] }
/// ```
///
/// `accounts` 只列区间内**有消耗或有重置**的账号，按 `creditUsed` 降序。
/// `label` 优先取账号名快照或账号库展示名，没有就用 id；`provider` / `providerLabel`
/// 在能识别归属提供商时一并给出，便于前端展示提供商徽章。
/// `first_snapshot_at` 由调用方给：读库时是全库最早的一条（与区间无关，前端用它区分
/// 「还没开始记」和「这段区间没有消耗」）。
fn build_report_with_identities(
    per_account: &BTreeMap<String, AccountDays>,
    identities: &BTreeMap<String, AccountIdentity>,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    first_snapshot_at: Option<i64>,
) -> serde_json::Value {
    let mut accounts: Vec<serde_json::Value> = Vec::new();
    let mut total_credit_used = 0.0;
    let mut total_credit_expired = 0.0;
    for (account_id, days) in per_account {
        let credit_used: f64 = days.values().map(|usage| usage.credit_used).sum();
        let credit_expired: f64 = days.values().map(|usage| usage.credit_expired).sum();
        let resets: u32 = days.values().map(|usage| usage.resets).sum();
        if credit_used <= 0.0 && credit_expired <= 0.0 && resets == 0 {
            continue;
        }
        total_credit_used += credit_used;
        total_credit_expired += credit_expired;
        let identity = identities.get(account_id);
        let label = identity
            .map(|item| item.label.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(account_id);
        let provider = identity
            .map(|item| item.provider.trim())
            .filter(|provider| !provider.is_empty())
            .or_else(|| {
                account_id
                    .strip_prefix("local-direct:")
                    .and_then(|rest| rest.split(':').next())
                    .map(str::trim)
                    .filter(|provider| !provider.is_empty() && !provider.eq_ignore_ascii_case("unknown"))
            })
            .unwrap_or("");
        let mut row = json!({
            "id": account_id,
            "label": label,
            "creditUsed": credit_used,
            "creditExpired": credit_expired,
            "resets": resets,
            "partial": days.values().any(|usage| usage.partial),
            "daily": days.iter()
                .filter(|(_, usage)| usage.credit_used > 0.0 || usage.credit_expired > 0.0 || usage.resets > 0 || usage.partial)
                .map(|(day, usage)| json!({
                    "date": date_key(*day),
                    "creditUsed": usage.credit_used,
                    "creditExpired": usage.credit_expired,
                    "resets": usage.resets,
                    "partial": usage.partial,
                })).collect::<Vec<_>>(),
        });
        if !provider.is_empty() {
            if let Some(object) = row.as_object_mut() {
                object.insert("provider".to_string(), json!(provider));
                object.insert(
                    "providerLabel".to_string(),
                    json!(crate::server::core::providers::label_of(provider)),
                );
            }
        }
        accounts.push(row);
    }
    accounts.sort_by(|left, right| {
        right["creditUsed"].as_f64().unwrap_or(0.0)
            .total_cmp(&left["creditUsed"].as_f64().unwrap_or(0.0))
            .then_with(|| {
                right["creditExpired"].as_f64().unwrap_or(0.0)
                    .total_cmp(&left["creditExpired"].as_f64().unwrap_or(0.0))
            })
            .then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
    });

    json!({
        "range": range,
        "startDate": date_key(start_date),
        "endDate": date_key(end_date),
        "currency": "credit",
        "totalCreditUsed": total_credit_used,
        "totalCreditExpired": total_credit_expired,
        "firstSnapshotAt": first_snapshot_at,
        "accounts": accounts,
    })
}

/// [`build_report_with_identities`] 的纯内存入口：样本 `(账号 id, 时间戳, 已用积分)`，只取
/// `[start_ts, end_ts)` 内的，`firstSnapshotAt` 取其中最早的一条。
/// 读库的那条路不走它（见 [`report_from_db`]），留着给算法的单元测试。
#[cfg(test)]
fn report(
    samples: &[(String, i64, f64)],
    names: &BTreeMap<String, String>,
    start_ts: i64,
    end_ts: i64,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> serde_json::Value {
    let mut series: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    let mut first_snapshot_at: Option<i64> = None;
    for (account_id, ts, used) in samples {
        if *ts < start_ts || *ts >= end_ts {
            continue;
        }
        first_snapshot_at = Some(first_snapshot_at.map_or(*ts, |first| first.min(*ts)));
        series.entry(account_id.clone()).or_default().push((*ts, *used));
    }
    let per_account: BTreeMap<String, AccountDays> =
        series.iter().map(|(account_id, samples)| (account_id.clone(), daily_usage(samples, day_of_local))).collect();
    let identities = names_to_identities(names);
    build_report_with_identities(&per_account, &identities, range, start_date, end_date, first_snapshot_at)
}

/// 在一条连接上读出积分报表（带账号展示名与归属提供商）。表还不存在时
/// [`refresh_daily_rollup`] 会把它们建出来，返回一份空报表（不是错误）。
pub fn report_from_db_with_identities(
    conn: &rusqlite::Connection,
    identities: &BTreeMap<String, AccountIdentity>,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    now_ms: i64,
) -> rusqlite::Result<serde_json::Value> {
    ensure_tables(conn)?;
    let per_account = usage_by_day(conn, start_date, end_date, now_ms)?;
    Ok(build_report_with_identities(
        &per_account,
        identities,
        range,
        start_date,
        end_date,
        first_snapshot_ts(conn)?,
    ))
}

/// 兼容旧签名（仅传展示名映射）。
#[cfg(test)]
pub fn report_from_db(
    conn: &rusqlite::Connection,
    names: &BTreeMap<String, String>,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    now_ms: i64,
) -> rusqlite::Result<serde_json::Value> {
    let identities = names_to_identities(names);
    report_from_db_with_identities(conn, &identities, range, start_date, end_date, now_ms)
}

/// 读出积分报表（带账号展示名与归属提供商）。库不可用或读失败时返回 `None`
/// （调用方给 500，不给一份看着像「没消耗」的空报表）。
pub fn load_report_with_identities(
    identities: &BTreeMap<String, AccountIdentity>,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> Option<serde_json::Value> {
    let db = database()?;
    let now_ms = Local::now().timestamp_millis();
    db.with(|conn| {
        match report_from_db_with_identities(conn, identities, range, start_date, end_date, now_ms) {
            Ok(report) => Some(report),
            Err(error) => {
                logging::verbose("[Credits]", &format!("积分报表读取失败：{error}"));
                None
            }
        }
    })?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wallet(kind: &str, used: f64, remaining: f64, total: f64) -> Value {
        json!({"type": kind, "creditUsed": used, "creditRemaining": remaining, "creditTotal": total, "usedPercent": 0.4})
    }

    fn snap(kind: &str, used: f64, remaining: f64, total: f64) -> CreditSnapshot {
        CreditSnapshot {
            wallet_type: kind.to_string(),
            credit_used: used,
            credit_remaining: remaining,
            credit_total: total,
        }
    }

    #[test]
    fn extracts_one_row_per_wallet_in_order() {
        let usage = json!({
            "available": 3451.66,
            "wallets": [wallet("free", 100.5, 400.0, 500.0), wallet("paid", 7.0, 93.0, 100.0)],
        });
        assert_eq!(
            extract_wallets(&usage),
            vec![snap("free", 100.5, 400.0, 500.0), snap("paid", 7.0, 93.0, 100.0)],
        );
    }

    #[test]
    fn returns_empty_when_there_is_no_usable_balance() {
        assert!(extract_wallets(&json!({})).is_empty());
        assert!(extract_wallets(&json!({"wallets": "not-an-array"})).is_empty());
        assert!(extract_wallets(&json!({"unlimited": true, "available": 100.0})).is_empty());
        assert!(extract_wallets(&json!({"available": 80.0, "unit": "%"})).is_empty());
        assert!(extract_wallets(&json!({"available": 12.5, "unit": "$"})).is_empty());
        assert!(extract_wallets(&json!({"available": 50.0, "unit": "¥"})).is_empty());
        assert!(extract_wallets(&json!({"available": null, "wallets": [{"type": "credits", "balance": 10.0}]})).is_empty());
    }

    #[test]
    fn skips_non_credit_units_like_tokens_and_requests() {
        // SCNet 免费额度（tokens 计量）不应计入积分快照
        let scnet = json!({
            "unit": "tokens",
            "totalLeft": 128405964,
            "quotaSources": [{"unit": "tokens", "used": 1594036, "total": 130000000}],
        });
        assert!(extract_wallets(&scnet).is_empty());

        // 常见非积分单位（大小写不敏感、含首尾空白）均应跳过
        for unit in ["token", "tokens", "  Tokens ", "次", "次数", "条", "request", "requests", "calls", "times", "分钟", "minutes", "hours"] {
            assert!(
                extract_wallets(&json!({"available": 100.0, "unit": unit})).is_empty(),
                "unit `{unit}` 不应生成积分快照",
            );
        }

        // wallets[] 中显式标记非积分单位时也不应提取
        assert!(extract_wallets(&json!({"wallets": [{"type": "free", "unit": "tokens", "creditUsed": 1000.0}]})).is_empty());
        assert!(extract_wallets(&json!({"wallets": [{"type": "free", "unit": "次", "balance": 50.0}]})).is_empty());
    }

    #[test]
    fn extracts_remaining_balance_for_workbuddy_plugin_and_raccoon_shapes() {
        // WorkBuddy：totalLeft + credits[]
        let workbuddy = json!({"credits": [{"remain": 10.0, "total": 20.0}], "totalLeft": 10.0});
        assert_eq!(extract_wallets(&workbuddy), vec![snap(BALANCE_WALLET, 0.0, 10.0, 0.0)]);

        // WorkBuddy 插件版：available
        let plugin = json!({"available": 320.5, "windows": [], "quotaSources": []});
        assert_eq!(extract_wallets(&plugin), vec![snap(BALANCE_WALLET, 0.0, 320.5, 0.0)]);

        // Raccoon：仅有 wallets[].balance，无 creditUsed 与顶层 available
        let raccoon = json!({"wallets": [
            {"type": "daily_points", "displayName": "每日积分", "balance": 100.0},
            {"type": "reward_points", "displayName": "奖励积分", "balance": 50.5},
        ]});
        assert_eq!(extract_wallets(&raccoon), vec![snap(BALANCE_WALLET, 0.0, 150.5, 0.0)]);
    }

    #[test]
    fn script_plugin_quota_sources_fill_the_balance_snapshot() {
        // 线上 raccoon-plugin 形状：顶层 available 恒为 null，余额只在 quotaSources 里
        // （windows 的 Daily pool 是 aside 展示窗口，不进 quotaSources）
        let raccoon = json!({
            "available": null,
            "quotaSources": [{
                "id": "window:script:Credits", "label": "Credits", "provider": "raccoon-plugin",
                "unit": "credits", "remaining": 599.0, "total": 22400.0, "used": 21801.0,
            }],
            "windows": [
                { "key": "script:Daily pool", "label": "Daily pool · 每日", "remainingPercent": 97.3, "unit": "%", "aside": true },
                { "key": "script:Credits", "label": "Credits", "remaining": 599.0, "unit": "credits", "aside": false },
            ],
        });
        assert_eq!(extract_wallets(&raccoon), vec![snap(BALANCE_WALLET, 0.0, 599.0, 0.0)]);

        // 池窗口被宿主改写成 routingAside 后也会进 quotaSources（isPoolRow 分支）：
        // 按 window:<key> 回查 windows 排掉池窗口，剩下的唯一 Credits 照取
        let raccoon_pool_promoted = json!({
            "available": null,
            "quotaSources": [
                { "id": "window:script:Daily pool", "label": "Daily pool", "unit": "credits", "remaining": 500.0 },
                { "id": "window:script:Credits", "label": "Credits", "unit": "credits", "remaining": 599.0 },
            ],
            "windows": [
                { "key": "script:Daily pool", "label": "Daily pool", "remaining": 500.0, "unit": "credits", "aside": false, "routingAside": true },
                { "key": "script:Credits", "label": "Credits", "remaining": 599.0, "unit": "credits", "aside": false },
            ],
        });
        assert_eq!(extract_wallets(&raccoon_pool_promoted), vec![snap(BALANCE_WALLET, 0.0, 599.0, 0.0)]);

        // codearts-plugin 同形状：中文窗口名（window:script:总积分）也照取
        let codearts = json!({
            "available": null,
            "quotaSources": [{
                "id": "window:script:总积分", "label": "总积分", "provider": "codearts-plugin",
                "unit": "credits", "remaining": 5172.5, "total": 8500.0, "used": 3327.5,
            }],
        });
        assert_eq!(extract_wallets(&codearts), vec![snap(BALANCE_WALLET, 0.0, 5172.5, 0.0)]);

        // officeace-plugin：quotaSources 是唯一有效积分源，aside 窗口不参与计数
        let officeace = json!({
            "available": null,
            "quotaSources": [{ "id": "window:script:Doc", "remaining": 88.0, "unit": "积分" }],
            "windows": [
                { "remaining": 5.0, "unit": "积分", "aside": true },
                { "remainingPercent": 42.0, "unit": "%", "aside": true },
                { "remaining": 88.0, "unit": "积分", "aside": false },
            ],
        });
        assert_eq!(extract_wallets(&officeace), vec![snap(BALANCE_WALLET, 0.0, 88.0, 0.0)]);

        // 只有 windows（quotaSources 缺失）时同样生效：两条 aside 窗口被跳过、唯一非 aside 窗口被取
        let officeace_windows_only = json!({
            "available": null,
            "windows": [
                { "remaining": 5.0, "unit": "积分", "aside": true },
                { "remainingPercent": 42.0, "unit": "%", "aside": true },
                { "remaining": 88.0, "unit": "积分", "aside": false },
            ],
        });
        assert_eq!(extract_wallets(&officeace_windows_only), vec![snap(BALANCE_WALLET, 0.0, 88.0, 0.0)]);

        // meoo：顶层 available 是数字，主路径优先，quotaSources 里有几条都不影响
        let meoo = json!({
            "available": 1475.0,
            "quotaSources": [
                { "id": "window:script:A", "remaining": 100.0, "unit": "积分" },
                { "id": "window:script:B", "remaining": 200.0, "unit": "积分" },
                { "id": "window:script:C", "remaining": 300.0, "unit": "积分" },
            ],
        });
        assert_eq!(extract_wallets(&meoo), vec![snap(BALANCE_WALLET, 0.0, 1475.0, 0.0)]);

        // workbuddy：totalLeft 主路径回归不受影响
        let workbuddy = json!({"credits": [{"remain": 10.0, "total": 20.0}], "totalLeft": 10.0});
        assert_eq!(extract_wallets(&workbuddy), vec![snap(BALANCE_WALLET, 0.0, 10.0, 0.0)]);

        // available 键缺省（非脚本插件形状）不经新回退：extract_remaining 的单来源
        // 兜底本来就认这类，行为维持原状
        let available_absent = json!({
            "quotaSources": [{ "id": "window:script:Credits", "remaining": 42.0, "unit": "credits" }],
        });
        assert_eq!(extract_wallets(&available_absent), vec![snap(BALANCE_WALLET, 0.0, 42.0, 0.0)]);
    }

    #[test]
    fn script_plugin_credit_fallback_refuses_ambiguous_or_non_credit_sources() {
        // zcode-plugin：多来源且单位全是空串 —— 计量口径都没申报，不猜、不相加
        let zcode = json!({
            "available": null,
            "quotaSources": [
                { "id": "window:script:A", "remaining": 10.0, "unit": "" },
                { "id": "window:script:B", "remaining": 20.0, "unit": "" },
                { "id": "window:script:C", "remaining": 30.0, "unit": "" },
            ],
        });
        assert!(extract_wallets(&zcode).is_empty());

        // 纯百分比窗口（remaining 为 null、只有 remainingPercent）不能当余额
        let percent_only = json!({
            "available": null,
            "quotaSources": [{ "id": "window:script:5h", "unit": "%", "remainingPercent": 90.0 }],
            "windows": [{ "remaining": null, "remainingPercent": 90.0, "unit": "%", "aside": false }],
        });
        assert!(extract_wallets(&percent_only).is_empty());

        // 空单位 + 单窗口同理：剩余数字可能是 token 数或调用次数，不记
        let empty_unit_window = json!({
            "available": null,
            "windows": [{ "remaining": 123_456.0, "unit": "", "aside": false }],
        });
        assert!(extract_wallets(&empty_unit_window).is_empty());

        // 非积分单位（token）的来源不参与计数
        let non_credit_units = json!({
            "available": null,
            "quotaSources": [{ "id": "window:script:Tokens", "remaining": 1000.0, "unit": "tokens" }],
        });
        assert!(extract_wallets(&non_credit_units).is_empty());

        // 两条有效积分源分不清哪个是总余额：不猜也不相加
        let two_valid = json!({
            "available": null,
            "quotaSources": [
                { "id": "window:script:Credits", "remaining": 599.0, "unit": "credits" },
                { "id": "window:script:Doc", "remaining": 88.0, "unit": "积分" },
            ],
        });
        assert!(extract_wallets(&two_valid).is_empty());

        // 本地估算来源（localOnly / localEstimate）不参与计数，唯一有效积分源照取
        let with_local = json!({
            "available": null,
            "quotaSources": [
                { "id": "local", "label": "本地用量保护", "localOnly": true, "localEstimate": true },
                { "id": "window:script:Credits", "remaining": 42.0, "unit": "credits" },
            ],
        });
        assert_eq!(extract_wallets(&with_local), vec![snap(BALANCE_WALLET, 0.0, 42.0, 0.0)]);
    }

    #[test]
    fn skips_wallets_without_a_credit_used_number() {
        let usage = json!({"wallets": [
            {"type": "a", "creditRemaining": 10.0},
            {"type": "b", "creditUsed": "12", "creditRemaining": 10.0},
            {"type": "c", "creditUsed": 12.0, "creditRemaining": 10.0},
        ]});
        assert_eq!(extract_wallets(&usage), vec![snap("c", 12.0, 10.0, 0.0)]);
    }

    #[test]
    fn keeps_a_wallet_that_only_reports_credit_used() {
        let usage = json!({"wallets": [{"type": "x", "creditUsed": 3.25}]});
        assert_eq!(extract_wallets(&usage), vec![snap("x", 3.25, 0.0, 0.0)]);
    }

    #[test]
    fn uses_a_default_type_when_the_wallet_type_is_missing_or_blank() {
        let usage = json!({"wallets": [
            {"creditUsed": 1.0},
            {"type": "   ", "creditUsed": 2.0},
            {"type": 42, "creditUsed": 3.0},
        ]});
        assert_eq!(
            extract_wallets(&usage),
            vec![snap("default", 1.0, 0.0, 0.0), snap("default", 2.0, 0.0, 0.0), snap("default", 3.0, 0.0, 0.0)],
        );
    }

    #[test]
    fn accepts_zero_used_but_never_non_finite_values() {
        // 0 已用是合法读数（新账号）；NaN / 缺失不是，不能写成 0 冒充真实数据
        let zero = json!({"wallets": [{"type": "z", "creditUsed": 0, "creditRemaining": 4700.0, "creditTotal": 4700.0}]});
        assert_eq!(extract_wallets(&zero), vec![snap("z", 0.0, 4700.0, 4700.0)]);
        assert!(extract_wallets(&json!({"wallets": [{"type": "n", "creditUsed": null}]})).is_empty());
        assert!(extract_wallets(&json!({"wallets": [{"type": "n", "creditUsed": "1.5"}]})).is_empty());
    }

    // ─── 落库 ────────────────────────────────────────────────────────

    fn rows(conn: &rusqlite::Connection) -> Vec<(String, i64, f64, f64, f64)> {
        let mut stmt = conn
            .prepare("SELECT wallet_type, ts, credit_used, credit_remaining, credit_total FROM account_credit_snapshots ORDER BY wallet_type, ts")
            .unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    }

    fn table_exists(conn: &rusqlite::Connection) -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [TABLE],
            |_| Ok(()),
        )
        .is_ok()
    }

    #[test]
    fn write_snapshots_creates_the_table_and_writes_one_row_per_wallet() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-write");
        let snapshots = extract_wallets(&json!({"wallets": [
            wallet("free", 100.5, 400.0, 500.0), wallet("paid", 7.0, 93.0, 100.0),
        ]}));
        db.with(|conn| {
            write_snapshots(conn, "acct-1", &snapshots, 1_000).unwrap();
            assert!(table_exists(conn), "第一次写入应当把表建出来");
            assert_eq!(
                rows(conn),
                vec![
                    ("free".to_string(), 1_000, 100.5, 400.0, 500.0),
                    ("paid".to_string(), 1_000, 7.0, 93.0, 100.0),
                ]
            );
        })
        .expect("库不可用");
    }

    #[test]
    fn write_snapshots_prunes_rows_older_than_the_retention_window() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-prune");
        let snapshot = extract_wallets(&json!({"wallets": [wallet("free", 1.0, 1.0, 2.0)]}));
        let now = 10_000 * 86_400_000;
        db.with(|conn| {
            let too_old = now - (RETENTION_DAYS + 1) * 86_400_000;
            let kept = now - (RETENTION_DAYS - 1) * 86_400_000;
            write_snapshots(conn, "acct-1", &snapshot, too_old).unwrap();
            write_snapshots(conn, "acct-1", &snapshot, kept).unwrap();
            // 先汇总（让「已汇总」标记落库），再写一次触发裁剪
            refresh_daily_rollup(conn, now).unwrap();
            write_snapshots(conn, "acct-1", &snapshot, now).unwrap();
            let stamps: Vec<i64> = rows(conn).iter().map(|(_, ts, _, _, _)| *ts).collect();
            assert_eq!(stamps, vec![kept, now], "保留期之外且已汇总的快照应被裁掉");
        })
        .expect("库不可用");
    }

    // ─── 落库：抽样 ──────────────────────────────────────────────────

    fn total(used: f64) -> Vec<CreditSnapshot> {
        extract_wallets(&json!({"wallets": [{"type": TOTAL_WALLET, "creditUsed": used}]}))
    }

    fn write_total(conn: &rusqlite::Connection, account_id: &str, used: f64, ts: i64) {
        write_snapshots(conn, account_id, &total(used), ts).unwrap();
    }

    /// 测试专用：只写明细，不做裁剪 / 名册登记 / 汇总维护。
    /// 避免触发全局 `NEXT_ROLLUP_MS` 导致「单独跑」和「整组跑」结果不同。
    fn write_total_raw(conn: &rusqlite::Connection, account_id: &str, used: f64, ts: i64) {
        // 先建表（write_snapshots 里做的事，这里也要做）
        conn.execute_batch(CREATE_TABLE_SQL).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO account_credit_snapshots (account_id, wallet_type, ts, credit_used, credit_remaining, credit_total) \
             VALUES (?1, ?2, ?3, ?4, 0, 0)",
            params![account_id, TOTAL_WALLET, ts, used],
        ).unwrap();
    }

    /// 某账号合计钱包的全部明细 `(时间戳, 已用积分)`，按时间升序。
    fn raw_series(conn: &rusqlite::Connection, account_id: &str) -> Vec<(i64, f64)> {
        let mut stmt = conn.prepare(DAY_SERIES_SQL).unwrap();
        let start: i64 = conn
            .query_row("SELECT MIN(ts) FROM account_credit_snapshots", [], |row| row.get(0))
            .unwrap();
        stmt.query_map(params![account_id, TOTAL_WALLET, start, i64::MAX], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    }

    #[test]
    fn unchanged_readings_are_recorded_once_per_heartbeat() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-heartbeat");
        let t0 = at("2026-11-26", 10, 0);
        db.with(|conn| {
            write_total(conn, "a", 100.0, t0);
            // 之后 29 分钟里每分钟查一次，读数都没变：一条都不记
            for minute in 1..30 {
                write_total(conn, "a", 100.0, t0 + minute * 60_000);
            }
            assert_eq!(raw_series(conn, "a"), vec![(t0, 100.0)], "读数没变、不满 30 分钟：不记");
            // 满 30 分钟记一条
            write_total(conn, "a", 100.0, t0 + HEARTBEAT_MS);
            assert_eq!(raw_series(conn, "a"), vec![(t0, 100.0), (t0 + HEARTBEAT_MS, 100.0)]);
        })
        .expect("库不可用");
    }

    #[test]
    fn changed_readings_wait_for_the_minimum_gap_and_carry_the_whole_rise() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-gap");
        let t0 = at("2026-11-26", 10, 0);
        db.with(|conn| {
            write_total(conn, "a", 100.0, t0);
            // 5 分钟内连涨 4 次：每次都不到最小间隔，先不记
            for step in 1..5 {
                write_total(conn, "a", 100.0 + f64::from(step), t0 + i64::from(step) * 60_000);
            }
            assert_eq!(raw_series(conn, "a"), vec![(t0, 100.0)], "变了但不满 5 分钟：不记");
            // 满 5 分钟后的那条记下最新读数：这 50 分一分不少地体现在差分里
            write_total(conn, "a", 150.0, t0 + MIN_GAP_MS);
            let series = raw_series(conn, "a");
            assert_eq!(series, vec![(t0, 100.0), (t0 + MIN_GAP_MS, 150.0)]);
            assert_eq!(daily_usage(&series, day_of_local)[&day("2026-11-26")].credit_used, 50.0);
        })
        .expect("库不可用");
    }

    #[test]
    fn repeated_calls_in_the_same_instant_do_not_add_rows_and_other_accounts_are_independent() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-repeat");
        let t0 = at("2026-11-26", 10, 0);
        db.with(|conn| {
            write_total(conn, "acct-1", 100.0, t0);
            // 同一毫秒再来一次（余额查询重试）：读数没变，不追加
            write_total(conn, "acct-1", 100.0, t0);
            // 另一个账号在同一毫秒各有一行，互不影响
            write_total(conn, "acct-2", 100.0, t0);
            assert_eq!(raw_series(conn, "acct-1"), vec![(t0, 100.0)], "同一毫秒的重复调用不追加");
            assert_eq!(raw_series(conn, "acct-2"), vec![(t0, 100.0)]);
            assert_eq!(rows(conn).len(), 2, "acct-1 一行 + acct-2 一行");
        })
        .expect("库不可用");
    }

    #[test]
    fn snapshots_without_a_total_wallet_are_recorded_every_time() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-no-total");
        let snapshot = extract_wallets(&json!({"wallets": [wallet("free", 1.0, 1.0, 2.0)]}));
        db.with(|conn| {
            // 建表每次都执行（CREATE IF NOT EXISTS），重复调用不能报错；
            // 没有合计钱包的快照不参与抽样：每次都记，与抽样之前的行为一致
            for ts in [1_000, 2_000, 3_000] {
                write_snapshots(conn, "acct-1", &snapshot, ts).unwrap();
            }
            assert_eq!(rows(conn).len(), 3);
            let registered: i64 = conn.query_row("SELECT COUNT(*) FROM account_credit_seen", [], |row| row.get(0)).unwrap();
            assert_eq!(registered, 0, "没有合计钱包的账号不进名册（报表不读它）");
        })
        .expect("库不可用");
    }

    /// `EXPLAIN QUERY PLAN` 的说明行。SQL 里用到的参数要原样给全：rusqlite 对位置参数的数量是严格相等的。
    fn plan<P: rusqlite::Params>(conn: &rusqlite::Connection, sql: &str, params: P) -> Vec<String> {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let rows = stmt.query_map(params, |row| row.get::<_, String>(3)).unwrap();
        rows.map(|row| row.unwrap()).collect()
    }

    #[test]
    fn hot_path_and_day_queries_use_the_primary_key_index_without_sorting() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-plan");
        db.with(|conn| {
            write_total(conn, "a", 1.0, 1_000);
            let last = plan(conn, LAST_TOTAL_SQL, params!["a", TOTAL_WALLET]);
            assert!(last.iter().any(|line| line.contains("sqlite_autoindex_account_credit_snapshots_1")), "{last:?}");
            assert!(!last.iter().any(|line| line.contains("TEMP B-TREE")), "取最后一条不该排序：{last:?}");
            let day = plan(conn, DAY_SERIES_SQL, params!["a", TOTAL_WALLET, 1_000, 2_000]);
            assert!(day.iter().any(|line| line.contains("sqlite_autoindex_account_credit_snapshots_1")), "{day:?}");
            assert!(!day.iter().any(|line| line.contains("TEMP B-TREE")), "按天取明细不该排序：{day:?}");
            let balance_day = plan(conn, DAY_BALANCE_SERIES_SQL, params!["a", BALANCE_WALLET, 1_000, 2_000]);
            assert!(balance_day.iter().any(|line| line.contains("sqlite_autoindex_account_credit_snapshots_1")), "{balance_day:?}");
            assert!(!balance_day.iter().any(|line| line.contains("TEMP B-TREE")), "按天取剩余余额明细不该排序：{balance_day:?}");
            let scan = plan(conn, BACKFILL_SQL, params![TOTAL_WALLET]);
            assert!(scan.iter().any(|line| line.contains("idx_account_credit_snapshots_ts")), "{scan:?}");
            assert!(!scan.iter().any(|line| line.contains("TEMP B-TREE")), "补名册不该排序：{scan:?}");
        })
        .expect("库不可用");
    }

    #[test]
    fn the_registry_remembers_the_first_snapshot_of_each_account() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-registry");
        let t0 = at("2026-11-26", 10, 0);
        db.with(|conn| {
            write_total(conn, "a", 1.0, t0);
            write_total(conn, "a", 2.0, t0 + MIN_GAP_MS);
            let first: i64 = conn
                .query_row("SELECT first_ts FROM account_credit_seen WHERE account_id = 'a'", [], |row| row.get(0))
                .unwrap();
            assert_eq!(first, t0, "登记的是最早一条的时刻，不是登记那一刻");
            write_total(conn, "a", 3.0, t0 + 2 * MIN_GAP_MS);
            let count: i64 = conn.query_row("SELECT COUNT(*) FROM account_credit_seen", [], |row| row.get(0)).unwrap();
            assert_eq!(count, 1, "登记过的账号不重复");
        })
        .expect("库不可用");
    }

    // ─── 报表：按天分桶 ──────────────────────────────────────────────

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    /// 本地时间「某日 某时 某分」的毫秒时间戳。在测试里从日期生成，不手算。
    fn at(text: &str, hour: u32, minute: u32) -> i64 {
        Local.from_local_datetime(&day(text).and_hms_opt(hour, minute, 0).unwrap())
            .earliest().unwrap().timestamp_millis()
    }

    fn usage(credit_used: f64, resets: u32, partial: bool) -> DayUsage {
        DayUsage { credit_used, credit_expired: 0.0, resets, partial }
    }

    #[test]
    fn daily_usage_sums_the_rises_between_adjacent_snapshots() {
        let samples = [(at("2026-11-26", 10, 0), 100.0), (at("2026-11-26", 10, 1), 103.5), (at("2026-11-26", 10, 2), 104.25)];
        assert_eq!(daily_usage(&samples, day_of_local), BTreeMap::from([(day("2026-11-26"), usage(4.25, 0, false))]));
    }

    #[test]
    fn daily_usage_buckets_by_local_day_and_does_not_bridge_midnight() {
        // 23:59 → 次日 00:01 这一步跨越零点，不算到任何一天
        let samples = [
            (at("2026-11-26", 23, 58), 10.0), (at("2026-11-26", 23, 59), 12.0),
            (at("2026-11-27", 0, 1), 20.0), (at("2026-11-27", 0, 2), 21.0),
        ];
        let out = daily_usage(&samples, day_of_local);
        assert_eq!(out[&day("2026-11-26")], usage(2.0, 0, false));
        assert_eq!(out[&day("2026-11-27")], usage(1.0, 0, false), "跨零点那一步的 8 分不归次日");
    }

    #[test]
    fn daily_usage_counts_a_drop_as_a_reset_instead_of_negative_usage() {
        // 套餐到期 / 额度重置让已用量回落：不计成负数，记一次回落（`resets`）
        let samples = [(at("2026-11-26", 10, 0), 500.0), (at("2026-11-26", 10, 1), 503.0), (at("2026-11-26", 10, 2), 1.0), (at("2026-11-26", 10, 3), 4.0)];
        assert_eq!(daily_usage(&samples, day_of_local)[&day("2026-11-26")], usage(6.0, 1, false));
    }

    #[test]
    fn daily_usage_marks_a_day_with_a_single_snapshot_as_partial() {
        let samples = [(at("2026-11-26", 10, 0), 100.0), (at("2026-11-27", 10, 0), 130.0), (at("2026-11-27", 10, 1), 131.0)];
        let out = daily_usage(&samples, day_of_local);
        assert_eq!(out[&day("2026-11-26")], usage(0.0, 0, true), "只有一条：没有可相减的相邻两条");
        assert_eq!(out[&day("2026-11-27")], usage(1.0, 0, false));
    }

    #[test]
    fn daily_usage_on_an_empty_series_is_empty() {
        assert!(daily_usage(&[], day_of_local).is_empty());
    }

    // ─── 报表：装配 ──────────────────────────────────────────────────

    fn names(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(id, name)| (id.to_string(), name.to_string())).collect()
    }

    #[test]
    fn report_sums_per_account_sorts_by_usage_and_names_the_account() {
        let samples = [
            ("a".to_string(), at("2026-11-26", 10, 0), 0.0), ("a".to_string(), at("2026-11-26", 10, 1), 30.0),
            ("b".to_string(), at("2026-11-26", 10, 0), 0.0), ("b".to_string(), at("2026-11-26", 10, 1), 50.0),
        ];
        let start = at("2026-11-26", 0, 0);
        let end = at("2026-11-27", 0, 0);
        let out = report(&samples, &names(&[("b", "乙号")]), start, end, "custom", day("2026-11-26"), day("2026-11-26"));
        assert_eq!(out["totalCreditUsed"], 80.0);
        assert_eq!(out["firstSnapshotAt"], start + 10 * 3_600_000);
        assert_eq!(out["accounts"].as_array().unwrap().len(), 2);
        let accounts = out["accounts"].as_array().unwrap();
        assert_eq!((accounts[0]["id"].as_str(), accounts[0]["label"].as_str()), (Some("b"), Some("乙号")));
        // 没有名字快照的账号用 id 当展示名
        assert_eq!(accounts[1]["label"].as_str(), Some("a"));
        assert_eq!(accounts[0]["daily"][0]["date"].as_str(), Some("2026-11-26"));
    }

    #[test]
    fn report_leaves_out_accounts_without_any_usage_or_reset() {
        let samples = [("a".to_string(), at("2026-11-26", 10, 0), 0.0), ("a".to_string(), at("2026-11-26", 10, 1), 0.0)];
        let out = report(&samples, &BTreeMap::new(), at("2026-11-26", 0, 0), at("2026-11-27", 0, 0), "today", day("2026-11-26"), day("2026-11-26"));
        assert_eq!(out["accounts"].as_array().unwrap().len(), 0, "两条快照数值没变 = 没消耗，不出行");
        assert_eq!(out["totalCreditUsed"], 0.0);
        assert_eq!(out["firstSnapshotAt"], at("2026-11-26", 10, 0), "没消耗也算有数据，firstSnapshotAt 不为 null");
    }

    #[test]
    fn report_ignores_snapshots_outside_the_half_open_range() {
        let samples = [
            ("a".to_string(), at("2026-11-25", 23, 59), 0.0),
            ("a".to_string(), at("2026-11-26", 0, 0), 10.0),
            ("a".to_string(), at("2026-11-26", 23, 59), 70.0),
            ("a".to_string(), at("2026-11-27", 0, 0), 999.0),
        ];
        let start = at("2026-11-26", 0, 0);
        let end = at("2026-11-27", 0, 0);
        let out = report(&samples, &BTreeMap::new(), start, end, "today", day("2026-11-26"), day("2026-11-26"));
        assert_eq!(out["totalCreditUsed"], 60.0, "区间是左闭右开：0:00 那条算、次日 0:00 那条不算");
        assert_eq!(out["firstSnapshotAt"], start);
    }

    #[test]
    fn report_on_no_data_has_a_null_first_snapshot() {
        let out = report(&[], &BTreeMap::new(), 0, 1_000, "today", day("2026-11-26"), day("2026-11-26"));
        assert_eq!(out["totalCreditUsed"], 0.0);
        assert!(out["firstSnapshotAt"].is_null());
        assert_eq!(out["accounts"].as_array().unwrap().len(), 0);
    }

    // ─── 报表：读库（汇总表 + 今天现算）──────────────────────────────

    /// 汇总表的全部行 `(账号, 日期, 消耗, 重置次数, 样本数)`。
    fn daily_rows(conn: &rusqlite::Connection) -> Vec<(String, String, f64, i64, i64)> {
        let mut stmt = conn
            .prepare("SELECT account_id, day, credit_used, resets, samples FROM account_credit_daily ORDER BY account_id, day")
            .unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    }

    fn rolled_days(conn: &rusqlite::Connection) -> Vec<String> {
        let mut stmt = conn.prepare("SELECT day FROM account_credit_daily_days ORDER BY day").unwrap();
        stmt.query_map([], |row| row.get::<_, String>(0)).unwrap().map(|row| row.unwrap()).collect()
    }

    fn read(
        conn: &rusqlite::Connection,
        names: &BTreeMap<String, String>,
        start: NaiveDate,
        end: NaiveDate,
        now: i64,
    ) -> serde_json::Value {
        report_from_db(conn, names, "custom", start, end, now).unwrap()
    }

    /// 两天、两个账号的样本：
    /// * `a`：26 日 10:00 → 10:10 涨 30；27 日 09:00 → 09:10 涨 5
    /// * `b`：只有 26 日，11:00 → 11:10 涨 7
    fn seed_two_days(conn: &rusqlite::Connection) {
        write_total(conn, "a", 10.0, at("2026-11-26", 10, 0));
        write_total(conn, "a", 40.0, at("2026-11-26", 10, 10));
        write_total(conn, "a", 40.0, at("2026-11-27", 9, 0));
        write_total(conn, "a", 45.0, at("2026-11-27", 9, 10));
        write_total(conn, "b", 0.0, at("2026-11-26", 11, 0));
        write_total(conn, "b", 7.0, at("2026-11-26", 11, 10));
    }

    #[test]
    fn report_reads_finished_days_from_the_rollup_and_today_from_the_raw_rows() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-report-db");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            seed_two_days(conn);
            // 27 日还没过完：此刻只有 26 日进了汇总表
            let out = read(conn, &names(&[("b", "乙号")]), day("2026-11-25"), day("2026-11-27"), now);
            assert_eq!(out["totalCreditUsed"], 42.0, "30 + 7（26 日，读汇总表）+ 5（27 日，明细现算）");
            let accounts = out["accounts"].as_array().unwrap();
            assert_eq!(accounts.len(), 2);
            assert_eq!((accounts[0]["id"].as_str(), accounts[0]["creditUsed"].as_f64()), (Some("a"), Some(35.0)));
            assert_eq!(accounts[0]["daily"].as_array().unwrap().len(), 2, "a 两天都有读数");
            assert_eq!((accounts[1]["id"].as_str(), accounts[1]["label"].as_str()), (Some("b"), Some("乙号")));
            assert_eq!(daily_rows(conn).len(), 2, "26 日两个账号各一行");
            assert_eq!(rolled_days(conn), vec!["2026-11-26".to_string()]);

            // 只看过完的那天：全部来自汇总表，只统计合计钱包、只统计区间内
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-26"), now);
            assert_eq!(out["totalCreditUsed"], 37.0);
            assert_eq!(out["accounts"].as_array().unwrap().len(), 2);
            // 只看今天：全部来自明细
            let out = read(conn, &BTreeMap::new(), day("2026-11-27"), day("2026-11-27"), now);
            assert_eq!(out["totalCreditUsed"], 5.0);
            assert_eq!(out["accounts"].as_array().unwrap().len(), 1);
            // 区间在两条数据之间、不含任何有样本的日子：空报表，但库里有数据
            let out = read(conn, &BTreeMap::new(), day("2026-11-20"), day("2026-11-20"), now);
            assert_eq!(out["accounts"].as_array().unwrap().len(), 0);
            assert_eq!(out["firstSnapshotAt"], at("2026-11-26", 10, 0), "firstSnapshotAt 是全库最早的一条，与区间无关");
        })
        .expect("库不可用");
    }

    #[test]
    fn non_total_wallets_are_left_out_of_the_report() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-wallets");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            // 两个时刻都另带一个数值很大的非合计钱包（999 / 500）：计入的话合计会远大于 9
            let first = extract_wallets(&json!({"wallets": [{"type": TOTAL_WALLET, "creditUsed": 1.0}, {"type": "free", "creditUsed": 999.0}]}));
            let second = extract_wallets(&json!({"wallets": [{"type": TOTAL_WALLET, "creditUsed": 10.0}, {"type": "other", "creditUsed": 500.0}]}));
            write_snapshots(conn, "a", &first, at("2026-11-26", 10, 0)).unwrap();
            write_snapshots(conn, "a", &second, at("2026-11-26", 10, 10)).unwrap();
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-26"), now);
            assert_eq!(out["totalCreditUsed"], 9.0, "只取合计钱包（不含 999 / 500）");
            assert_eq!(daily_rows(conn), vec![("a".to_string(), "2026-11-26".to_string(), 9.0, 0, 2)]);
        })
        .expect("库不可用");
    }

    #[test]
    fn rolling_up_twice_changes_nothing() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-rollup-twice");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            seed_two_days(conn);
            assert_eq!(refresh_daily_rollup(conn, now).unwrap(), 1, "26 日过完了，汇总一天");
            let after_first = daily_rows(conn);
            assert_eq!(refresh_daily_rollup(conn, now).unwrap(), 0, "没有新过完的日子：这一轮什么都不做");
            assert_eq!(daily_rows(conn), after_first, "汇总表不变");
            assert_eq!(rolled_days(conn), vec!["2026-11-26".to_string()]);
        })
        .expect("库不可用");
    }

    #[test]
    fn rollup_keeps_a_reset_and_flags_a_day_with_a_single_sample() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-rollup-flags");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            // a：500 → 503（涨 3）→ 回落到 1（重置）→ 4（涨 3）：消耗 6、重置 1 次
            write_total(conn, "a", 500.0, at("2026-11-26", 10, 0));
            write_total(conn, "a", 503.0, at("2026-11-26", 10, 10));
            write_total(conn, "a", 1.0, at("2026-11-26", 10, 20));
            write_total(conn, "a", 4.0, at("2026-11-26", 10, 30));
            // b：这一天只有一条样本
            write_total(conn, "b", 8.0, at("2026-11-26", 11, 0));
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-26"), now);
            assert_eq!(out["totalCreditUsed"], 6.0, "回落那一步不计成负数，前后的上升都算");
            let accounts = out["accounts"].as_array().unwrap();
            assert_eq!(accounts.len(), 1, "b 没消耗也没重置，不出行");
            assert_eq!((accounts[0]["resets"].as_u64(), accounts[0]["partial"].as_bool()), (Some(1), Some(false)));
            assert_eq!(
                daily_rows(conn),
                vec![
                    ("a".to_string(), "2026-11-26".to_string(), 6.0, 1, 4),
                    ("b".to_string(), "2026-11-26".to_string(), 0.0, 0, 1),
                ]
            );
        })
        .expect("库不可用");
    }

    #[test]
    fn rollup_catches_up_in_batches_and_matches_a_computation_over_all_raw_rows() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-rollup-batches");
        db.with(|conn| {
            // 11 月 1 日到 10 日，每天 a 涨 10（用 write_total_raw 避免触发全局汇总节拍）
            for index in 0..10 {
                let date = day("2026-11-01") + chrono::Duration::days(index);
                let base = index as f64 * 100.0;
                let text = date.format("%Y-%m-%d").to_string();
                write_total_raw(conn, "a", base, at(&text, 10, 0));
                write_total_raw(conn, "a", base + 10.0, at(&text, 10, 10));
            }
            let now = at("2026-11-11", 12, 0);
            assert_eq!(refresh_daily_rollup(conn, now).unwrap(), ROLLUP_BATCH_DAYS, "一轮最多 7 天");
            assert_eq!(refresh_daily_rollup(conn, now).unwrap(), 3, "剩下的 3 天下一轮补齐");
            assert_eq!(refresh_daily_rollup(conn, now).unwrap(), 0);
            assert_eq!(rolled_days(conn).len(), 10);

            let from_rollup = read(conn, &BTreeMap::new(), day("2026-11-01"), day("2026-11-10"), now);
            assert_eq!(from_rollup["totalCreditUsed"], 100.0);
            assert_eq!(from_rollup["accounts"][0]["daily"].as_array().unwrap().len(), 10);
            // 与「把全部明细读回来逐条分桶」的结果逐字段一致
            let all: Vec<(String, i64, f64)> = raw_series(conn, "a").into_iter().map(|(ts, used)| ("a".to_string(), ts, used)).collect();
            let live = report(&all, &BTreeMap::new(), 0, i64::MAX, "custom", day("2026-11-01"), day("2026-11-10"));
            assert_eq!(from_rollup["accounts"], live["accounts"]);
            assert_eq!(from_rollup["totalCreditUsed"], live["totalCreditUsed"]);
        })
        .expect("库不可用");
    }

    #[test]
    fn a_sample_landing_on_an_already_rolled_day_reopens_that_day() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-reopen");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            // 26 日只有 a；27 日把 26 日汇总掉
            write_total(conn, "a", 0.0, at("2026-11-26", 10, 0));
            write_total(conn, "a", 30.0, at("2026-11-26", 10, 10));
            assert_eq!(refresh_daily_rollup(conn, now).unwrap(), 1);
            // 之后有一条 26 日的样本落进来（时钟被往回拨过了零点）
            write_total(conn, "b", 0.0, at("2026-11-26", 11, 0));
            write_total(conn, "b", 7.0, at("2026-11-26", 11, 10));
            assert!(rolled_days(conn).is_empty(), "26 日的「已汇总」标记被撤掉，等着重算");
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-26"), now);
            assert_eq!(out["totalCreditUsed"], 37.0, "重算后 b 的 7 分回来了");
            assert_eq!(rolled_days(conn), vec!["2026-11-26".to_string()]);
            assert_eq!(daily_rows(conn).len(), 2);
        })
        .expect("库不可用");
    }

    #[test]
    fn registry_is_backfilled_from_rows_written_before_it_existed() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-backfill");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            seed_two_days(conn);
            // 抹成名册 / 汇总表出现之前的状态：只有明细（抽样之前的那版二进制写下的）
            conn.execute_batch("DELETE FROM account_credit_seen; DELETE FROM account_credit_daily; DELETE FROM account_credit_daily_days; DELETE FROM account_credit_meta;").unwrap();
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-27"), now);
            assert_eq!(out["totalCreditUsed"], 42.0, "老明细照样进报表");
            let first: Vec<(String, i64)> = conn
                .prepare("SELECT account_id, first_ts FROM account_credit_seen ORDER BY account_id")
                .unwrap()
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(|row| row.unwrap())
                .collect();
            assert_eq!(first, vec![("a".to_string(), at("2026-11-26", 10, 0)), ("b".to_string(), at("2026-11-26", 11, 0))]);
            let marked: bool = conn
                .query_row("SELECT 1 FROM account_credit_meta WHERE key = 'registry_backfilled'", [], |_| Ok(()))
                .is_ok();
            assert!(marked, "补登记做过之后库里留下标记");
        })
        .expect("库不可用");
    }

    #[test]
    fn registry_is_backfilled_even_when_a_write_comes_before_the_first_report() {
        // 复现 2026-11-27 上线时的顺序：旧二进制留下了明细、没有名册；新二进制先有一次落库
        // （它登记了自己），之后才有人读报表。第一版用「名册为空」判断补登记，这里名册
        // 已经有 1 行，b 就永远进不了名册。
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-backfill-after-write");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            seed_two_days(conn);
            conn.execute_batch("DELETE FROM account_credit_seen; DELETE FROM account_credit_daily; DELETE FROM account_credit_daily_days; DELETE FROM account_credit_meta;").unwrap();
            write_total(conn, "a", 50.0, at("2026-11-27", 12, 0));
            // 这一次落库可能顺带触发一轮汇总（进程级的节拍，别的测试也在用），所以不断言
            // 此刻名册里有几行；要断言的是报表结果和名册最终齐全
            // a：昨天 30 + 今天 5 + 5；b：昨天 7
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-27"), now + 60_000);
            assert_eq!(out["totalCreditUsed"], 47.0, "b 的 7 分在：补登记不受「名册里已经有行」影响");
            let registered: i64 = conn.query_row("SELECT COUNT(*) FROM account_credit_seen", [], |row| row.get(0)).unwrap();
            assert_eq!(registered, 2);
            // 做过一次之后不再重做：把名册清空也不会再补（库里已经有标记）
            conn.execute_batch("DELETE FROM account_credit_seen").unwrap();
            read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-27"), now + 120_000);
            let registered: i64 = conn.query_row("SELECT COUNT(*) FROM account_credit_seen", [], |row| row.get(0)).unwrap();
            assert_eq!(registered, 0, "标记在，补登记不重复");
        })
        .expect("库不可用");
    }

    #[test]
    fn report_on_a_fresh_database_is_empty_not_an_error() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-fresh");
        db.with(|conn| {
            let out = read(conn, &BTreeMap::new(), day("2026-11-26"), day("2026-11-27"), at("2026-11-27", 12, 0));
            assert_eq!(out["accounts"].as_array().unwrap().len(), 0);
            assert!(out["firstSnapshotAt"].is_null());
            assert!(table_exists(conn), "表随第一次读取建出来");
            assert_eq!(refresh_daily_rollup(conn, at("2026-11-27", 12, 0)).unwrap(), 0);
        })
        .expect("库不可用");
    }

    #[test]
    fn rollup_on_the_write_path_runs_only_when_the_interval_has_passed() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-gate");
        db.with(|conn| {
            seed_two_days(conn);
            let now = at("2026-11-27", 12, 0);
            let next = AtomicI64::new(0);
            // 还没到下一次检查的时刻：不汇总
            next.store(now + 1, Ordering::Relaxed);
            rollup_if_due(conn, now, &next);
            assert!(rolled_days(conn).is_empty());
            assert_eq!(next.load(Ordering::Relaxed), now + 1, "没到点不改节拍");
            // 到点了：汇总，并把下一次检查推到一个间隔之后
            rollup_if_due(conn, now + 1, &next);
            assert_eq!(rolled_days(conn), vec!["2026-11-26".to_string()]);
            assert_eq!(next.load(Ordering::Relaxed), now + 1 + ROLLUP_INTERVAL_MS);
            // 间隔内的写入不再触发：拿「27 日也过完了」的时刻去试，它不该被汇总
            rollup_if_due(conn, now + ROLLUP_INTERVAL_MS, &next);
            assert_eq!(rolled_days(conn).len(), 1);
        })
        .expect("库不可用");
    }

    fn seed_daily_requests(conn: &rusqlite::Connection, day: &str, accounts: &[&str]) {
        let stats: Vec<Value> = accounts
            .iter()
            .map(|id| json!({"accountId": id, "requests": 5, "successful": 5, "tokens": 1000}))
            .collect();
        conn.execute(
            "INSERT OR REPLACE INTO request_daily (date, requests, successful, tokens, account_stats)
             VALUES (?1, 10, 10, 2000, ?2)",
            params![day, serde_json::to_string(&stats).unwrap()],
        )
        .unwrap();
    }

    #[test]
    fn balance_only_accounts_record_throttle_rollup_and_ignore_recharges() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-balance-only");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            // 活跃账号在当天有真实调用记录
            seed_daily_requests(conn, "2026-11-26", &["wb-1", "rc-1"]);
            seed_daily_requests(conn, "2026-11-27", &["wb-1"]);

            // WorkBuddy 账号：26 日 10:00 余额 500 -> 10:02 变 490（不满 MIN_GAP_MS 跳过）->
            // 10:10 变 460（消耗 40）-> 10:20 签到涨到 560（不计入消耗）-> 10:30 降到 545（再消耗 15）
            // 27 日 09:00 545 -> 09:10 535（消耗 10）
            let write_wb = |remaining: f64, ts: i64| {
                let snaps = extract_wallets(&json!({"totalLeft": remaining, "credits": [{"remain": remaining}]}));
                write_snapshots(conn, "wb-1", &snaps, ts).unwrap();
            };
            write_wb(500.0, at("2026-11-26", 10, 0));
            write_wb(490.0, at("2026-11-26", 10, 2));
            write_wb(460.0, at("2026-11-26", 10, 10));
            write_wb(560.0, at("2026-11-26", 10, 20));
            write_wb(545.0, at("2026-11-26", 10, 30));
            write_wb(545.0, at("2026-11-27", 9, 0));
            write_wb(535.0, at("2026-11-27", 9, 10));

            // Raccoon 账号：仅有 wallets[].balance，26 日消耗 20
            let write_rc = |daily: f64, reward: f64, ts: i64| {
                let snaps = extract_wallets(&json!({"wallets": [
                    {"type": "daily_points", "balance": daily},
                    {"type": "reward_points", "balance": reward},
                ]}));
                write_snapshots(conn, "rc-1", &snaps, ts).unwrap();
            };
            write_rc(100.0, 50.0, at("2026-11-26", 11, 0));
            write_rc(80.0, 50.0, at("2026-11-26", 11, 10));

            // CodeArts 账号同库共存：26 日消耗 30
            write_total(conn, "ca-1", 10.0, at("2026-11-26", 10, 0));
            write_total(conn, "ca-1", 40.0, at("2026-11-26", 10, 10));

            let out = read(
                conn,
                &names(&[("wb-1", "WorkBuddy"), ("rc-1", "Raccoon"), ("ca-1", "CodeArts")]),
                day("2026-11-26"),
                day("2026-11-27"),
                now,
            );
            // wb-1: 26 日 55 + 27 日 10 = 65；ca-1: 30；rc-1: 20；总计 115
            assert_eq!(out["totalCreditUsed"], 115.0);
            assert_eq!(out["totalCreditExpired"], 0.0);
            assert_eq!(out["firstSnapshotAt"], at("2026-11-26", 10, 0));
            let accounts = out["accounts"].as_array().unwrap();
            assert_eq!(accounts.len(), 3);
            assert_eq!((accounts[0]["id"].as_str(), accounts[0]["creditUsed"].as_f64(), accounts[0]["resets"].as_u64()), (Some("wb-1"), Some(65.0), Some(0)));
            assert_eq!((accounts[1]["id"].as_str(), accounts[1]["creditUsed"].as_f64()), (Some("ca-1"), Some(30.0)));
            assert_eq!((accounts[2]["id"].as_str(), accounts[2]["creditUsed"].as_f64()), (Some("rc-1"), Some(20.0)));
            assert_eq!(rolled_days(conn), vec!["2026-11-26".to_string()]);
        })
        .expect("库不可用");
    }

    #[test]
    fn splits_expired_credits_from_real_usage_via_requests_and_upstream_metadata() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-expiry-split");
        let now = at("2026-12-24", 14, 0);
        db.with(|conn| {
            // 仅 wb-active 今天有真实请求；autoclaw-idle 和 chatglm-idle 无请求
            seed_daily_requests(conn, "2026-12-24", &["wb-active"]);

            // 1. AutoClaw 闲置账号：零点签到 +200 后 7 天前积分过期 -600（无请求）
            let ac1 = json!({"available": 4200.0, "unit": "积分"});
            let ac2 = json!({"available": 3600.0, "unit": "积分"});
            write_snapshots_with_usage(conn, "autoclaw-idle", &extract_wallets(&ac1), Some(&ac1), at("2026-12-24", 0, 5)).unwrap();
            write_snapshots_with_usage(conn, "autoclaw-idle", &extract_wallets(&ac2), Some(&ac2), at("2026-12-24", 0, 15)).unwrap();

            // 2. 智谱清言：即使明天有请求，显式「积分过期 -200」流水也应直接归入过期
            seed_daily_requests(conn, "2026-12-24", &["wb-active", "chatglm-mixed"]);
            let glm1 = json!({
                "available": 92345.0,
                "credits": [{"name": "积分", "remain": 92345.0}]
            });
            let glm2 = json!({
                "available": 92135.0,
                "credits": [
                    {"name": "积分", "remain": 92135.0},
                    {"name": "积分过期", "amount": -200.0, "at": at("2026-12-24", 0, 7), "record": true}
                ]
            });
            write_snapshots_with_usage(conn, "chatglm-mixed", &extract_wallets(&glm1), Some(&glm1), at("2026-12-24", 0, 3)).unwrap();
            // 总下降 210：200 显式过期 + 10 实际使用
            write_snapshots_with_usage(conn, "chatglm-mixed", &extract_wallets(&glm2), Some(&glm2), at("2026-12-24", 0, 13)).unwrap();

            // 3. WorkBuddy 活跃账号：同区间里有一个 30 积分礼包到点过期，同时正常调用消耗 15
            let exp_ts = at("2026-12-24", 0, 35);
            let wb1 = json!({
                "totalLeft": 1075.0,
                "credits": [
                    {"name": "Bonus Pack", "grantAt": at("2026-11-24", 0, 35), "expireAt": exp_ts, "remain": 30.0, "total": 30.0, "used": 0.0},
                    {"name": "Base", "remain": 1045.0, "total": 1045.0, "used": 0.0}
                ]
            });
            let wb2 = json!({
                "totalLeft": 1030.0,
                "credits": [
                    {"name": "Base", "remain": 1030.0, "total": 1045.0, "used": 15.0}
                ]
            });
            write_snapshots_with_usage(conn, "wb-active", &extract_wallets(&wb1), Some(&wb1), at("2026-12-24", 0, 25)).unwrap();
            write_snapshots_with_usage(conn, "wb-active", &extract_wallets(&wb2), Some(&wb2), at("2026-12-24", 0, 45)).unwrap();

            let out = read(
                conn,
                &names(&[("autoclaw-idle", "AutoClaw"), ("chatglm-mixed", "智谱"), ("wb-active", "WorkBuddy")]),
                day("2026-12-24"),
                day("2026-12-24"),
                now,
            );
            // 总使用 = 10 (chatglm) + 15 (wb) = 25；总过期 = 600 (autoclaw) + 200 (chatglm) + 30 (wb) = 830
            assert_eq!(out["totalCreditUsed"], 25.0);
            assert_eq!(out["totalCreditExpired"], 830.0);
            let accounts = out["accounts"].as_array().unwrap();
            assert_eq!(accounts.len(), 3);
            let by_id: BTreeMap<&str, &Value> = accounts
                .iter()
                .map(|row| (row["id"].as_str().unwrap(), row))
                .collect();
            assert_eq!((by_id["wb-active"]["creditUsed"].as_f64(), by_id["wb-active"]["creditExpired"].as_f64()), (Some(15.0), Some(30.0)));
            assert_eq!((by_id["chatglm-mixed"]["creditUsed"].as_f64(), by_id["chatglm-mixed"]["creditExpired"].as_f64()), (Some(10.0), Some(200.0)));
            assert_eq!((by_id["autoclaw-idle"]["creditUsed"].as_f64(), by_id["autoclaw-idle"]["creditExpired"].as_f64()), (Some(0.0), Some(600.0)));
        })
        .expect("库不可用");
    }

    #[test]
    fn migration_reopens_old_rolled_days_and_reclassifies_expired_history() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-expiry-migrate");
        let now = at("2026-12-24", 12, 0);
        db.with(|conn| {
            // 构造旧版落库形态：23 日已汇总（全算进 credit_used=400），但无请求且未做 expiry_split_v1 迁移
            let ac1 = json!({"available": 4000.0, "unit": "积分"});
            let ac2 = json!({"available": 3600.0, "unit": "积分"});
            write_snapshots_with_usage(conn, "ac-1", &extract_wallets(&ac1), Some(&ac1), at("2026-12-23", 0, 5)).unwrap();
            write_snapshots_with_usage(conn, "ac-1", &extract_wallets(&ac2), Some(&ac2), at("2026-12-23", 0, 15)).unwrap();
            conn.execute_batch(
                "DELETE FROM account_credit_meta WHERE key = 'expiry_split_v1';
                 INSERT OR REPLACE INTO account_credit_daily (account_id, day, credit_used, credit_expired, resets, samples)
                   VALUES ('ac-1', '2026-12-23', 400.0, 0.0, 0, 2);
                 INSERT OR REPLACE INTO account_credit_daily_days (day) VALUES ('2026-12-23');",
            )
            .unwrap();

            let out = read(conn, &names(&[("ac-1", "AutoClaw")]), day("2026-12-23"), day("2026-12-23"), now);
            assert_eq!(out["totalCreditUsed"], 0.0, "迁移重算后零请求账号的 400 不再算作使用");
            assert_eq!(out["totalCreditExpired"], 400.0, "迁移重算后应归入过期积分");
        })
        .expect("库不可用");
    }

    #[test]
    fn report_includes_provider_and_label_when_available() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("credit-snapshots-provider");
        let now = at("2026-11-27", 12, 0);
        db.with(|conn| {
            write_total(conn, "acc-1", 10.0, at("2026-11-27", 9, 0));
            write_total(conn, "acc-1", 25.0, at("2026-11-27", 10, 0));
            write_total(conn, "local-direct:workbuddy:me", 5.0, at("2026-11-27", 9, 0));
            write_total(conn, "local-direct:workbuddy:me", 12.0, at("2026-11-27", 10, 0));

            let mut identities = BTreeMap::new();
            identities.insert(
                "acc-1".to_string(),
                AccountIdentity {
                    label: "主账号".to_string(),
                    provider: "workbuddy-intl".to_string(),
                },
            );
            let out = report_from_db_with_identities(
                conn,
                &identities,
                "custom",
                day("2026-11-27"),
                day("2026-11-27"),
                now,
            )
            .unwrap();
            let accounts = out["accounts"].as_array().unwrap();
            assert_eq!(accounts.len(), 2);
            assert_eq!(accounts[0]["label"], "主账号");
            assert_eq!(accounts[0]["provider"], "workbuddy-intl");
            assert!(accounts[0]["providerLabel"].as_str().is_some_and(|s| !s.is_empty()));
            assert_eq!(accounts[1]["provider"], "workbuddy");
            assert!(accounts[1]["providerLabel"].as_str().is_some_and(|s| !s.is_empty()));
        })
        .expect("库不可用");
    }
}
