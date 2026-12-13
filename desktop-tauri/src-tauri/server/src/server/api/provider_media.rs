//! Host-managed persistent media asset management endpoints.
//!
//! All routes are registered under the authenticated management router. The
//! provider/account pair is required on every lookup and is checked against the
//! task ownership stored by the host. Large downloads use bounded HTTP Range
//! requests so a video never has to be buffered in memory as one allocation.
use std::{collections::HashMap, time::Duration};

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

use crate::server::{db::{provider_media_assets::Store, provider_media_tasks::{Store as TaskStore, Task}}, ServerState};

type Params = HashMap<String, String>;

fn store(state: &ServerState) -> Result<Store, Response> {
    let db = state.db().ok_or_else(|| {
        (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"success":false,"error":"媒体数据库不可用"}))).into_response()
    })?;
    Store::new(db.clone()).map_err(|message| {
        (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"success":false,"error":message}))).into_response()
    })
}

fn scope(params: &Params) -> Result<(&str, &str), Response> {
    let provider = params.get("provider").map(String::as_str).unwrap_or("");
    let account = params.get("account").map(String::as_str).unwrap_or("");
    if provider.is_empty() || account.is_empty() {
        return Err((StatusCode::BAD_REQUEST, Json(json!({"success":false,"error":"必须提供 provider 和 account"}))).into_response());
    }
    Ok((provider, account))
}

fn management_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"success":false,"error":message.into()}))).into_response()
}

fn parse_list_pagination(params: &Params) -> Result<(usize, Option<i64>, Option<String>), &'static str> {
    let limit = match params.get("limit") {
        Some(value) => value.parse::<usize>().map_err(|_| "媒体列表 limit 参数无效")?,
        None => 50,
    };
    if !(1..=200).contains(&limit) {
        return Err("媒体列表 limit 必须在 1 到 200 之间");
    }
    let before = params.get("before").map(|value| {
        value.parse::<i64>().map_err(|_| "媒体列表时间游标无效")
    }).transpose()?;
    let before_id = params.get("before_id").cloned();
    if let Some(id) = &before_id {
        if id.is_empty() || id.len() > 128 {
            return Err("媒体列表资源游标无效");
        }
        if before.is_none() {
            return Err("媒体列表游标缺少时间戳");
        }
    }
    Ok((limit, before, before_id))
}

fn task_store(state: &ServerState) -> Result<TaskStore, Response> {
    let db = state.db().ok_or_else(|| {
        management_error(StatusCode::SERVICE_UNAVAILABLE, "媒体任务数据库不可用")
    })?;
    Ok(TaskStore::new(db.clone()))
}

fn task_view(task: Task) -> serde_json::Value {
    let safe_error = task.error_message.as_deref().map(|message| {
        crate::server::core::plugin_host::redact_diagnostic(message)
            .chars().take(512).collect::<String>()
    });
    let request = serde_json::from_str::<serde_json::Value>(&task.request_json).unwrap_or(serde_json::Value::Null);
    let task_id = task.task_id.clone();
    let prompt_preview = request.get("prompt").and_then(serde_json::Value::as_str)
        .map(|prompt| crate::server::core::plugin_host::redact_diagnostic(prompt)
            .chars().take(160).collect::<String>());
    json!({
        "id":task_id.clone(),
        "task_id":task_id,
        "prompt_preview":prompt_preview,
        "duration_seconds":request.get("duration_seconds").and_then(serde_json::Value::as_u64),
        "aspect_ratio":request.get("aspect_ratio").and_then(serde_json::Value::as_str),
        "provider":task.provider_id,
        "account":task.account_id,
        "media_kind":task.media_kind,
        "status":task.status,
        "upstream_task_id":task.upstream_task_id,
        "resource_id":task.resource_id,
        "error_code":task.error_code,
        "error_message":safe_error,
        "cancel_requested":task.cancel_requested,
        "poll_attempts":task.poll_attempts,
        "revision":task.revision,
        "created_at":task.created_at,
        "updated_at":task.updated_at,
        "expires_at":task.expires_at
    })
}

fn parse_task_pagination(params: &Params) -> Result<(usize, Option<i64>, Option<String>), &'static str> {
    let limit = match params.get("limit") {
        Some(value) => value.parse::<usize>().map_err(|_| "媒体任务 limit 参数无效")?,
        None => 50,
    };
    if !(1..=200).contains(&limit) { return Err("媒体任务 limit 必须在 1 到 200 之间"); }
    let before = params.get("before").map(|value|
        value.parse::<i64>().map_err(|_| "媒体任务时间游标无效")
    ).transpose()?;
    let before_id = params.get("before_id").cloned();
    if let Some(id) = &before_id {
        if id.is_empty() || id.len() > 128 { return Err("媒体任务资源游标无效"); }
        if before.is_none() { return Err("媒体任务游标缺少时间戳"); }
    }
    Ok((limit, before, before_id))
}

/// POST /api/media/tasks?provider=muse&account=...
///
/// Queues a Muse video task for the account-scoped background worker. The API
/// returns immediately; it does not perform browser automation in the request.
pub async fn create_task(
    State(state): State<ServerState>,
    Query(params): Query<Params>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    use sha2::Digest;
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    if provider != "muse" {
        return management_error(StatusCode::BAD_REQUEST, "当前管理队列仅接入 Muse 视频任务");
    }
    if !crate::server::core::plugin_host::serves_provider(provider) {
        return management_error(StatusCode::SERVICE_UNAVAILABLE, "Muse 提供商插件尚未加载，暂时不能创建视频任务");
    }
    let actual_provider = state.store().account_provider_of(account);
    if actual_provider.as_deref() != Some(provider) {
        return management_error(StatusCode::NOT_FOUND, "账号不存在或不属于该提供商");
    }
    let account_list = state.store().list_accounts();
    let Some(public_account) = account_list["accounts"].as_array()
        .and_then(|items| items.iter().find(|item| item["id"].as_str() == Some(account))) else {
        return management_error(StatusCode::NOT_FOUND, "账号不存在或不属于该提供商");
    };
    if public_account["enabled"] != true {
        return management_error(StatusCode::CONFLICT, "账号已停用，不能创建视频任务");
    }

    let prompt = body["prompt"].as_str().unwrap_or("").trim();
    let duration = match body.get("duration_seconds") {
        Some(value) => match value.as_u64() {
            Some(value) => value,
            None => return management_error(StatusCode::BAD_REQUEST, "视频时长必须是整数"),
        },
        None => 8,
    };
    let aspect = match body.get("aspect_ratio") {
        Some(value) => match value.as_str() {
            Some(value) => value,
            None => return management_error(StatusCode::BAD_REQUEST, "视频宽高比必须是文本"),
        },
        None => "16:9",
    };
    if prompt.is_empty() || prompt.len() > 32 * 1024 - 256 {
        return management_error(StatusCode::BAD_REQUEST, "视频提示词为空或超过 32 KiB 限制");
    }
    if !(1..=60).contains(&duration) {
        return management_error(StatusCode::BAD_REQUEST, "视频时长必须在 1 至 60 秒之间");
    }
    if !matches!(aspect, "16:9" | "9:16" | "1:1" | "4:3" | "3:4") {
        return management_error(StatusCode::BAD_REQUEST, "视频宽高比不受支持");
    }
    let idempotency_key = match body.get("idempotency_key") {
        None => None,
        Some(value) => match value.as_str().filter(|key| !key.is_empty() && key.len() <= 256) {
            Some(value) => Some(value.to_string()),
            None => return management_error(StatusCode::BAD_REQUEST, "视频任务幂等键无效"),
        },
    };
    let request = json!({
        "prompt":prompt,
        "duration_seconds":duration,
        "aspect_ratio":aspect
    });
    let request_json = match serde_json::to_string(&request) {
        Ok(value) => value,
        Err(_) => return management_error(StatusCode::BAD_REQUEST, "视频任务请求无法序列化"),
    };
    let digest_input = match serde_json::to_vec(&json!({"media_kind":"video","request":request})) {
        Ok(value) => value,
        Err(_) => return management_error(StatusCode::BAD_REQUEST, "视频任务摘要无法计算"),
    };
    let digest = sha2::Sha256::digest(&digest_input);
    let request_digest = digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(i64::MAX as u128) as i64;
    let input = crate::server::db::provider_media_tasks::Create {
        task_id: crate::server::core::protocol::random_id("media_task"),
        provider_id: provider.to_string(),
        account_id: account.to_string(),
        media_kind: "video".into(),
        request_json,
        request_digest,
        idempotency_key,
        api_key_id: None,
        now,
        expires_at: None,
    };
    match task_store(&state).and_then(|store| store.create(input)
        .map_err(|message| {
            let status = if message.contains("idempotency key") { StatusCode::CONFLICT } else { StatusCode::INTERNAL_SERVER_ERROR };
            management_error(status, message)
        })) {
        Ok(task) => (StatusCode::ACCEPTED, Json(json!({
            "success":true,
            "data":task_view(task),
            "message":"视频任务已进入队列；后台工作器将按账号隔离执行"
        }))).into_response(),
        Err(response) => response,
    }
}

/// GET /api/media/tasks?provider=&account=&limit=&before=&before_id=
pub async fn list_tasks(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    let (limit, before, before_id) = match parse_task_pagination(&params) {
        Ok(value) => value,
        Err(message) => return management_error(StatusCode::BAD_REQUEST, message),
    };
    match task_store(&state).and_then(|store| store.list(provider, account, limit + 1, before, before_id.as_deref())
        .map_err(|message| management_error(StatusCode::INTERNAL_SERVER_ERROR, message))) {
        Ok(mut tasks) => {
            let has_more = tasks.len() > limit;
            if has_more { tasks.truncate(limit); }
            let cursor = if has_more {
                tasks.last().map(|task| json!({"before":task.created_at,"before_id":task.task_id}))
            } else { None };
            let data = tasks.into_iter().map(task_view).collect::<Vec<_>>();
            Json(json!({"success":true,"data":data,"has_more":has_more,"next_cursor":cursor})).into_response()
        }
        Err(response) => response,
    }
}

/// GET /api/media/tasks/{id}?provider=&account=
pub async fn get_task(
    State(state): State<ServerState>,
    Path(task_id): Path<String>,
    Query(params): Query<Params>,
) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    match task_store(&state).and_then(|store| store.get(provider, account, &task_id)
        .map_err(|message| management_error(StatusCode::INTERNAL_SERVER_ERROR, message))) {
        Ok(Some(task)) => Json(json!({"success":true,"data":task_view(task)})).into_response(),
        Ok(None) => management_error(StatusCode::NOT_FOUND, "媒体任务不存在或无权访问"),
        Err(response) => response,
    }
}

/// POST /api/media/tasks/{id}/cancel?provider=&account=
///
/// Persists cancellation intent. The task remains cancel_pending until the provider
/// confirms that its browser-side operation has actually stopped.
pub async fn cancel_task(
    State(state): State<ServerState>,
    Path(task_id): Path<String>,
    Query(params): Query<Params>,
) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    let store = match task_store(&state) { Ok(store) => store, Err(response) => return response };
    match store.get(provider, account, &task_id) {
        Ok(Some(_)) => {}
        Ok(None) => return management_error(StatusCode::NOT_FOUND, "媒体任务不存在或无权访问"),
        Err(message) => return management_error(StatusCode::INTERNAL_SERVER_ERROR, message),
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(i64::MAX as u128) as i64;
    match store.request_cancel(provider, account, &task_id, now) {
        Ok(task) => {
            if task.status == crate::server::db::provider_media_tasks::Status::CancelPending {
                // The host invokes a second, account-bound WASM call. Muse's
                // manifest allows two concurrent invocations so this stop signal
                // can reach Chromium while the background worker awaits generation.
                let stop_result = if let Some(host) = crate::server::core::plugin_host::host_for_provider(provider) {
                    host.call("admin.action", json!({
                        "provider":provider,
                        "account":account,
                        "action":"media.cancel_video_generation",
                        "payload":{"task_id":task_id}
                    }), Duration::from_secs(15)).await
                } else {
                    Err("Muse 提供商运行时当前不可用".to_string())
                };
                let stop_recorded = stop_result
                    .as_ref()
                    .is_ok_and(|result| result["cancel_recorded"] == true);
                return (StatusCode::ACCEPTED, Json(json!({
                    "success":true,
                    "data":task_view(task),
                    "cancellation":{
                        "status":"pending",
                        "browser_stop_recorded":stop_recorded
                    }
                }))).into_response();
            }
            (StatusCode::OK, Json(json!({"success":true,"data":task_view(task)}))).into_response()
        }
        Err(message) => management_error(StatusCode::CONFLICT, message),
    }
}

/// GET /api/media/assets?provider=&account=&limit=&before=&before_id=
pub async fn list(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    let (limit, before, before_id) = match parse_list_pagination(&params) {
        Ok(value) => value,
        Err(message) => return management_error(StatusCode::BAD_REQUEST, message),
    };
    match store(&state).and_then(|store| store.list(provider, account, limit + 1, before, before_id.as_deref())
        .map_err(|message| management_error(StatusCode::INTERNAL_SERVER_ERROR, message))) {
        Ok(mut assets) => {
            let has_more = assets.len() > limit;
            if has_more { assets.truncate(limit); }
            let cursor = if has_more {
                assets.last().map(|last| json!({"before":last.created_at,"before_id":last.resource_id}))
            } else { None };
            Json(json!({"success":true,"data":assets,"has_more":has_more,"next_cursor":cursor})).into_response()
        },
        Err(response) => response,
    }
}

fn parse_range(value: &str, total: u64) -> Result<(u64, u64), String> {
    let raw = value.strip_prefix("bytes=").ok_or("仅支持 bytes Range")?;
    if raw.contains(',') { return Err("暂不支持多段 Range".into()); }
    let (start, end) = raw.split_once('-').ok_or("Range 格式无效")?;
    if total == 0 { return Err("空文件没有可读取范围".into()); }
    if start.is_empty() {
        let suffix = end.parse::<u64>().map_err(|_| "Range 后缀无效")?;
        if suffix == 0 { return Err("Range 后缀不能为 0".into()); }
        let length = suffix.min(total);
        return Ok((total - length, total - 1));
    }
    let start = start.parse::<u64>().map_err(|_| "Range 起点无效")?;
    if start >= total { return Err("Range 起点超出文件长度".into()); }
    let end = if end.is_empty() { total - 1 } else {
        end.parse::<u64>().map_err(|_| "Range 终点无效")?.min(total - 1)
    };
    if end < start { return Err("Range 终点小于起点".into()); }
    Ok((start, end))
}

fn media_headers(mime: &str, total: u64, digest: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_str(mime) { headers.insert(header::CONTENT_TYPE, value); }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
    if let Some(digest) = digest {
        if let Ok(value) = HeaderValue::from_str(&format!("\"{digest}\"")) {
            headers.insert(header::ETAG, value);
        }
    }
    if let Ok(value) = HeaderValue::from_str(&total.to_string()) { headers.insert(header::HeaderName::from_static("x-media-total-length"), value); }
    headers
}

/// If-None-Match uses weak comparison for GET/HEAD. The server emits a strong
/// SHA-256 ETag, while clients may legally send its weak form or a list.
fn etag_matches(header: Option<&HeaderValue>, digest: Option<&str>) -> bool {
    let Some(digest) = digest else { return false; };
    let Some(value) = header.and_then(|value| value.to_str().ok()) else { return false; };
    value.split(',').map(str::trim).any(|candidate| {
        candidate == "*" || candidate.trim_start_matches("W/").trim_matches('"') == digest
    })
}

/// If-Range requires a strong validator. Weak tags and dates are not accepted
/// because this endpoint does not emit Last-Modified.
fn if_range_matches(header: Option<&HeaderValue>, digest: Option<&str>) -> bool {
    let Some(digest) = digest else { return false; };
    let Some(value) = header.and_then(|value| value.to_str().ok()) else { return false; };
    value.trim() == format!("\"{digest}\"")
}

async fn serve_asset(state: ServerState, id: String, params: Params, request_headers: HeaderMap, head_only: bool) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    let store = match store(&state) { Ok(store) => store, Err(response) => return response };
    let asset = match store.get(provider, account, &id) {
        Ok(Some(asset)) if asset.state == "sealed" => asset,
        Ok(_) => return management_error(StatusCode::NOT_FOUND, "媒体资源不存在或尚未封存"),
        Err(message) => return management_error(StatusCode::INTERNAL_SERVER_ERROR, message),
    };
    let total = asset.byte_length.unwrap_or(0);
    if etag_matches(request_headers.get(header::IF_NONE_MATCH), asset.sha256.as_deref()) {
        let headers = media_headers(&asset.mime_type, total, asset.sha256.as_deref());
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    let range = request_headers.get(header::RANGE).and_then(|v| v.to_str().ok())
        .filter(|_| request_headers.get(header::IF_RANGE).is_none_or(|value|
            if_range_matches(Some(value), asset.sha256.as_deref())));
    if head_only && range.is_none() {
        let mut headers = media_headers(&asset.mime_type, total, asset.sha256.as_deref());
        if let Ok(value) = HeaderValue::from_str(&total.to_string()) { headers.insert(header::CONTENT_LENGTH, value); }
        return (StatusCode::OK, headers).into_response();
    }
    let (start, end, partial) = match range {
        Some(value) => match parse_range(value, total) {
            Ok((start, end)) => (start, end, true),
            Err(message) => {
                let mut response = management_error(StatusCode::RANGE_NOT_SATISFIABLE, message);
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
                    response.headers_mut().insert(header::CONTENT_RANGE, value);
                }
                return response;
            }
        },
        None if total <= 1024 * 1024 => (0, total.saturating_sub(1), false),
        None => {
            let mut response = management_error(StatusCode::RANGE_NOT_SATISFIABLE, "文件超过 1 MiB，请使用分段 Range 下载");
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            return response;
        }
    };
    let length = if total == 0 { 0 } else { end.saturating_sub(start).saturating_add(1) };
    if length > 1024 * 1024 {
        let mut response = management_error(StatusCode::RANGE_NOT_SATISFIABLE, "单次 Range 最大为 1 MiB");
        if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        return response;
    }
    let mut headers = media_headers(&asset.mime_type, total, asset.sha256.as_deref());
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) { headers.insert(header::CONTENT_LENGTH, value); }
    if partial {
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
            headers.insert(header::CONTENT_RANGE, value);
        }
    }
    if head_only {
        return (if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK }, headers).into_response();
    }
    match store.read_range(provider, account, &id, start, length as usize) {
        Ok((_asset, bytes)) => (if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK }, headers, Body::from(bytes)).into_response(),
        Err(message) => management_error(StatusCode::INTERNAL_SERVER_ERROR, message),
    }
}

/// GET /api/media/assets/usage?provider=&account=
pub async fn usage(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    match store(&state).and_then(|store| store.usage(provider, account)
        .map_err(|message| management_error(StatusCode::INTERNAL_SERVER_ERROR, message))) {
        Ok(usage) => Json(json!({
            "success":true,
            "data":{
                "provider":provider,
                "account":account,
                "used_bytes":usage.used_bytes,
                "quota_bytes":usage.quota_bytes,
                "asset_count":usage.asset_count,
                "writing_count":usage.writing_count,
                "remaining_bytes":usage.quota_bytes.saturating_sub(usage.used_bytes)
            }
        })).into_response(),
        Err(response) => response,
    }
}

/// GET /api/media/assets/{id}?provider=&account= (supports bounded Range)
pub async fn download(Path(id): Path<String>, State(state): State<ServerState>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    serve_asset(state, id, params, headers, false).await
}

/// HEAD /api/media/assets/{id}?provider=&account=
pub async fn head(Path(id): Path<String>, State(state): State<ServerState>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    serve_asset(state, id, params, headers, true).await
}

/// DELETE /api/media/assets/{id}?provider=&account=
pub async fn delete(Path(id): Path<String>, State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let (provider, account) = match scope(&params) { Ok(value) => value, Err(response) => return response };
    match store(&state).and_then(|store| store.delete(provider, account, &id)
        .map_err(|message| management_error(StatusCode::INTERNAL_SERVER_ERROR, message))) {
        Ok(deleted) => Json(json!({"success":true,"deleted":deleted})).into_response(),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_list_pagination, parse_task_pagination, parse_range};
    use std::collections::HashMap;

    #[test]
    fn parses_bounded_media_history_pagination() {
        let mut params = HashMap::new();
        assert_eq!(parse_list_pagination(&params).unwrap(), (50, None, None));
        params.insert("limit".into(), "200".into());
        params.insert("before".into(), "1700000000123".into());
        params.insert("before_id".into(), "asset-123".into());
        assert_eq!(parse_list_pagination(&params).unwrap(), (200, Some(1700000000123), Some("asset-123".into())));
    }

    #[test]
    fn rejects_malformed_media_history_pagination_as_client_input() {
        let mut params = HashMap::new();
        params.insert("limit".into(), "many".into());
        assert!(parse_list_pagination(&params).is_err());
        params.insert("limit".into(), "0".into());
        assert!(parse_list_pagination(&params).is_err());
        params.insert("limit".into(), "201".into());
        assert!(parse_list_pagination(&params).is_err());
        params.clear();
        params.insert("before_id".into(), "asset-123".into());
        assert!(parse_list_pagination(&params).is_err());
        params.insert("before".into(), "not-a-timestamp".into());
        assert!(parse_list_pagination(&params).is_err());
        params.insert("before".into(), "1700000000123".into());
        params.insert("before_id".into(), "".into());
        assert!(parse_list_pagination(&params).is_err());
        params.insert("before_id".into(), "x".repeat(129));
        assert!(parse_list_pagination(&params).is_err());
    }

    #[test]
    fn task_view_omits_raw_request_and_idempotency_material() {
        use crate::server::db::provider_media_tasks::{Status, Task};
        let task = Task {
            task_id:"task-1".into(), provider_id:"muse".into(), account_id:"acct-1".into(),
            media_kind:"video".into(), status:Status::Processing,
            request_json:r#"{"prompt":"private prompt"}"#.into(),
            request_digest:"private-digest".into(), idempotency_key:Some("private-key".into()),
            upstream_task_id:Some("upstream-1".into()), resource_id:None,
            error_code:None, error_message:Some("Authorization: Bearer very-secret-token".into()), cancel_requested:false,
            poll_attempts:2, revision:3, created_at:100, updated_at:200, expires_at:None, api_key_id:None,
        };
        let view = super::task_view(task);
        assert_eq!(view["status"], "processing");
        assert_eq!(view["media_kind"], "video");
        assert_eq!(view["upstream_task_id"], "upstream-1");
        assert!(view.get("request_json").is_none());
        assert!(view.get("request_digest").is_none());
        assert!(view.get("idempotency_key").is_none());
        let safe_error = view["error_message"].as_str().unwrap_or("");
        assert!(!safe_error.contains("very-secret-token"));
        assert!(!safe_error.contains("Bearer"));
    }

    #[test]
    fn parses_and_rejects_task_history_pagination() {
        let mut params = HashMap::new();
        assert_eq!(parse_task_pagination(&params).unwrap(), (50, None, None));
        params.insert("limit".into(), "200".into());
        params.insert("before".into(), "1700000000123".into());
        params.insert("before_id".into(), "task-123".into());
        assert_eq!(parse_task_pagination(&params).unwrap(), (200, Some(1700000000123), Some("task-123".into())));
        params.insert("limit".into(), "201".into());
        assert!(parse_task_pagination(&params).is_err());
        params.insert("limit".into(), "10".into());
        params.insert("before_id".into(), "x".repeat(129));
        assert!(parse_task_pagination(&params).is_err());
        params.insert("before_id".into(), "task-123".into());
        params.remove("before");
        assert!(parse_task_pagination(&params).is_err());
    }

    #[test]
    fn parses_standard_suffix_and_open_ranges() {
        assert_eq!(parse_range("bytes=0-9", 100).unwrap(), (0, 9));
        assert_eq!(parse_range("bytes=10-", 100).unwrap(), (10, 99));
        assert_eq!(parse_range("bytes=-10", 100).unwrap(), (90, 99));
        assert_eq!(parse_range("bytes=0-999", 100).unwrap(), (0, 99));
    }

    #[test]
    fn rejects_invalid_or_unsatisfiable_ranges() {
        assert!(parse_range("items=0-1", 100).is_err());
        assert!(parse_range("bytes=0-1,4-5", 100).is_err());
        assert!(parse_range("bytes=100-", 100).is_err());
        assert!(parse_range("bytes=10-2", 100).is_err());
        assert!(parse_range("bytes=-0", 100).is_err());
        assert!(parse_range("bytes=0-", 0).is_err());
    }

    #[test]
    fn matches_strong_weak_and_wildcard_etags() {
        use axum::http::HeaderValue;
        let digest = "0123456789abcdef";
        assert!(super::etag_matches(Some(&HeaderValue::from_static("\"0123456789abcdef\"")), Some(digest)));
        assert!(super::etag_matches(Some(&HeaderValue::from_static("W/\"0123456789abcdef\"")), Some(digest)));
        assert!(super::etag_matches(Some(&HeaderValue::from_static("\"other\", W/\"0123456789abcdef\"")), Some(digest)));
        assert!(super::etag_matches(Some(&HeaderValue::from_static("*")), Some(digest)));
        assert!(!super::etag_matches(Some(&HeaderValue::from_static("\"other\"")), Some(digest)));
        assert!(!super::etag_matches(Some(&HeaderValue::from_static("*")), None));
    }

    #[test]
    fn if_range_requires_exact_strong_etag() {
        use axum::http::HeaderValue;
        let digest = "0123456789abcdef";
        assert!(super::if_range_matches(Some(&HeaderValue::from_static("\"0123456789abcdef\"")), Some(digest)));
        assert!(!super::if_range_matches(Some(&HeaderValue::from_static("W/\"0123456789abcdef\"")), Some(digest)));
        assert!(!super::if_range_matches(Some(&HeaderValue::from_static("\"other\"")), Some(digest)));
        assert!(!super::if_range_matches(Some(&HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT")), Some(digest)));
        assert!(!super::if_range_matches(None, Some(digest)));
    }
}
