//! 每账号的**余额查询记录**（`account_usage_records` 表）与选路用的**内存事实表**。
//!
//! ── 这个模块解决什么问题 ─────────────────────────────────────
//! 全局「定时查询积分」退役后，余额查询按账号各自到期触发（`core::usage_query`
//! 的心跳循环）。每账号一条记录（一账号一行，主键即账号 id，重复写入天然是
//! UPSERT）取代旧 kv 快照成为「这个账号最近一次查到多少」的权威存放处：
//!   - **逐条更新**：某个账号到点只写它自己那一行，不再整份快照读改写；
//!   - **选路零 IO**：转发选路（余额不足跳过）每条请求都要比一次余额，
//!     内存里那份 `BalanceFact`（账号 id → 最近成功读数的数字）让它变成
//!     纳秒级的查表 —— 从 JSON 现场解析或整份快照读库都撑不住这个频率。
//!
//! ── 失败保留上次成功的数值（OmniProxy 同一取舍）──────────────
//! `remaining` 只在查询**成功**时覆写：失败行保留上次成功的数字，欠费状态
//! 不会因为「这次查询失败」被放行（避免「查询失败 → 放行 → 402」的窗口期）；
//! 恢复需要查询成功且数值回到阈值之上。失败本身的展示信息在 `error` / `code`
//! 两列，与数值互不覆盖。首次失败（此前从未成功过）没有可保留的数值，
//! `remaining` 为 NULL —— 选路判定「判不出」一律放行，不猜。
//!
//! ── 请求发出**之前**就记一笔尝试 ─────────────────────────────
//! 心跳路径在发出查询前先 `mark_attempt`（与 `core::task_state` 的 claim 同一
//! 硬约束）：「请求途中被杀」不会留下「没跑过」的状态，下一轮仍按间隔来，
//! 不会因崩溃循环把上游打成高频。同一轮的额外重试不会写入失败结果，耗尽
//! 重试次数后才记录本轮失败，下一轮照常按间隔安排。
//!
//! ── 双实例共用同一个库 ──────────────────────────────────────
//! 桌面壳允许开发版与正式版并存。本模块没有跨进程占位（余额查询是只读的，
//! 两个进程偶尔各查一次的代价可以忽略），但 `mark_attempt` 先行的写法把
//! 窗口压到「两次读库之间」，实际几乎不会撞上。
//!
//! ── 硬约束：持锁（连接锁）期间不打日志 ──────────────────────
//! 与 `core::task_state` 同一条：`Db::with*` 拿的是全局唯一的连接锁，而
//! `logging::log` 要往同一个库写 `logs` 表 —— 闭包里打日志会当场死锁。
//! 日志一律在闭包之外打。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::server::core::account_store::store_util::js_truthy;
use crate::server::db::Db;
use crate::server::logging;

mod cache;

/// 旧 kv 快照键（全局「定时查询积分」时代的存放处）。
/// 保留在 `db::schema::RESERVED_KV_KEYS` 里：迁移中断（导入失败不删键）时，
/// 配置写入的「删除已不存在的键」不能把它误清 —— 那是唯一还能重试的来源。
const LEGACY_SNAPSHOT_KEY: &str = "usageQuerySnapshot";

static DB: OnceLock<Option<Db>> = OnceLock::new();

/// 余额事实：选路跳过判定读的**内存副本**（账号 id → 最近一次成功读数）。
#[derive(Clone, Copy, Debug)]
pub struct BalanceFact {
    /// 最近一次成功查询的余额数字（与余额列同一口径）。`None` = 判不出
    /// （unlimited、无读数、形状不认）—— 跳过判定一律放行。
    pub remaining: Option<f64>,
}

fn facts_slot() -> &'static Mutex<HashMap<String, BalanceFact>> {
    static FACTS: OnceLock<Mutex<HashMap<String, BalanceFact>>> = OnceLock::new();
    FACTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 一条余额查询记录（读侧形状；行不存在时各字段取缺省值）。
#[derive(Clone, Debug)]
pub struct UsageRecord {
    /// 最近一次**成功**查询的归一化余额 JSON（余额列的渲染原料）。
    pub usage: Option<Value>,
    /// 最近一次失败的原因（成功行清空）。
    pub error: Option<String>,
    pub diagnostics: Option<Value>,
    /// 失败的机器可识别标记（如「未配置查询凭证」）。
    pub code: Option<String>,
    /// 数值投影（成功时从 usage 提出；失败保留上次成功值；判不出为 NULL）。
    pub remaining: Option<f64>,
    pub unlimited: bool,
    /// 最近一次成功 / 尝试的时刻（毫秒；0 = 从未）。
    pub last_success_at: i64,
    pub last_attempt_at: i64,
    pub query_config: String,
    pub query_request_id: String,
}

/// 一次查询的**结果**（成功带 usage，失败带 error；两者都不给 = 行为未定义，
/// 调用方保证二选一）。
pub struct UsageOutcome {
    pub usage: Option<Value>,
    pub error: Option<String>,
    pub code: Option<String>,
    pub diagnostics: Option<Value>,
}

pub fn install(db: Option<Db>) {
    let _ = DB.set(db);
    migrate_legacy_snapshot();
    reload_facts();
}

fn database() -> Option<&'static Db> {
    DB.get().and_then(Option::as_ref)
}

// ─── 读 ──────────────────────────────────────────────────────

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<UsageRecord> {
    let usage_text: Option<String> = row.get("usage")?;
    let diagnostics_text: Option<String> = row.get("diagnostics")?;
    let usage = usage_text.and_then(|text| serde_json::from_str(&text).ok());
    let mut remaining = row.get::<_, Option<f64>>("remaining")?;
    let mut unlimited = row.get::<_, i64>("unlimited").unwrap_or(0) != 0;
    if remaining.is_none() && !unlimited {
        if let Some(usage) = usage.as_ref() {
            let (derived, derived_unlimited) = extract_remaining(usage);
            remaining = derived;
            unlimited = derived_unlimited;
        }
    }
    Ok(UsageRecord {
        usage,
        error: row.get("error")?,
        diagnostics: diagnostics_text.and_then(|text| serde_json::from_str(&text).ok()),
        code: row.get("code")?,
        remaining,
        unlimited,
        last_success_at: row.get("last_success_at").unwrap_or(0),
        last_attempt_at: row.get("last_attempt_at").unwrap_or(0),
        query_config: row.get("query_config").unwrap_or_default(),
        query_request_id: row.get("query_request_id").unwrap_or_default(),
    })
}

const RECORD_COLUMNS: &str =
    "usage, error, code, diagnostics, remaining, unlimited, last_success_at, last_attempt_at, query_config, query_request_id";

/// 某账号的最近一条记录（没有 = 全缺省：从未查过）。
pub fn load(account_id: &str) -> UsageRecord {
    let fallback = UsageRecord {
        usage: None,
        error: None,
        diagnostics: None,
        code: None,
        remaining: None,
        unlimited: false,
        last_success_at: 0,
        last_attempt_at: 0,
        query_config: String::new(),
        query_request_id: String::new(),
    };
    let Some(db) = database() else { return fallback };
    db.with(|conn| {
        conn.query_row(
            &format!(
                "SELECT {RECORD_COLUMNS} FROM account_usage_records WHERE account_id = ?1"
            ),
            [account_id],
            row_to_record,
        )
        .optional()
        .unwrap_or_default()
    })
    .flatten()
    .unwrap_or(fallback)
}

/// 全部记录（快照接口的组装原料）。库不可用时给空表 —— 上层按「没查过」降级。
pub fn load_all() -> HashMap<String, UsageRecord> {
    let Some(db) = database() else { return HashMap::new() };
    db.with(|conn| {
        let Ok(mut statement) = conn.prepare(&format!(
            "SELECT account_id, {RECORD_COLUMNS} FROM account_usage_records"
        )) else {
            return HashMap::new();
        };
        let rows = statement.query_map([], |row| {
            let account_id: String = row.get("account_id")?;
            Ok((account_id, row_to_record(row)?))
        });
        let Ok(rows) = rows else { return HashMap::new() };
        rows.filter_map(|item| item.ok()).collect::<HashMap<_, _>>()
    })
    .unwrap_or_default()
}

pub(crate) fn cached_snapshot() -> Arc<HashMap<String, UsageRecord>> {
    cache::snapshot()
}

/// 余额记录表的单调修订号（库写入或切库/恢复时都会变化），供余额快照做条件跳过。
pub(crate) fn revision() -> u64 {
    let usage_rev = database().map(|db| db.usage_revision()).unwrap_or(0);
    let db_gen = crate::server::db::query_cache_generation();
    usage_rev ^ db_gen.rotate_left(32)
}

/// 投影给前端快照展示的精简余额对象：保留全部界面消费字段，剔除仅作调试留档的
/// 巨型上游原始报文（`raw`、`subscriptionRaw` 以及非原始标量的 `status` 对象），
/// 不修改数据库中的原始记录。
pub(crate) fn compact_for_snapshot(usage: &Value) -> Value {
    let Some(map) = usage.as_object() else {
        return usage.clone();
    };
    let needs_strip = map.contains_key("raw")
        || map.contains_key("subscriptionRaw")
        || map.get("status").is_some_and(|v| v.is_object() || v.is_array());
    if !needs_strip {
        return usage.clone();
    }
    let mut out = serde_json::Map::with_capacity(map.len());
    for (k, v) in map {
        if k == "raw" || k == "subscriptionRaw" {
            continue;
        }
        if k == "status" && (v.is_object() || v.is_array()) {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

/// 选路用的余额事实快照（内存查表，调用方克隆一份小 Map）。
pub fn balance_facts() -> HashMap<String, BalanceFact> {
    facts_slot()
        .lock()
        .map(|facts| facts.clone())
        .unwrap_or_default()
}

// ─── 写 ──────────────────────────────────────────────────────

/// 记一笔「尝试开始」（心跳路径在**发请求之前**调用，见模块头）。
/// 只推进时间戳，不动上一次的结果 —— 查询还没回来，旧读数仍是最新事实。
pub fn mark_attempt(account_id: &str) {
    let now = logging::now_ms();
    let Some(db) = database() else { return };
    let failed = db.with_mut(|conn| {
        conn.execute(
            "INSERT INTO account_usage_records (account_id, last_attempt_at, updated_at)
             VALUES (?1, ?2, ?2)
             ON CONFLICT(account_id) DO UPDATE SET
               last_attempt_at = excluded.last_attempt_at,
               updated_at = excluded.updated_at",
            params![account_id, now],
        )
        .is_err()
    });
    if failed != Some(false) {
        logging::verbose("[Usage]", &format!("账号 {account_id} 余额查询占位失败（库里没记上本次尝试）"));
    }
}

/// 写入一次查询的结果（成功覆写数值，失败只写原因 —— 见模块头的取舍）。
/// 内存事实表同步更新：成功且有数字 → 刷新；成功但判不出（unlimited / 形状不认）
/// → 摘除（不能让一个过期的旧数字把账号永久挡在选路之外）。
pub fn write_result(account_id: &str, outcome: &UsageOutcome, query_config: &str, request_id: &str) -> bool {
    let now = logging::now_ms();
    let Some(db) = database() else { return false };
    // 闭包返回 `(是否成功, 成功时提出的数字)`：失败分支只写原因、保留旧数值
    // （SQL 里就不碰 usage / remaining / last_success 三列），事实表按它更新。
    // `with_mut` 本身再包一层 Option（锁中毒 = None），match 前先 flatten。
    let written = db.with_mut(|conn| -> Option<(bool, Option<f64>)> {
        match outcome.usage.as_ref() {
            Some(usage) => {
                let (remaining, unlimited) = extract_remaining(usage);
                let usage_text = serde_json::to_string(usage).ok()?;
                conn.execute(
                    "INSERT INTO account_usage_records
                       (account_id, usage, error, code, remaining, unlimited,
                        last_success_at, last_attempt_at, updated_at, query_config, query_request_id)
                     VALUES (?1, ?2, NULL, NULL, ?3, ?4, ?5, ?5, ?5, ?6, ?7)
                     ON CONFLICT(account_id) DO UPDATE SET
                       usage = excluded.usage,
                       error = NULL,
                       code = NULL,
                       diagnostics = NULL,
                       remaining = excluded.remaining,
                       unlimited = excluded.unlimited,
                       last_success_at = excluded.last_success_at,
                       last_attempt_at = excluded.last_attempt_at,
                       updated_at = excluded.updated_at,
                       query_config = excluded.query_config,
                       query_request_id = excluded.query_request_id",
                    params![account_id, usage_text, remaining, unlimited as i64, now, query_config, request_id],
                )
                .ok()?;
                Some((true, remaining))
            }
            None => {
                let error = outcome.error.as_deref().unwrap_or("查询失败");
                let diagnostics = outcome.diagnostics.as_ref().filter(|value| value.is_object())
                    .and_then(|value| serde_json::to_string(value).ok());
                conn.execute(
                    "INSERT INTO account_usage_records
                       (account_id, error, code, last_attempt_at, updated_at, query_request_id, diagnostics)
                     VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)
                     ON CONFLICT(account_id) DO UPDATE SET
                       error = excluded.error,
                       code = excluded.code,
                       last_attempt_at = excluded.last_attempt_at,
                       updated_at = excluded.updated_at,
                       query_request_id = excluded.query_request_id,
                       diagnostics = excluded.diagnostics",
                    params![account_id, error, outcome.code, now, request_id, diagnostics],
                )
                .ok()?;
                Some((false, None))
            }
        }
    })
    .flatten();
    if matches!(written, Some((true, _))) {
        if let Some(usage) = &outcome.usage {
            crate::server::core::limiter::sources::note(account_id, usage, query_config);
            crate::server::core::account_order::note_usage(account_id, usage, query_config);
            // 积分快照（本地定制）：在 `with_mut` 闭包之外调用，内部自己取库锁，不重入。
            crate::server::core::credit_snapshots::record(account_id, usage, now);
            crate::server::core::daily_credit_burn::record(account_id, usage, now);
        }
    }
    match written {
        // 成功且判出了数字 → 刷新事实
        Some((true, Some(remaining))) => {
            if let Ok(mut facts) = facts_slot().lock() {
                facts.insert(account_id.to_string(), BalanceFact { remaining: Some(remaining) });
            }
        }
        // 成功但判不出 → 摘除旧事实（unlimited / 形状变化后不再被旧数字挡路）
        Some((true, None)) => {
            if let Ok(mut facts) = facts_slot().lock() {
                facts.remove(account_id);
            }
        }
        // 失败（或库不可用）→ 事实保持不动（上次成功的数字继续生效，见模块头）
        _ => {}
    }
    written.is_some()
}

/// 清掉「账号已被删除」的孤儿行（心跳循环每轮顺手一次，一条 SQL）。
pub fn prune_orphans() {
    let Some(db) = database() else { return };
    db.with_mut(|conn| {
        conn.execute(
            "DELETE FROM account_usage_records
             WHERE account_id NOT IN (SELECT id FROM accounts)",
            [],
        )
        .ok()
    });
    crate::server::core::daily_credit_burn::prune_orphans();
}

// ─── 余额数字的提取口径（与余额列同源）─────────────────────

fn is_percent_unit(unit: &str) -> bool {
    matches!(
        unit.trim().to_ascii_lowercase().as_str(),
        "%" | "percent" | "percentage"
    )
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse::<f64>().ok())
        })
        .filter(|value| value.is_finite())
}

fn non_local_sources(fields: &serde_json::Map<String, Value>) -> Vec<&serde_json::Map<String, Value>> {
    fields
        .get("quotaSources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|source| {
            source.get("localOnly").and_then(Value::as_bool) != Some(true)
                && source.get("localEstimate").and_then(Value::as_bool) != Some(true)
        })
        .collect()
}

fn single_scalar_window<'a>(
    fields: &'a serde_json::Map<String, Value>,
    top_unit: &str,
) -> Option<&'a serde_json::Map<String, Value>> {
    let primary: Vec<&serde_json::Map<String, Value>> = fields
        .get("windows")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_object)
        .filter(|window| window.get("aside").and_then(Value::as_bool) != Some(true))
        .collect();
    if primary.len() != 1 {
        return None;
    }
    let window = primary[0];
    let unit = window.get("unit").and_then(Value::as_str).unwrap_or(top_unit);
    let grouped = window
        .get("group")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty());
    let cycle = window
        .get("window")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty());
    let has_percent = finite_number(window.get("remainingPercent")).is_some();
    let rolling = finite_number(window.get("resetsAt")).is_some_and(|at| at > 0.0);
    if is_percent_unit(unit) || grouped || cycle || has_percent || rolling {
        return None;
    }
    Some(window)
}

/// 归一化余额 JSON → `(剩余数字, unlimited)`。
///
/// 口径与前端共用规则（`ui-shared/usage-readings.ts` 的 `usageHeadlineAmountOf`）一致：
///   - workbuddy 既有形状认 `totalLeft` 键，`unlimited` 真值 = ∞（判不出数字）；
///   - 归一化形状认 `available`（显式为 `null` 时尊重插件声明，不强行兜底）；
///   - 两者均缺省且非百分比单位时，从明确 `id="account"` 来源、唯一非本地非周期
///     绝对值来源或唯一非分组非周期绝对值主窗口兜底提取，避免把多时间窗口或重叠分项误加。
pub fn extract_remaining(usage: &Value) -> (Option<f64>, bool) {
    let Some(fields) = usage.as_object() else { return (None, false) };
    let unlimited = fields.get("unlimited").map(js_truthy).unwrap_or(false);
    if unlimited {
        return (None, true);
    }
    if let Some(total_left) = fields.get("totalLeft") {
        return (finite_number(Some(total_left)), false);
    }
    if let Some(available) = fields.get("available") {
        return (finite_number(Some(available)), false);
    }
    let top_unit = fields.get("unit").and_then(Value::as_str).unwrap_or("");
    if is_percent_unit(top_unit) {
        return (None, false);
    }
    let sources = non_local_sources(fields);
    if let Some(account) = sources
        .iter()
        .find(|source| source.get("id").and_then(Value::as_str) == Some("account"))
    {
        if account.get("unlimited").map(js_truthy).unwrap_or(false) {
            return (None, true);
        }
        let unit = account.get("unit").and_then(Value::as_str).unwrap_or(top_unit);
        if is_percent_unit(unit) {
            return (None, false);
        }
        return (finite_number(account.get("remaining")), false);
    }
    if sources.len() == 1 {
        let source = sources[0];
        if source.get("unlimited").map(js_truthy).unwrap_or(false) {
            return (None, true);
        }
        let unit = source.get("unit").and_then(Value::as_str).unwrap_or(top_unit);
        let rolling = finite_number(source.get("resetsAt")).is_some_and(|at| at > 0.0);
        if !is_percent_unit(unit) && !rolling {
            return (finite_number(source.get("remaining")), false);
        }
        return (None, false);
    }
    if !sources.is_empty() {
        return (None, false);
    }
    if let Some(window) = single_scalar_window(fields, top_unit) {
        if window.get("unlimited").map(js_truthy).unwrap_or(false) {
            return (None, true);
        }
        let remaining = finite_number(window.get("remaining"))
            .or_else(|| finite_number(window.get("balance")));
        return (remaining, false);
    }
    (None, false)
}

/// 提取余额主单位：顶层 `unit` > `account` / 兜底单来源 / 单主窗口单位 > `totalLeft` 默认「积分」。
pub fn extract_unit(usage: &Value) -> String {
    let Some(fields) = usage.as_object() else { return String::new() };
    if let Some(unit) = fields
        .get("unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|unit| !unit.is_empty())
    {
        return unit.to_string();
    }
    let sources = non_local_sources(fields);
    if let Some(unit) = sources
        .iter()
        .find(|source| source.get("id").and_then(Value::as_str) == Some("account"))
        .and_then(|source| source.get("unit").and_then(Value::as_str))
        .map(str::trim)
        .filter(|unit| !unit.is_empty())
    {
        return unit.to_string();
    }
    if !fields.contains_key("totalLeft") && !fields.contains_key("available") {
        if sources.len() == 1 {
            if let Some(unit) = sources[0]
                .get("unit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|unit| !unit.is_empty())
            {
                return unit.to_string();
            }
        }
        if sources.is_empty() {
            if let Some(unit) = single_scalar_window(fields, "")
                .and_then(|window| window.get("unit").and_then(Value::as_str))
                .map(str::trim)
                .filter(|unit| !unit.is_empty())
            {
                return unit.to_string();
            }
        }
    }
    if fields.contains_key("totalLeft") {
        "积分".to_string()
    } else {
        String::new()
    }
}

// ─── 账号上的查询配置读取（调度与选路共用的判定口径）─────────

/// 每账号自动查询的间隔上下限（秒）：30 秒 ~ 1 天。写入侧
/// （`account_store::apply_patch`）与读取侧共用这一对常量 —— 两处各写一份
/// 「迟早会漂」。
pub const MIN_QUERY_INTERVAL_SECONDS: i64 = 30;
pub const MAX_QUERY_INTERVAL_SECONDS: i64 = 86_400;

/// 账号记录上**没有** `usageQuery` / `lowBalance` 配置时的缺省口径。
///
/// 缺省开启自动查询，但默认间隔拉长至 10 分钟（600 秒）：既避免升级后静默停更，
/// 也避免高频全量轮询触发上游风控；发生真实模型调用时由 `usage_query::schedule`
/// 自动唤醒短冷却补查，空闲与同代理出口账号自动降频错峰。
pub const DEFAULT_QUERY_INTERVAL_SECONDS: i64 = 600;
pub const DEFAULT_QUERY_RETRIES: u64 = 3;
pub const MAX_QUERY_RETRIES: u64 = 10;
pub const DEFAULT_QUERY_TIMEOUT_SECONDS: u64 = 60;
pub const MAX_QUERY_TIMEOUT_SECONDS: u64 = 180;
pub const SCHEDULE_MODE_GLOBAL: &str = "global";
pub const SCHEDULE_MODE_FIXED: &str = "fixed";

/// 单账号的余额自动查询调度模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageScheduleMode {
    /// 遵循全局智能调度策略（默认：活跃补查、空闲/禁用降频、同出口错峰）。
    #[default]
    Global,
    /// 严格按账号设定的固定间隔执行，跳过全局补查、降频与同出口错峰。
    Fixed,
}

impl UsageScheduleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => SCHEDULE_MODE_GLOBAL,
            Self::Fixed => SCHEDULE_MODE_FIXED,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            SCHEDULE_MODE_GLOBAL => Some(Self::Global),
            SCHEDULE_MODE_FIXED => Some(Self::Fixed),
            _ => None,
        }
    }
}

pub fn query_schedule_mode_of(account: &Value) -> UsageScheduleMode {
    account
        .get("usageQuery")
        .and_then(|config| config.get("scheduleMode"))
        .and_then(Value::as_str)
        .and_then(UsageScheduleMode::parse)
        .unwrap_or(UsageScheduleMode::Global)
}

pub fn query_timeout_of(config: Option<&Value>) -> u64 {
    config.and_then(|value| value.get("timeoutSeconds")).and_then(Value::as_u64)
        .filter(|value| (15..=MAX_QUERY_TIMEOUT_SECONDS).contains(value)).unwrap_or(DEFAULT_QUERY_TIMEOUT_SECONDS)
}
pub const DEFAULT_LOW_BALANCE_THRESHOLD: f64 = 1.0;

/// Cline 免费池的 provider id（从注册表推导，与 `account_store::CLINE_FREE_PROVIDER_ID`
/// 同源 —— 注册表改了 id 这里跟着变）。
const CLINE_FREE_PROVIDER: &str = crate::server::core::providers::kind_id(
    crate::server::core::providers::ProviderKind::ClineFree,
);

/// 各 provider 缺省的「余额不足处理」档（记录上没有 `lowBalance` 配置时用）。
///
/// 这个函数只描述**旧 `lowBalance` 字段**的缺省视图；限制器上线后真正的缺省
/// 规则在 `limiter::default_rules`。
///
/// ── 判据顺序：插件申报优先 ──────────────────────────────────
/// 「这一家的缺省怎么处理」属于 provider 知识，插件在握手时申报（经
/// `AccountFeatures::default_limiters`）。旧字段只能表达「跳过 / 不处理」两档，
/// 所以映射是：申报里**有一条余额规则且动作是跳过** → `skip`，否则 → `off`
/// （Token 规则、空规则集都表达不了，显示 off 比显示一个不会生效的「跳过」诚实）。
///
/// 没申报（旧插件）才走下面的内置表：
/// - **Cline 免费池（`cline-free`）→ `off`（不处理）**：免费池的 credit 长期
///   贴着 0 走、用超了还是负数（欠费是常态），跳过档的缺省阈值 1 会把几乎
///   整个池从选路里剔掉。免费池能不能用交给上游裁决（真没钱时 402 自会按
///   错误处置轮换），不靠余额读数预判。
/// - **其余 provider → `skip`（跳过）**：没钱让路、有钱照常、余额回升自动
///   恢复，不需要任何人善后（历史缺省，不变）。
pub fn default_low_balance_mode(provider: &str) -> &'static str {
    if provider == crate::server::core::account_store::codearts_accounts::CODEARTS_PROVIDER_ID {
        return "skip";
    }
    if let Some(declared) = crate::server::core::plugin_host::account_features_of(provider) {
        if let Some(rules) = declared.default_limiters {
            let balance_skip = rules.iter().any(|rule| {
                rule.kind == agent2api_provider_protocol::DefaultLimiterKind::Balance
                    && rule.action == agent2api_provider_protocol::DefaultLimiterAction::Skip
            });
            return if balance_skip { "skip" } else { "off" };
        }
    }
    if provider == CLINE_FREE_PROVIDER {
        "off"
    } else {
        "skip"
    }
}

/// 缺省档的完整形状（mode + threshold）：公开形态（store_view）与写入侧
/// 归一化（store_crud）共用，保证三处「缺省」永远是同一个对象。
/// off 档阈值归零存放（与 `apply_patch` 的 off 形态一致）。
pub fn default_low_balance(provider: &str) -> Value {
    if default_low_balance_mode(provider) == "off" {
        serde_json::json!({ "mode": "off", "threshold": 0.0 })
    } else {
        serde_json::json!({ "mode": "skip", "threshold": DEFAULT_LOW_BALANCE_THRESHOLD })
    }
}

/// 账号配置的自动查询间隔（秒）。
///
/// 未配置 → 缺省开启（10 分钟）；显式 `{enabled:false}` → `None`（用户关的
/// 必须尊重）；开着但间隔缺失 / 越界（DB 里的手工脏值）→ 按缺省间隔跑，
/// 不因为一个坏数字把整个账号的自动查询停掉。
pub fn query_interval_of(account: &Value) -> Option<i64> {
    let Some(config) = account.get("usageQuery") else {
        return Some(DEFAULT_QUERY_INTERVAL_SECONDS);
    };
    if config.get("enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    match config.get("interval").and_then(Value::as_i64) {
        Some(interval)
            if (MIN_QUERY_INTERVAL_SECONDS..=MAX_QUERY_INTERVAL_SECONDS).contains(&interval) =>
        {
            Some(interval)
        }
        _ => Some(DEFAULT_QUERY_INTERVAL_SECONDS),
    }
}

pub fn query_retries_of(config: Option<&Value>) -> u64 {
    config.and_then(|value| value.get("retries"))
        .and_then(Value::as_u64)
        .filter(|value| *value <= MAX_QUERY_RETRIES)
        .unwrap_or(DEFAULT_QUERY_RETRIES)
}

/// 「余额不足自动禁用」档的阈值。判定读**限制器的有效规则**（`core::limiter`）：
/// 记录上有显式 `limiters` 时按其中的余额 disable 规则取最大阈值；没有时按旧
/// `lowBalance` / provider 缺省推导 —— 与升级前逐字一致。**缺省（推导结果为空）
/// 不启用禁用**：自动禁用是不自动恢复的硬动作，缺省必须是用户显式选过才会发生。
/// 阈值非法（非正 / 非有限数）在规则解析层已拦，这里不再重复判。
pub fn low_balance_disable_threshold(account: &Value) -> Option<f64> {
    crate::server::core::limiter::balance_disable_threshold(account)
}

/// 账号是否应因「余额不足」在选路时被跳过（软跳过档）。
///
/// 判定读**限制器的有效规则**（`core::limiter::balance_skip_blocked`）：任一
/// 启用的余额 skip 规则满足「最近读数**严格小于**阈值（等于阈值仍可用，与
/// OmniProxy 同口径）」即拦。缺省（无 `limiters` 键）按旧配置推导：Cline 免费池
/// 不处理（free 池余额贴 0 是常态，跳过会把整个池剔掉），其余 skip、阈值 1。
/// 判不出的情况 —— 无读数、unlimited、账号已删 —— 一律放行：
/// 跳过是对「这个账号此刻没钱」的断言，断言拿不出证据就不能拦请求。
pub fn balance_blocked(account: &Value, facts: &HashMap<String, BalanceFact>) -> bool {
    crate::server::core::limiter::balance_skip_blocked(account, facts)
}

// ─── 旧 kv 快照的一次性迁移 ─────────────────────────────────

/// 全局任务时代的快照（kv `usageQuerySnapshot`）导入本表后删除该键。
///
/// 为什么在启动时做：升级后余额列不能变空白 —— 旧快照里的每行结论（含失败行）
/// 仍是「那次查询的事实」，导入后界面照常按「上次读数」展示，直到各自的
/// 下一次到期查询把它们逐个刷新。
///
/// 原子性：读键、逐行导入、删键在一个事务里完成，中断则整体回滚、下次启动
/// 重试。失败只记 verbose（旧键还在，数据没丢），不阻断启动。
fn migrate_legacy_snapshot() {
    let Some(db) = database() else { return };
    let imported = db.with_mut(|conn| -> Result<usize, String> {
        let text: Option<String> = conn
            .query_row(
                "SELECT value FROM kv WHERE key = ?1",
                [LEGACY_SNAPSHOT_KEY],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let Some(text) = text else { return Ok(0) };
        let snapshot: Value = serde_json::from_str(&text)
            .map_err(|error| format!("旧余额快照格式错误: {error}"))?;
        let at = snapshot.get("at").and_then(Value::as_i64).unwrap_or(0);
        let rows = snapshot
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut imported = 0usize;
        for row in &rows {
            let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
            if id.is_empty() {
                continue;
            }
            let usage = row.get("usage").filter(|value| !value.is_null()).cloned();
            match usage {
                Some(usage) => {
                    let (remaining, unlimited) = extract_remaining(&usage);
                    let usage_text = match serde_json::to_string(&usage) {
                        Ok(text) => text,
                        Err(_) => continue,
                    };
                    conn.execute(
                        "INSERT INTO account_usage_records
                           (account_id, usage, error, code, remaining, unlimited,
                            last_success_at, last_attempt_at, updated_at)
                         VALUES (?1, ?2, NULL, NULL, ?3, ?4, ?5, ?5, ?5)
                         ON CONFLICT(account_id) DO UPDATE SET
                           usage = excluded.usage,
                           error = NULL,
                           code = NULL,
                           remaining = excluded.remaining,
                           unlimited = excluded.unlimited,
                           last_success_at = excluded.last_success_at,
                           last_attempt_at = excluded.last_attempt_at,
                           updated_at = excluded.updated_at",
                        params![id, usage_text, remaining, unlimited as i64, at],
                    )
                    .map_err(|error| error.to_string())?;
                }
                None => {
                    let error = row
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("查询失败")
                        .to_string();
                    let code = row.get("code").and_then(Value::as_str);
                    conn.execute(
                        "INSERT INTO account_usage_records
                           (account_id, error, code, last_attempt_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)
                         ON CONFLICT(account_id) DO UPDATE SET
                           error = excluded.error,
                           code = excluded.code,
                           last_attempt_at = excluded.last_attempt_at,
                           updated_at = excluded.updated_at",
                        params![id, error, code, at],
                    )
                    .map_err(|error| error.to_string())?;
                }
            }
            imported += 1;
        }
        conn.execute("DELETE FROM kv WHERE key = ?1", [LEGACY_SNAPSHOT_KEY])
            .map_err(|error| error.to_string())?;
        Ok(imported)
    });
    match imported {
        Some(Ok(0)) => { /* 没有旧快照（全新安装或已迁移）：无事可做 */ }
        Some(Ok(count)) => {
            logging::log("[Usage]", &format!("已把旧版余额快照的 {count} 条结果迁入新记录表"));
        }
        other => {
            logging::verbose(
                "[Usage]",
                &format!("旧余额快照迁移未完成（下次启动重试）：{other:?}"),
            );
        }
    }
}

/// 启动时把表里的成功读数装进内存事实表（选路的初始视野）。
///
/// 云同步下载后会重装一次（表被整体替换，事实表必须跟着换）—— 因此本函数
/// 是 `pub(crate)` 而不是私有：`cloud_sync::download_locked` 是唯一的外部调用点。
pub(crate) fn reload_facts() {
    let records = load_all();
    crate::server::core::account_order::reload_usage(&records);
    let facts: HashMap<String, BalanceFact> = records
        .into_iter()
        .filter(|(_, record)| record.usage.is_some())
        .filter_map(|(id, record)| {
            record
                .remaining
                .map(|remaining| (id, BalanceFact { remaining: Some(remaining) }))
        })
        .collect();
    if let Ok(mut slot) = facts_slot().lock() {
        *slot = facts;
    }
    crate::server::core::daily_credit_burn::reload();
}

