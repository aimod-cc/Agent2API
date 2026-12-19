//! 积分 / 签到 / 运营活动路由（对照 server.mjs 871-911 行逐条实现）。
//!
//!   GET  /api/usage                     积分简报（queryCreditsSummary）
//!   GET  /api/checkin/status            签到活动状态
//!   POST /api/checkin                   领取每日签到（result.success ? 200 : 409）
//!   POST /api/checkin/claim-and-report  签到 + 回报最新积分
//!   GET  /api/activity/banner           运营 banner
//!   GET  /api/activity/ambassador       大使状态
//!   GET  /api/checkin-keepalive         国际版日活保活的模型链（读）
//!   POST /api/checkin-keepalive         国际版日活保活的模型链（存）
//!
//! ── 响应形态的两个坑（务必别统一）──────────────────────────
//!   ① 成功响应都是管理 API 信封 `{success:true, data}`；
//!   ② `POST /api/checkin` 的**状态码随结果变**：领取成功 200、已领取 409，
//!      且 body 的 `success` 跟着结果走（不是恒 true）。前端账号页据此把
//!      「今天已签到」显示成一条 warn 而不是错误。
//!   ③ 未登录/上游失败时，Node 版这几条都在最外层大 try 里 → 走 errorPayload
//!      的 OpenAI 风格 body（`{error:{message,type,upstream_code?}}`），
//!      **不是**管理 API 的 `{success:false,error}` 信封。所以这里用
//!      `BillingError::to_gateway_error().into_response()`。

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::server::core::billing::{WorkbuddyActivity, BillingError};
use crate::server::core::account_store::AccountStore;
use crate::server::errors::GatewayError;
use crate::server::http::ok_json;
use crate::server::logging;
use crate::server::ServerState;

/// 计费错误 → 响应。
///
/// 走 OpenAI 风格 body（理由见模块头部第 ③ 条），状态码保留 BillingError 里的值
/// （504 超时 / 401 登录态过期 / 上游 HTTP 码 / 400 国际版无签到活动）。
fn billing_error(error: BillingError) -> Response {
    logging::log("[Billing]", &format!("❌ {}", error.message));
    error.to_gateway_error().into_response()
}

/// GET /api/usage —— 积分简报
///
/// Node 版是 `billing.queryCreditsSummary({ locale: opts.locale })`，
/// locale 来自 config.json 的 locale（默认 zh-CN）。
pub async fn get_usage(State(state): State<ServerState>) -> Response {
    match state.billing().query_credits_summary_default().await {
        Ok(data) => ok_json(data),
        Err(error) => billing_error(error),
    }
}

/// GET /api/checkin/status —— 签到活动状态（无活动/无数据时为 null）
pub async fn checkin_status(State(state): State<ServerState>) -> Response {
    match state.billing().get_checkin_status(None).await {
        Ok(data) => ok_json(data),
        Err(error) => billing_error(error),
    }
}

/// POST /api/checkin —— 领取每日签到积分
///
/// **状态码语义**（server.mjs 885-889 行）：
///   `sendJson(res, result.success ? 200 : 409, { success: result.success, data: result })`
/// 即「已领取」这次调用会返回 409 + `success:false`，body 里带着上游的
/// msg（如「今日已签到」）—— 前端按 warn 展示，不是错误。
pub async fn claim_checkin(State(state): State<ServerState>) -> Response {
    let result = match state.billing().claim_daily_checkin(None).await {
        Ok(result) => result,
        Err(error) => return billing_error(error),
    };
    let success = result
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !success {
        let detail = result.get("msg").and_then(serde_json::Value::as_str).unwrap_or("");
        logging::log("[Billing]", &format!("签到未领取（{detail}）"));
    }
    // 状态码与 body 的 success 都由结果决定，不能用 ok_json（它恒为 200/true）
    let status = if success {
        axum::http::StatusCode::OK
    } else {
        axum::http::StatusCode::CONFLICT
    };
    (status, axum::Json(json!({ "success": success, "data": result }))).into_response()
}

/// POST /api/checkin/claim-and-report —— 签到 + 查余额
pub async fn claim_and_report(State(state): State<ServerState>) -> Response {
    match state.billing().checkin_and_report_default().await {
        Ok(data) => ok_json(data),
        Err(error) => billing_error(error),
    }
}

/// GET /api/activity/banner —— 运营 banner（拉不到时为 null）
pub async fn activity_banner(State(state): State<ServerState>) -> Response {
    let data = state.billing().get_activity_banner(None).await;
    ok_json(data)
}

/// GET /api/activity/ambassador —— 大使状态（拉不到时为 null）
pub async fn activity_ambassador(State(state): State<ServerState>) -> Response {
    let data = state.billing().get_ambassador_status(None).await;
    ok_json(data)
}

/// GET /api/checkin-keepalive —— WorkBuddy 国际版日活保活的模型链（读）
pub async fn get_keepalive() -> Response {
    ok_json(crate::server::core::billing::keepalive::state())
}

fn resolve_daily_activity_account(
    store: &AccountStore,
    raw_id: &str,
) -> Result<(String, Value, String), Response> {
    let id = raw_id.trim().to_string();
    if id.is_empty() {
        return Err(GatewayError::with_status(400, "缺少账号 id").into_response());
    }
    // 按 id 从选路缓存里取，不整表读、不进账号库的锁（签到中心会同时发一批「按账号」的请求）。
    let Some(account) = store.cached_public_account(&id) else {
        return Err(GatewayError::with_status(404, "账号不存在").into_response());
    };
    let provider = account.get("provider").and_then(Value::as_str).unwrap_or("").to_string();
    if !crate::server::core::plugin_host::supports_daily_activity(&provider) {
        return Err(GatewayError::with_status(400, "该账号所属提供商不支持每日活跃任务").into_response());
    }
    if store.plugin_account(&id).is_none() && store.get_session_by_id(&id).is_none() {
        return Err(GatewayError::with_status(400, "没有可用凭证").into_response());
    }
    let name = account
        .get("displayName")
        .filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
        .cloned()
        .or_else(|| account.get("name").cloned())
        .unwrap_or(Value::Null);
    Ok((id, name, provider))
}

/// POST /api/checkin-activity —— 分档每日活跃任务的**手动粒度入口**。
///
/// body：`{id, mode}`，`mode ∈ full | claim | keepalive`（缺省 full）。
/// 与单账号签到（/api/accounts/checkin）分开端点的理由：那条入口对分档日活插件恒走
/// 完整组合（定时与批量也走它），粒度细分只属于手动按钮 —— 三颗按钮各打各的
/// 粒度，结果行与签到同形（`{id, name, claim, activity}`），前端 toast 分流共用。
pub async fn run_activity(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(error) => {
            return GatewayError::new(format!("请求体不是合法 JSON：{error}")).into_response()
        }
    };
    let raw_id = payload.get("id").and_then(Value::as_str).unwrap_or("");
    let (id, name, provider) = match resolve_daily_activity_account(state.store(), raw_id) {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    let mode = WorkbuddyActivity::parse(payload.get("mode").and_then(Value::as_str));
    let activity = state
        .billing()
        .daily_activity_for(&provider, &id, mode)
        .await;
    let row = json!({
        "id": id,
        "name": name,
        "mode": mode.as_str(),
        "claim": activity.get("claim").cloned().unwrap_or(Value::Null),
        "activity": activity.get("activity").cloned().unwrap_or(Value::Null),
    });
    // 签到记录台账：这条路径不走 run_checkin（没有唯一记账点可借），单独补
    // 一条（source=activity）—— 判定在 checkin_records::record_activity
    // （keepalive 只看保活读数，见那里的说明）。写失败在台账侧只打日志，
    // 不影响本响应。
    crate::server::core::checkin_records::record_activity(
        &row,
        &provider,
        mode.as_str(),
    );
    // 落 `checkinAt`：手动粒度入口与批量/定时（`run_checkin`）必须同口径 ——
    // 判据是 `day_completed`（领取成功 / 活跃上报 / 网页会话任一），否则
    // 手动跑完一轮后签到中心仍显示「待签」，与台账已记的 already/ok 矛盾。
    // 写盘失败只打日志，不影响本响应（与 run_checkin 的取舍同构）。
    if crate::server::core::billing::checkin::day_completed(&row)
        && !state
            .store()
            .mark_checkin(&id, crate::server::logging::now_ms())
    {
        crate::server::logging::verbose(
            "[Accounts]",
            &format!("账号 {id} 的签到时间未能落盘（账号可能已被删除）"),
        );
    }
    ok_json(row)
}

/// GET /api/checkin-activity/status?id= —— 读取最近一次保活执行详情与步骤锁定状态。
pub async fn activity_status(
    State(state): State<ServerState>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Response {
    let raw_id = params.get("id").map(String::as_str).unwrap_or("");
    let (id, _, provider) = match resolve_daily_activity_account(state.store(), raw_id) {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    match state.billing().activity_status_for(&provider, &id).await {
        Ok(data) => ok_json(data),
        Err(error) => billing_error(error),
    }
}

/// POST /api/checkin-activity/reset —— 解除保活待确认锁定，允许立即重试。
pub async fn reset_activity(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(error) => {
            return GatewayError::new(format!("请求体不是合法 JSON：{error}")).into_response()
        }
    };
    let raw_id = payload.get("id").and_then(Value::as_str).unwrap_or("");
    let (id, _, provider) = match resolve_daily_activity_account(state.store(), raw_id) {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    match state.billing().activity_reset_for(&provider, &id).await {
        Ok(data) => ok_json(data),
        Err(error) => billing_error(error),
    }
}

/// POST /api/checkin-keepalive —— 保存保活模型链。
///
/// body：`{ models: string[] }`（前端把输入框按分隔符拆好再传；也收逗号 /
/// 顿号 / 空白分隔的单个字符串，后端统一拆）。空清单 = 恢复缺省链
/// （语义见 `billing::keepalive::set_models`）。返回保存后的完整状态
/// （`{models, defaultModels}`），前端拿它直接覆盖快照里的 keepalive 段。
pub async fn save_keepalive(body: Bytes) -> Response {
    let payload = match serde_json::from_slice::<serde_json::Value>(&body) {
        Ok(value) => value,
        Err(error) => {
            return GatewayError::new(format!("请求体不是合法 JSON：{error}")).into_response()
        }
    };
    // 两种入参都收：数组（规范形态）与字符串（输入框原样）——
    // 字符串按逗号 / 顿号 / 空白拆，省得前端再写一遍分隔逻辑。
    let raw: Vec<String> = match payload.get("models") {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        Some(serde_json::Value::String(text)) => text
            .split([',', '，', '、', ' ', '\t'])
            .map(str::to_string)
            .collect(),
        _ => return GatewayError::new("models 必须是字符串数组或分隔符字符串").into_response(),
    };
    let api_key_id = match payload.get("apiKeyId") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(id)) if id.trim().len() <= 128 => {
            let id = id.trim();
            Some((!id.is_empty()).then(|| id.to_string()))
        }
        Some(_) => return GatewayError::bad_request("apiKeyId 必须是 Key ID 或 null").into_response(),
    };
    match crate::server::core::billing::keepalive::set_models(&raw, api_key_id) {
        Ok(_) => ok_json(crate::server::core::billing::keepalive::state()),
        Err(message) => GatewayError::new(message).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::resolve_daily_activity_account;
    use crate::server::db::test_temp;

    #[test]
    fn daily_activity_refuses_an_empty_id_and_an_unknown_account() {
        let (_db, store, _id) = test_temp::store_with_account("daily-activity-account");
        assert_eq!(resolve_daily_activity_account(&store, "  ").err().map(|response| response.status().as_u16()), Some(400));
        assert_eq!(resolve_daily_activity_account(&store, "no-such-account").err().map(|response| response.status().as_u16()), Some(404));
    }

    /// 「账号不存在」这一步不该等账号库的锁，也不该把整张账号表读出来。
    ///
    /// 以前这里在 `list_accounts()` 里逐条找：每来一条请求就把全部账号读出来解码一遍，
    /// 而且要抢账号库的锁。签到中心一页会同时发一批，账号多的部署上内存被顶穿。
    #[test]
    fn an_unknown_account_is_refused_while_the_store_lock_is_held() {
        let (_db, store, _id) = test_temp::store_with_account("daily-activity-lock");
        let (locked, release, done) = test_temp::hold_store_lock(&store);
        locked.recv_timeout(Duration::from_secs(5)).expect("另一个线程应当拿到锁");
        let refused = resolve_daily_activity_account(&store, "no-such-account").err().map(|response| response.status().as_u16());
        let _ = release.send(());
        assert_eq!(done.recv_timeout(Duration::from_secs(5)), Ok(true), "找不到账号的判定不该等账号库的写锁");
        assert_eq!(refused, Some(404));
    }
}
