use axum::extract::{Query, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::server::core::{account_warmup, maintenance, scheduled_tasks};
use crate::server::errors::not_found_response;
use crate::server::http::{ok_json, parse_body, MAX_BODY_SIZE};
use crate::server::ServerState;

pub async fn overview(
    State(_state): State<ServerState>,
    Query(query): Query<maintenance::types::Query>,
) -> Response {
    let result = (|| -> Result<Value, String> {
        let records = maintenance::storage::list(&query)?;
        let latest = maintenance::storage::latest()?;
        Ok(json!({
            "tasks": scheduled_tasks::tasks_by_ids(&maintenance::ALL_TASKS),
            "latest": latest,
            "records": records,
            "retentionDays": maintenance::storage::RETENTION_DAYS,
            "maxRecords": maintenance::storage::MAX_RECORDS,
        }))
    })();
    match result {
        Ok(value) => ok_json(value),
        Err(error) => error_response(500, error),
    }
}

pub async fn entry(State(state): State<ServerState>, request: axum::extract::Request) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let rest = path.strip_prefix("/api/maintenance/").unwrap_or_default();
    let segments = rest.split('/').collect::<Vec<_>>();
    match (method.clone(), segments.as_slice()) {
        (Method::GET, ["records", id]) => match maintenance::storage::detail(id) {
            Ok(detail) => ok_json(json!(detail)),
            Err(error) => error_response(
                if error == "维护记录不存在或已清理" {
                    404
                } else {
                    500
                },
                error,
            ),
        },
        (Method::GET, ["warmup", "config"]) => ok_json(account_warmup::config_payload(state.store())),
        (Method::PUT | Method::POST, ["warmup", "config"]) => {
            let body = match axum::body::to_bytes(request.into_body(), MAX_BODY_SIZE).await {
                Ok(body) => body,
                Err(error) => return error_response(400, format!("请求体读取失败：{error}")),
            };
            let payload = match parse_body(&body) {
                Ok(payload) => payload,
                Err(error) => return error_response(400, error.message),
            };
            let raw_cfg = payload.get("config").cloned().unwrap_or(payload);
            let cfg: account_warmup::WarmupConfig = match serde_json::from_value(raw_cfg) {
                Ok(cfg) => cfg,
                Err(error) => return error_response(400, format!("预热配置格式有误：{error}")),
            };
            match account_warmup::save_config(cfg) {
                Ok(saved) => ok_json(json!({
                    "config": saved,
                    "task": account_warmup::task_card(),
                })),
                Err(error) => error_response(400, error),
            }
        }
        (Method::POST, ["warmup", "manual"]) => {
            let body = match axum::body::to_bytes(request.into_body(), MAX_BODY_SIZE).await {
                Ok(body) => body,
                Err(error) => return error_response(400, format!("请求体读取失败：{error}")),
            };
            let payload = match parse_body(&body) {
                Ok(payload) => payload,
                Err(error) => return error_response(400, error.message),
            };
            let req: account_warmup::ManualWarmupRequest = match serde_json::from_value(payload) {
                Ok(req) => req,
                Err(error) => return error_response(400, format!("预热参数格式有误：{error}")),
            };
            execution_response(account_warmup::launch_manual(
                state.store().clone(),
                state.upstream().clone(),
                req,
            ))
        }
        (Method::POST, ["run", task_id]) => {
            if !maintenance::ALL_TASKS.contains(task_id) {
                return error_response(400, "未知的维护任务");
            }
            if *task_id == account_warmup::TASK_ID {
                return execution_response(account_warmup::run_full_task(
                    state.store().clone(),
                    state.upstream().clone(),
                    true,
                ));
            }
            execution_response(maintenance::launch_with_update(
                state.store().clone(),
                state.update().clone(),
                maintenance::Request::full(task_id, true),
            ))
        }
        (Method::POST, ["records", id, "retry"]) => {
            let body = match axum::body::to_bytes(request.into_body(), MAX_BODY_SIZE).await {
                Ok(body) => body,
                Err(error) => return error_response(400, format!("请求体读取失败：{error}")),
            };
            let payload = match parse_body(&body) {
                Ok(payload) => payload,
                Err(error) => return error_response(400, error.message),
            };
            let item_id = payload
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Ok(previous) = maintenance::storage::detail(id) {
                if previous.run.task_id == account_warmup::TASK_ID {
                    if previous.run.status == "running" {
                        return error_response(400, "该次维护尚未结束");
                    }
                    return execution_response(account_warmup::launch_retry(
                        state.store().clone(),
                        state.upstream().clone(),
                        &previous,
                        item_id.as_deref(),
                    ));
                }
            }
            execution_response(maintenance::retry(
                state.store().clone(),
                state.update().clone(),
                id,
                item_id.as_deref(),
            ))
        }
        _ => not_found_response(method.as_str(), &path),
    }
}

fn execution_response(result: Result<maintenance::types::Detail, String>) -> Response {
    match result {
        Ok(detail) => ok_json(json!(detail)),
        Err(error) => error_response(400, error),
    }
}

pub fn error_response(status: u16, message: impl Into<String>) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(
            json!({ "success": false, "error": maintenance::types::safe_message(&message.into()) }),
        ),
    )
        .into_response()
}
