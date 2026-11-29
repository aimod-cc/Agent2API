use std::time::Duration;

use axum::{body::Bytes, response::Response};
use serde_json::{json, Value};

use crate::server::core::providers::adapter::adapter_by_id;
use crate::server::errors::{management_error, GatewayError};
use crate::server::http::{ok_json, parse_body};
use crate::server::ServerState;

/// 服务声明清单的条数上限；清单由云端动态给出，这里只校验形状后原样转交。
const MAX_AGREEMENTS: usize = 32;

async fn run(
    state: &ServerState,
    account: &str,
    activate: bool,
    agreements: &Value,
) -> Result<Value, GatewayError> {
    match state.store().account_provider_of(account).as_deref() {
        Some("officeace") => {}
        Some(_) => return Err(GatewayError::with_status(400, "该账号不是果办账号")),
        None => return Err(GatewayError::with_status(404, "找不到该账号")),
    }
    let adapter = adapter_by_id("officeace")
        .ok_or_else(|| GatewayError::with_status(503, "果办提供商插件未加载"))?;
    let action = if activate {
        "subscription.ensure"
    } else {
        "subscription.preview"
    };
    let mut payload = json!({ "confirmAgreements": activate });
    if activate {
        payload["agreements"] = json!(consents(agreements)?);
    }
    let value = match tokio::time::timeout(
        Duration::from_secs(45),
        adapter.admin_action(state.store(), account, action, &payload),
    )
    .await
    {
        Ok(Ok(value)) => value,
        Ok(Err(error)) if error.status_code == 501 => {
            return Err(GatewayError::with_status(501, "果办套餐接口不可用，请更新主程序和提供商插件"));
        }
        Ok(Err(error)) => return Err(error),
        Err(_) if activate => return Ok(json!({
            "status": "pending", "canActivate": false,
            "message": "开通操作超时，暂不能确认是否已提交订单；请重新查询实际套餐状态，不要重复开通",
        })),
        Err(_) => return Err(GatewayError::with_status(504, "套餐状态查询超时，请稍后重试")),
    };
    let status = value.get("status").and_then(Value::as_str).unwrap_or("");
    let accepted = if activate {
        matches!(status, "activated" | "already_active" | "skipped" | "pending")
    } else {
        matches!(status, "active" | "inactive" | "expired" | "frozen" | "unknown" | "pending"
            | "credentials_missing" | "credentials_expired" | "permission_denied" | "unsupported")
    };
    if !accepted {
        return Err(GatewayError::with_status(502, "插件未返回有效的套餐状态"));
    }
    // 公开接口只返回状态和说明，不透出插件的原始凭证或订阅响应。
    let mut result = json!({
        "status": status,
        "canActivate": !activate && status == "inactive" && value.get("canActivate").and_then(Value::as_bool) == Some(true),
        "message": value.get("message").and_then(Value::as_str).unwrap_or(""),
        "checkedAt": crate::server::logging::now_ms(),
    });
    if let Some(auto_renew) = value.get("autoRenew").and_then(Value::as_bool) {
        result["autoRenew"] = json!(auto_renew);
    }
    // 待确认的服务声明清单：只透出标题与 https 链接，交给界面逐条展示后由用户确认。
    if let Some(list) = shown(&value["agreements"]) {
        result["agreements"] = json!(list);
    }
    Ok(result)
}

/// 插件给出的展示清单：丢弃没有 https 链接或字段超长的条目，不让任意地址进入界面。
fn shown(value: &Value) -> Option<Vec<Value>> {
    let list = value
        .as_array()?
        .iter()
        .take(MAX_AGREEMENTS)
        .filter_map(|row| {
            let url = field(row, "url", 2048).filter(|url| url.starts_with("https://"))?;
            let mut item = json!({
                "title": field(row, "title", 200).unwrap_or_else(|| url.clone()),
                "url": url,
            });
            for (key, max) in [("statement", 2048), ("version", 128)] {
                if let Some(text) = field(row, key, max) {
                    item[key] = json!(text);
                }
            }
            Some(item)
        })
        .collect::<Vec<_>>();
    (!list.is_empty()).then_some(list)
}

/// 界面回传的“已阅读”声明：每条都必须带云端的路径与版本，插件据此只签用户看过的那些。
fn consents(value: &Value) -> Result<Vec<Value>, GatewayError> {
    let Some(rows) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut list = Vec::with_capacity(rows.len());
    if rows.len() > MAX_AGREEMENTS {
        return Err(invalid());
    }
    for row in rows {
        let (Some(statement), Some(version)) = (
            field(row, "statement", 2048),
            field(row, "version", 128),
        ) else {
            return Err(invalid());
        };
        list.push(json!({ "statement": statement, "version": version }));
    }
    Ok(list)
}

fn invalid() -> GatewayError {
    GatewayError::with_status(400, "服务声明清单格式无效，请重新查询套餐后再开通")
}

/// 非空、不超长、不含控制字符或空白的字符串字段。
fn field(row: &Value, key: &str, max: usize) -> Option<String> {
    let text = row.get(key)?.as_str()?.trim();
    let usable = !text.is_empty()
        && text.chars().count() <= max
        && !text.chars().any(|ch| ch.is_control() || ch.is_whitespace());
    usable.then(|| text.to_string())
}

pub async fn preview(state: &ServerState, account: &str) -> Response {
    response(run(state, account, false, &Value::Null).await)
}

pub async fn activate(state: &ServerState, account: &str, body: &Bytes) -> Response {
    let payload = match parse_body(body) {
        Ok(payload) => payload,
        Err(error) => return management_error(error.status_code, error.message),
    };
    if payload.get("confirmAgreements").and_then(Value::as_bool) != Some(true) {
        return management_error(400, "请先阅读并确认服务声明；这里只开通零元体验套餐，不自动续费");
    }
    response(run(state, account, true, &payload["agreements"]).await)
}

fn response(result: Result<Value, GatewayError>) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => management_error(error.status_code, error.message),
    }
}
