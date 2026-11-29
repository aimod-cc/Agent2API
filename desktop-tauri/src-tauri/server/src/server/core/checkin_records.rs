//! 签到记录的**每账号明细台账**（`checkin_records` 表，schema v11）。
//!
//! ── 解决什么问题 ────────────────────────────────────────────
//! 改造前「签到到底领到了什么」只有两个落点：config.json 的 `lastResult`
//! （一条聚合快照，下一轮就覆盖）与运行日志（文本、翻页即逝）。签到中心的
//! 「签到记录」页要的是**可翻阅的明细**：哪个账号、哪天、什么来源触发、
//! 领成功还是没领、失败错误是什么、领了多少（收益文案）—— 这张表就是那个落点。
//!
//! ── 来源（source）的字面集合 ─────────────────────────────────
//! `schedule` 定时条目轮次 / `makeup` 定时补签轮 / `startup` 启动补签 /
//! `manual` 手动批量与条目立即执行 / `single` 单账号签到 / `activity`
//! 国际版活动的手动领取与保活。前五种都从 `run_checkin` 的唯一记账点进来
//! （`source` 参数原样透传），`activity` 从 `api::billing::run_activity`
//! 进来（那条路径不走 run_checkin，但行的形状同构，见 `record_activity`）。
//!
//! 记录页的「签到类型」筛选把来源归成三档（见 [`Query::clause`]）：手动 =
//! `manual` / `single` / `activity`，定时 = `schedule`，定时补签 = `makeup` /
//! `startup`；`makeup` 这一档上线前的历史补签行没有独立来源，按 reason 的
//! 「补签」前缀归入同一档（见那里的说明）。
//!
//! ── 结果判据只此一份 ────────────────────────────────────────
//! outcome 的判定复用签到执行体的同一对函数
//! （`billing::checkin::{checkin_completed_today, claim_pending}`）——
//! 「今天已完成」「等窗口重试」的口径在台账与调度（`auto_checkin::tick`）
//! 之间必须一致，各写一份迟早分叉。
//!
//! ── 写失败不报错 ────────────────────────────────────────────
//! 记账点在签到响应路径上，上游积分已经领到 —— 台账缺一条不该让那次签到
//! 报错（与 `run_checkin` 里 `mark_checkin` 的取舍同构）。失败打一行
//! **verbose** 日志就完。
//!
//! ── 硬约束：持锁（连接锁）期间不打日志 ──────────────────────
//! 与 `core::usage_records` 同一条：`Db::with*` 拿的是全局唯一的连接锁，
//! `logging::log` 要往同一个库写 `logs` 表 —— 闭包里打日志会当场死锁。

use std::sync::OnceLock;

use rusqlite::params;
use serde_json::{json, Value};

use crate::server::core::beijing;
use crate::server::core::billing::checkin::{
    activity_report_ok, checkin_completed_today, claim_pending, web_conversation_ok,
};
use crate::server::db::Db;
use crate::server::logging;

static DB: OnceLock<Option<Db>> = OnceLock::new();

/// 结果档位（`outcome` 列的字面集合）
pub const OUTCOME_SUCCESS: &str = "success";
pub const OUTCOME_ALREADY: &str = "already";
pub const OUTCOME_PENDING: &str = "pending";
pub const OUTCOME_CAPTCHA: &str = "captcha";
pub const OUTCOME_FAILED: &str = "failed";

pub fn install(db: Option<Db>) {
    let _ = DB.set(db);
}

fn database() -> Option<&'static Db> {
    DB.get().and_then(Option::as_ref)
}

// ─── 记账 ────────────────────────────────────────────────────

/// 台账的「保活」标记：桌面端保活对话（`pokeSucceeded`）或网页会话任一建成
/// 即算 —— 两者互补（网页会话点亮「当日活跃」计数，桌面端对话维持「账号有
/// 调用」），落同一格 `kept_active`，不另开列。
///
/// `activity_report_ok` / `web_conversation_ok` 的实现在 `billing::checkin`
/// （与落账判据 `day_completed` 同源，见那里的说明），本模块只消费。
fn kept_active_of(row: &Value) -> bool {
    row.get("activity")
        .and_then(|activity| activity.get("pokeSucceeded"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || web_conversation_ok(row)
}

/// 签到结果行的记账（`run_checkin` 的每账号行，`{id, name, claim, activity?,
/// error}` 形状）。`provider` 由调用方从账号记录带上（结果行里没有这个字段，
/// 账号页的过滤列要用它）。
///
/// outcome 判定（只此一份，见模块头）：
///   - 行的 `error` 非空 → **failed**（执行出错：网络 / 凭证 / 未接入）；
///   - claim 判「今日已完成」→ success（真领到）或 already（上游说已领过）；
///   - 领取需要人机验证 → **captcha**（不是暂无活动，也不表示已完成）；
///   - claim 判「中性未领取」→ **pending**（此刻没有可领的活动，等窗口）；
///   - 国际版每日活跃「活动未开启但活跃上报成功（或网页会话建成）」→
///     **already** —— 活动没开是上游运营态（谁也领不到），而活跃链路已把
///     这一天记成活跃（连登点亮 / 网页会话计活跃），积分由上游异步发放；
///     记 failed 会把每天的正常轮次刷成一片红（改造前的实况）。判据与落账
///     的 `billing::checkin::day_completed` 同源。
///   - 其余 → **failed**，错误原文取行的 `error`，缺了取 claim 的 `msg`
///     （claim.success=false 且带文案的失败，如「登录态已过期」）。
pub fn record_row(row: &Value, provider: &str, source: &str, reason: &str) {
    let claim = row.get("claim").cloned().unwrap_or(Value::Null);
    let row_error = row
        .get("error")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string);
    let (outcome, error) = if let Some(text) = row_error {
        (OUTCOME_FAILED, Some(text))
    } else if checkin_completed_today(&claim) {
        let outcome = if claim.get("success").and_then(Value::as_bool) == Some(true) {
            OUTCOME_SUCCESS
        } else {
            OUTCOME_ALREADY
        };
        (outcome, None)
    } else if activity_report_ok(row) || web_conversation_ok(row) {
        (OUTCOME_ALREADY, None)
    } else if claim.get("outcome").and_then(Value::as_str) == Some("captcha") {
        (OUTCOME_CAPTCHA, None)
    } else if claim_pending(&claim) {
        (OUTCOME_PENDING, None)
    } else {
        // 失败且行上没有 error：失败文案在 claim.msg 里（claim_result 的
        // Err 分支已经把 message 放进行 error，这里兜的是直接给出
        // success=false claim 的实现，如 workbuddy-intl）
        let message = claim
            .get("msg")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string);
        (OUTCOME_FAILED, message)
    };
    let kept_active = kept_active_of(row);
    let activity_detail = row.get("activity").and_then(crate::server::core::billing::keepalive::activity_failure_detail);
    let mut message = claim
        .get("msg")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    if !kept_active {
        if let Some(detail) = activity_detail.as_deref() {
            message = Some(match message {
                Some(base) if !base.contains(detail) => format!("{base}（{detail}）"),
                Some(base) => base,
                None => detail.to_string(),
            });
        }
    }
    let error = match outcome {
        OUTCOME_FAILED => match (error, activity_detail) {
            (Some(err), Some(detail)) if !err.contains(&detail) => Some(format!("{err}（{detail}）")),
            (Some(err), _) => Some(err),
            (None, detail) => detail,
        },
        _ => error,
    };
    insert(Entry {
        account_id: text_or(row.get("id"), ""),
        account_name: text_or(row.get("name"), &text_or(row.get("id"), "")),
        provider: provider.to_string(),
        source,
        reason,
        outcome,
        ok: outcome == OUTCOME_SUCCESS || outcome == OUTCOME_ALREADY,
        message,
        error,
        kept_active,
    });
}

/// 国际版活动的手动领取 / 保活（`api::billing::run_activity` 的返回行，
/// `{id, name, mode, claim, activity}`）。
///
/// 判定按 mode 分两条：`keepalive` 看实际保活（桌面模型探测或网页会话）是否
/// 至少做成一项（`kept_active`），均失败时即使活跃上报通过也记为 `failed` 并带上
/// 逐模型失败明细；`full` / `claim` 与签到同判据（claim），
/// 「活动未开启但活跃上报成功（或网页会话建成）」按 `record_row` 同款落到 already，
/// 若保活未达成则附带具体失败原因。reason 用人话（界面的「来源/说明」列直接展示）。
pub fn record_activity(row: &Value, provider: &str, mode: &str) {
    let reason = match mode {
        "keepalive" => "手动保活",
        "claim" => "手动领取活动",
        _ => "手动活动",
    };
    let claim = row.get("claim").cloned().unwrap_or(Value::Null);
    let kept_active = kept_active_of(row);
    let report_ok = activity_report_ok(row) || web_conversation_ok(row);
    let activity_detail = row.get("activity").and_then(crate::server::core::billing::keepalive::activity_failure_detail);
    let claim_msg = claim
        .get("msg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let (outcome, error, ok) = if mode == "keepalive" {
        if kept_active {
            (OUTCOME_SUCCESS, None, true)
        } else {
            let err = activity_detail
                .clone()
                .or_else(|| claim_msg.clone())
                .unwrap_or_else(|| "活跃保活失败".to_string());
            (OUTCOME_FAILED, Some(err), false)
        }
    } else if checkin_completed_today(&claim) {
        let outcome = if claim.get("success").and_then(Value::as_bool) == Some(true) {
            OUTCOME_SUCCESS
        } else {
            OUTCOME_ALREADY
        };
        (outcome, None, true)
    } else if report_ok {
        (OUTCOME_ALREADY, None, true)
    } else if claim.get("outcome").and_then(Value::as_str) == Some("captcha") {
        (OUTCOME_CAPTCHA, None, false)
    } else if claim_pending(&claim) {
        (OUTCOME_PENDING, None, false)
    } else {
        let err = match (claim_msg.clone(), activity_detail.as_deref()) {
            (Some(msg), Some(detail)) if !msg.contains(detail) => Some(format!("{msg}（{detail}）")),
            (Some(msg), _) => Some(msg),
            (None, Some(detail)) => Some(detail.to_string()),
            (None, None) => None,
        };
        (OUTCOME_FAILED, err, false)
    };
    let message = if outcome != OUTCOME_FAILED && !kept_active {
        match (claim_msg, activity_detail) {
            (Some(msg), Some(detail)) if !msg.contains(&detail) => Some(format!("{msg}（{detail}）")),
            (Some(msg), _) => Some(msg),
            (None, Some(detail)) => Some(detail),
            (None, None) => None,
        }
    } else {
        claim_msg
    };
    insert(Entry {
        account_id: text_or(row.get("id"), ""),
        account_name: text_or(row.get("name"), &text_or(row.get("id"), "")),
        provider: provider.to_string(),
        source: "activity",
        reason,
        outcome,
        ok,
        message,
        error,
        kept_active,
    });
}

/// 一行明细的落库形态（`insert` 的入参；字段与表列一一对应）
struct Entry<'a> {
    account_id: String,
    account_name: String,
    provider: String,
    source: &'a str,
    reason: &'a str,
    outcome: &'a str,
    ok: bool,
    message: Option<String>,
    error: Option<String>,
    kept_active: bool,
}

/// 落一行台账（一次事务）。失败打 verbose，不向上报
/// （见模块头「写失败不报错」）。
///
/// 台账**全量保留**：不按天数裁、也没有条数上限（与请求日志同一取向）——
/// 要清历史用签到记录页自己的「清空 / 按筛选删除」（`clear_all` /
/// `clear_where`）。这里原本会顺带按「请求日志保留天数」裁超期行，
/// 那套保留期已随请求日志一起移除。
fn insert(entry: Entry<'_>) {
    let Some(db) = database() else { return };
    let ts = logging::now_ms();
    let date = beijing::today_key();
    let failed = db
        .with_mut(|conn| -> Result<(), rusqlite::Error> {
            conn.execute(
                "INSERT INTO checkin_records
                   (ts, date, source, reason, account_id, account_name, provider,
                    outcome, ok, message, error, kept_active)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    ts,
                    date,
                    entry.source,
                    entry.reason,
                    entry.account_id,
                    entry.account_name,
                    entry.provider,
                    entry.outcome,
                    entry.ok as i64,
                    entry.message,
                    entry.error,
                    entry.kept_active as i64,
                ],
            )?;
            Ok(())
        })
        .map(|result| result.is_err())
        .unwrap_or(true);
    if failed {
        logging::verbose("[Checkin]", "签到记录未能落库（库不可用或写入失败）");
    }
}

/// 结果行的字符串字段读取（非字符串给缺省）
fn text_or(value: Option<&Value>, fallback: &str) -> String {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

// ─── 查询与删除 ──────────────────────────────────────────────

/// 查询条件（GET 的查询串与 DELETE 的护栏共用一套字段）
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub outcome: Option<String>,
    /// 签到类型三档：`manual` / `schedule` / `makeup`（空 = 全部）
    pub kind: Option<String>,
    pub provider: Option<String>,
    pub keyword: Option<String>,
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl Query {
    /// 是否带了**进得了 WHERE** 的筛选条件（DELETE 的护栏判据：一个都没带 = 全清）。
    ///
    /// 直接拿 `clause` 的结果来判断，护栏与实际生效的条件不可能漂移：`kind`
    /// 传三档之外的值（移动端下拉里就有 keepalive / travel / plugin）时 `clause`
    /// 不认、不进 WHERE，这样的请求走 `clear_where` 就是整表删除。
    pub fn has_filters(&self) -> bool {
        !self.clause().0.is_empty()
    }

    /// 拼 WHERE 子句与参数（查询与删除共用同一份过滤链 —— 「筛出什么就删什么」）
    fn clause(&self) -> (String, Vec<Value>) {
        let mut conditions: Vec<String> = Vec::new();
        let mut params_json: Vec<Value> = Vec::new();
        if let Some(outcome) = self.outcome.as_deref().filter(|text| !text.is_empty()) {
            conditions.push("outcome = ?".to_string());
            params_json.push(json!(outcome));
        }
        match self.kind.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
            // 手动签到：手动批量 / 条目立即执行、单账号签到、国际版活动的手动
            // 领取与保活 —— 三者都是人在面板上点的
            Some("manual") => conditions.push("source IN ('manual', 'single', 'activity')".to_string()),
            // 定时签到：定时条目主轮与窗口重试。补签行在 `makeup` 来源上线
            // 之前也记成 schedule，按 reason 的「补签」前缀排除掉（那条轮次
            // 的 reason 固定是「补签（条目名）」）；上线之后的新行不会命中
            // 这条兜底
            Some("schedule") => conditions.push(
                "source = 'schedule' AND reason NOT LIKE '补签%'".to_string(),
            ),
            // 定时补签：补签轮（`makeup`）与旧的启动补签（`startup`），外加
            // 按旧口径记成 schedule 的历史补签行
            Some("makeup") => conditions.push(
                "(source IN ('makeup', 'startup')
                  OR (source = 'schedule' AND reason LIKE '补签%'))"
                    .to_string(),
            ),
            _ => {}
        }
        if let Some(provider) = self.provider.as_deref().filter(|text| !text.is_empty()) {
            conditions.push("provider = ?".to_string());
            params_json.push(json!(provider));
        }
        if let Some(keyword) = self.keyword.as_deref().filter(|text| !text.is_empty()) {
            // 关键词扫账号名 / 收益文案 / 错误原文 / 触发原因四个可读字段
            let pattern = format!("%{}%", keyword.replace('%', "\\%").replace('_', "\\_"));
            conditions.push(
                "(account_name LIKE ? ESCAPE '\\'
                  OR message LIKE ? ESCAPE '\\'
                  OR error LIKE ? ESCAPE '\\'
                  OR reason LIKE ? ESCAPE '\\')"
                    .to_string(),
            );
            for _ in 0..4 {
                params_json.push(json!(pattern));
            }
        }
        if let Some(start) = self.start {
            conditions.push("ts >= ?".to_string());
            params_json.push(json!(start));
        }
        if let Some(end) = self.end {
            conditions.push("ts <= ?".to_string());
            params_json.push(json!(end));
        }
        if conditions.is_empty() {
            (String::new(), params_json)
        } else {
            (format!(" WHERE {}", conditions.join(" AND ")), params_json)
        }
    }
}

/// 签到记录总条数（供签到中心统计卡直接展示总数，避免进入页面时整页查询）。
pub fn count_all() -> i64 {
    let Some(db) = database() else {
        return 0;
    };
    db.with(|conn| conn.query_row("SELECT COUNT(*) FROM checkin_records", [], |row| row.get::<_, i64>(0)))
        .and_then(Result::ok)
        .unwrap_or(0)
}

/// 查询一页明细（`offset` 真分页，`limit` 缺省 200、上限 1000）。
/// 响应形状 `{records: [...], total}`：total 是**同条件**的总数（分页器用），
/// records 按时间倒序（新的在前）。库不可用给空表（界面显示空态，不报错）。
pub fn query(query: &Query, limit: usize, offset: usize) -> Value {
    struct RawRecord {
        row_id: i64,
        ts: i64,
        date: String,
        source: String,
        reason: String,
        account_id: String,
        account_name: String,
        provider_id: String,
        outcome: String,
        ok: bool,
        message: Option<String>,
        error: Option<String>,
        kept_active: bool,
    }

    let limit = limit.clamp(1, 1000);
    let Some(db) = database() else {
        return json!({ "records": [], "total": 0 });
    };
    let (where_clause, filter_params) = query.clause();
    let sql_rows = format!(
        "SELECT row_id, ts, date, source, reason, account_id, account_name,
                provider, outcome, ok, message, error, kept_active
         FROM checkin_records{where_clause}
         ORDER BY ts DESC, row_id DESC
         LIMIT {limit} OFFSET {offset}"
    );
    let sql_count = format!("SELECT COUNT(*) FROM checkin_records{where_clause}");
    let loaded = db
        .with(|conn| -> Result<(Vec<RawRecord>, i64), rusqlite::Error> {
            let params_from_json = |values: &[Value]| -> Vec<String> {
                values.iter().map(value_to_text).collect()
            };
            let total: i64 = conn.query_row(
                &sql_count,
                rusqlite::params_from_iter(params_from_json(&filter_params)),
                |row| row.get(0),
            )?;
            let mut statement = conn.prepare(&sql_rows)?;
            let rows = statement.query_map(
                rusqlite::params_from_iter(params_from_json(&filter_params)),
                |row| {
                    Ok(RawRecord {
                        row_id: row.get("row_id")?,
                        ts: row.get("ts")?,
                        date: row.get("date")?,
                        source: row.get("source")?,
                        reason: row.get("reason")?,
                        account_id: row.get("account_id")?,
                        account_name: row.get("account_name")?,
                        provider_id: row.get("provider")?,
                        outcome: row.get("outcome")?,
                        ok: row.get::<_, i64>("ok").unwrap_or(0) != 0,
                        message: row.get("message")?,
                        error: row.get("error")?,
                        kept_active: row.get::<_, i64>("kept_active").unwrap_or(0) != 0,
                    })
                },
            )?;
            let records: Vec<RawRecord> = rows.filter_map(|item| item.ok()).collect();
            Ok((records, total))
        })
        .and_then(|result| result.ok());
    let Some((raw_rows, total)) = loaded else {
        return json!({ "records": [], "total": 0 });
    };
    let mut label_cache: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let records: Vec<Value> = raw_rows
        .into_iter()
        .map(|row| {
            let label = label_cache
                .entry(row.provider_id.clone())
                .or_insert_with(|| crate::server::core::providers::label_of(&row.provider_id))
                .clone();
            json!({
                "rowId": row.row_id,
                "ts": row.ts,
                "date": row.date,
                "source": row.source,
                "reason": row.reason,
                "accountId": row.account_id,
                "accountName": row.account_name,
                // 存的是 provider id，读出来换成展示名（`qoder-intl`
                // → 「Qoder 国际版」）：界面上直接展示这一列，而 id
                // 只有开发者认得出。历史记录同样受益 —— 转换在读侧做，
                // 不改库（改库要迁移，且旧行本来也只需换名字）。
                "provider": label,
                "providerId": row.provider_id,
                "outcome": row.outcome,
                "ok": row.ok,
                "message": row.message,
                "error": row.error,
                "keptActive": row.kept_active,
            })
        })
        .collect();
    json!({ "records": records, "total": total })
}

/// 按筛选条件删除（「清空筛选结果」）；无筛选条件的调用**必须**由 API 层
/// 先过显式 `all=1` 护栏（照抄 logs 的规则，理由见 api::checkin_records）。
/// 返回删除条数；库不可用给 None（API 层给 500 信封）。
pub fn clear_where(query: &Query) -> Option<usize> {
    let db = database()?;
    let (where_clause, filter_params) = query.clause();
    let sql = format!("DELETE FROM checkin_records{where_clause}");
    let params_from_json = |values: &[Value]| -> Vec<String> {
        values.iter().map(value_to_text).collect()
    };
    db.with_mut(|conn| {
        conn.execute(&sql, rusqlite::params_from_iter(params_from_json(&filter_params)))
            .ok()
    })
    .flatten()
}

/// 清空全部（API 层护栏已过）。返回删除条数。
pub fn clear_all() -> Option<usize> {
    let db = database()?;
    db.with_mut(|conn| conn.execute("DELETE FROM checkin_records", []).ok()).flatten()
}

/// rusqlite 的参数都是 ToSql：这里统一转文本（数字 / 字符串都安全）
fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    //! `DELETE /api/checkin-records` 的护栏判据（[`Query::has_filters`]）。
    //!
    //! 台账句柄是进程级单例（模块顶上的 `DB`），用例驱动不了 handler，所以钉在
    //! 判据本身上。护栏与真正进 WHERE 的条件必须是同一份：凡是「带着参数却一条
    //! 都筛不掉」的请求，走 `clear_where` 就是整表删除。

    use super::*;

    fn query_with_kind(kind: &str) -> Query {
        Query {
            kind: Some(kind.to_string()),
            ..Default::default()
        }
    }

    /// `kind` 不在三档之内（移动端的下拉里就有 keepalive / travel / plugin）：
    /// `clause` 不认这个值、不进 WHERE，删除就是整表 —— 必须回到 `all=1` 那道门。
    #[test]
    fn clear_guard_unknown_kind_is_not_a_filter() {
        assert!(
            !query_with_kind("keepalive").has_filters(),
            "kind=keepalive 进不了 WHERE，不带 all=1 时必须被护栏拦下"
        );
    }

    /// 只剩空白的 `kind`：`clause` trim 之后当没筛，护栏不能因为原串非空就放行。
    #[test]
    fn clear_guard_blank_kind_is_not_a_filter() {
        assert!(
            !query_with_kind("   ").has_filters(),
            "纯空白的 kind 进不了 WHERE，不带 all=1 时必须被护栏拦下"
        );
    }

    /// 三档已知的 `kind` 照常算筛选（「筛出什么删什么」不受影响）。
    #[test]
    fn clear_guard_known_kinds_are_filters() {
        for kind in ["manual", "schedule", "makeup"] {
            assert!(query_with_kind(kind).has_filters(), "kind={kind} 应算筛选");
        }
    }

    /// 不带任何筛选 = 全清，必须显式 `all=1`。
    #[test]
    fn clear_guard_empty_query_is_not_filtered() {
        assert!(!Query::default().has_filters());
    }
}
