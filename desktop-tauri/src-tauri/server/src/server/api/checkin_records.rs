//! 签到记录明细台账的路由（签到中心「签到记录」页的数据源）。
//!
//! ```text
//!   GET    /api/checkin-records   查询（?limit=&offset=&outcome=&kind=&provider=&keyword=&start=&end=）
//!   DELETE /api/checkin-records   删除（带筛选 = 只删命中的；全清必须显式 all=1）
//! ```
//!
//! ── 响应形状 ────────────────────────────────────────────────
//! GET → `{records: [...], total}`：total 是**同条件**的总数（分页器用它算页数），
//! records 按时间倒序。DELETE → `{success:true, removed}`（removed = 删除条数）。
//!
//! ── DELETE 的护栏（照抄 logs 的规则）────────────────────────
//! 带生效的筛选参数时只删命中的条目（与 GET 同一份过滤链 —— 界面上筛出什么
//! 就删什么）；清空全部必须**显式**带 `all=1`，不带的空请求给 400。护栏的
//! 完整理由见 `api::logs_api::clear_logs`：筛选清空漏传参数曾经把全部日志
//! 删掉，用多一个参数把这类事故变成一条 400。
//!
//! ── 参数解析 ────────────────────────────────────────────────
//! 与日志/报表同一套口径（`api::logs_api` 的解析函数语义）：查询串里的值都是
//! 字符串，数字项非法（空串 / 非数字）**忽略而不是报错**；limit 夹在
//! 1..1000、缺省 200。start / end 是毫秒时间戳（`http::parse_query_ms`）。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::response::Response;
use serde_json::json;

use crate::server::core::checkin_records;
use crate::server::http::{ok_json, parse_query_ms};
use crate::server::ServerState;

type Params = HashMap<String, String>;

/// 查询串里的字符串转 usize（空串 / 非数字 → None）
fn parse_usize(value: Option<&String>) -> Option<usize> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<usize>().ok()
}

/// 查询串 → 筛选条件（ outcome / kind / provider / keyword / start / end ）
fn query_of(params: &Params) -> checkin_records::Query {
    checkin_records::Query {
        outcome: params.get("outcome").cloned(),
        kind: params.get("kind").cloned(),
        provider: params.get("provider").cloned(),
        keyword: params.get("keyword").cloned(),
        start: parse_query_ms(params.get("start")),
        end: parse_query_ms(params.get("end")),
    }
}

/// GET /api/checkin-records —— 一页明细 + 同条件总数
pub async fn query_records(
    State(_state): State<ServerState>,
    Query(params): Query<Params>,
) -> Response {
    let limit = parse_usize(params.get("limit")).unwrap_or(200);
    let offset = parse_usize(params.get("offset")).unwrap_or(0);
    let query = query_of(&params);
    match crate::server::core::blocking::run(move || checkin_records::query(&query, limit, offset)).await {
        Ok(data) => ok_json(data),
        Err(error) => crate::server::errors::management_error(error.status_code, error.message),
    }
}

/// DELETE /api/checkin-records —— 按筛选删除 / 显式全清（护栏见模块头）
pub async fn clear_records(
    State(_state): State<ServerState>,
    Query(params): Query<Params>,
) -> Response {
    let query = query_of(&params);
    if !query.has_filters() {
        let explicit = params
            .get("all")
            .map(|value| value.trim() == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !explicit {
            return crate::server::errors::management_error(
                400,
                "未指定筛选条件：要清空全部签到记录请显式带 all=1",
            );
        }
        return all_cleared_response(checkin_records::clear_all());
    }
    match checkin_records::clear_where(&query) {
        Some(removed) => ok_json(json!({ "success": true, "removed": removed })),
        // 库不可用：删没删得掉说不清，如实报错（查询侧降级为空表是安全的，
        // 删除侧降级会谎报成功）
        None => crate::server::errors::management_error(500, "签到记录删除失败（库不可用）"),
    }
}

/// `all=1` 全清的响应。`clear_all` 给 `None` 表示库不可用：一条都没删，
/// 如实回 500（与筛选删除分支同一口径）—— 回 200 会让调用方以为历史已清空。
fn all_cleared_response(removed: Option<usize>) -> Response {
    match removed {
        Some(removed) => {
            crate::server::logging::log("[Checkin]", &format!("签到记录已全部清空（{removed} 条）"));
            ok_json(json!({ "success": true, "removed": removed }))
        }
        None => crate::server::errors::management_error(500, "签到记录清空失败（库不可用）"),
    }
}

#[cfg(test)]
mod tests {
    //! `DELETE /api/checkin-records?all=1` 的响应映射（[`all_cleared_response`]）。
    //!
    //! 台账句柄是进程级单例，用例驱动不了 handler（也没法稳定造出「库不可用」），
    //! 所以钉在「`clear_all` 的结果 → 响应」这一步上。

    use axum::http::StatusCode;
    use serde_json::{json, Value};

    use super::*;

    async fn body_of(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// 库不可用时一条都没删：必须如实报错，不能回「已全部清空」。
    #[tokio::test]
    async fn clear_guard_unavailable_db_is_an_error() {
        let response = all_cleared_response(None);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body_of(response).await["success"], json!(false));
    }

    /// 库可用时照常回报删除条数。
    #[tokio::test]
    async fn clear_guard_reports_removed_count() {
        let response = all_cleared_response(Some(3));
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_of(response).await["data"]["removed"], json!(3));
    }
}
