//! OpenAI-compatible asynchronous video task endpoints.
//!
//! Video models are resolved through explicit ProviderAdapter capability metadata.
//! Tasks are created in the host-owned durable queue and consumed by provider workers;
//! API-key identity is injected by gateway middleware and never accepted from client input.

use std::collections::HashSet;

use axum::{
    body::Body,
    extract::{Extension, Multipart, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use sha2::Digest;

use crate::server::{
    core::{key_scope::KeyScope, plugin_host, providers::{adapter::adapter_by_id, catalog::{direct_wire_target_for_provider, providers_for_model}}},
    db::{
        provider_media_assets::Store as AssetStore,
        provider_media_tasks::{Status, Store as TaskStore, Task},
    },
    request_stats::ApiKeyIdentity,
    ServerState,
};

const MAX_PROMPT_BYTES: usize = 32 * 1024 - 256;
pub const MAX_MULTIPART_BYTES: usize = 40 * 1024;
/// Keep public video traffic fail-closed until fake-provider lifecycle acceptance passes.
pub const PUBLIC_VIDEO_API_ENABLED: bool = false;

fn public_video_gate(fake_acceptance: bool) -> Result<(), Response> {
    if PUBLIC_VIDEO_API_ENABLED || (cfg!(test) && fake_acceptance) { Ok(()) } else {
        Err(public_error(StatusCode::SERVICE_UNAVAILABLE, "video_api_not_enabled", "公开视频 API 尚未通过 Fake Provider 验收，暂未启用"))
    }
}

fn fake_acceptance_enabled(mode: Option<&Extension<bool>>) -> bool {
    cfg!(test) && mode.is_some_and(|value| value.0)
}

fn public_error(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    (status, Json(json!({
        "error": {"type":"invalid_request_error", "code":code, "message":message.into()}
    }))).into_response()
}

fn task_store(state: &ServerState) -> Result<TaskStore, Response> {
    let db = state.db().ok_or_else(|| public_error(
        StatusCode::SERVICE_UNAVAILABLE, "media_store_unavailable", "视频任务存储暂不可用",
    ))?;
    Ok(TaskStore::new(db.clone()))
}

fn api_key_owner(identity: &ApiKeyIdentity) -> Result<String, Response> {
    match identity.source.as_str() {
        "key" if !identity.id.trim().is_empty() && identity.id.len() <= 124 => Ok(format!("key:{}", identity.id)),
        "env" => Ok("env".to_string()),
        _ => Err(public_error(StatusCode::UNAUTHORIZED, "invalid_api_key_identity", "无法确认当前 API Key 身份")),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(i64::MAX as u128) as i64
}

fn append_multipart_chunk(
    buffer: &mut Vec<u8>,
    total_bytes: &mut usize,
    chunk: &[u8],
) -> Result<(), Response> {
    let next_total = total_bytes.saturating_add(chunk.len());
    if next_total > MAX_MULTIPART_BYTES {
        return Err(public_error(StatusCode::PAYLOAD_TOO_LARGE, "multipart_too_large", "multipart 请求体字段总长度超过 40 KiB"));
    }
    *total_bytes = next_total;
    buffer.extend_from_slice(chunk);
    Ok(())
}

fn size_to_aspect(size: &str) -> Option<&'static str> {
    match size {
        "1280x720" | "16:9" => Some("16:9"),
        "720x1280" | "9:16" => Some("9:16"),
        "1024x1024" | "1:1" => Some("1:1"),
        "1440x1080" | "4:3" => Some("4:3"),
        "1080x1440" | "3:4" => Some("3:4"),
        _ => None,
    }
}

fn validate_multipart_field(seen: &mut HashSet<String>, name: &str) -> Result<(), Response> {
    if !matches!(name, "model" | "prompt" | "seconds" | "size") {
        return Err(public_error(StatusCode::BAD_REQUEST, "unknown_field", "请求包含不支持的字段"));
    }
    if !seen.insert(name.to_string()) {
        return Err(public_error(StatusCode::BAD_REQUEST, "duplicate_field", "multipart 字段不能重复"));
    }
    Ok(())
}

async fn parse_multipart(mut multipart: Multipart) -> Result<(String, String, u64, String), Response> {
    let mut model = None;
    let mut prompt = None;
    let mut seconds = None;
    let mut size = None;
    let mut seen_fields = HashSet::new();
    let mut total_bytes = 0usize;
    while let Some(mut field) = multipart.next_field().await.map_err(|_| public_error(
        StatusCode::BAD_REQUEST, "invalid_multipart", "无法解析 multipart 请求体",
    ))? {
        let name = field.name().unwrap_or("").to_string();
        // Reference uploads are not implemented yet. Reject before reading even
        // one byte so an unsupported file cannot force an unbounded allocation.
        if name == "input_reference" {
            return Err(public_error(StatusCode::BAD_REQUEST, "input_reference_not_supported", "当前 Muse 视频适配器尚不支持参考文件"));
        }
        validate_multipart_field(&mut seen_fields, &name)?;

        // Read incrementally and enforce one aggregate payload budget across all
        // text fields. Never call Field::text()/bytes(), which buffer a whole field.
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(|_| public_error(
            StatusCode::BAD_REQUEST, "invalid_multipart_field", "multipart 字段读取失败",
        ))? {
            append_multipart_chunk(&mut bytes, &mut total_bytes, &chunk)?;
        }
        let value = String::from_utf8(bytes).map_err(|_| public_error(
            StatusCode::BAD_REQUEST, "invalid_multipart_field", "multipart 字段不是有效 UTF-8 文本",
        ))?;
        if value.len() > MAX_PROMPT_BYTES && name == "prompt" {
            return Err(public_error(StatusCode::PAYLOAD_TOO_LARGE, "prompt_too_large", "提示词超过 32 KiB"));
        }
        match name.as_str() {
            "model" => model = Some(value.trim().to_string()),
            "prompt" => prompt = Some(value.trim().to_string()),
            "seconds" => seconds = Some(value.trim().to_string()),
            "size" => size = Some(value.trim().to_string()),
            _ => return Err(public_error(StatusCode::BAD_REQUEST, "unknown_field", "请求包含不支持的字段")),
        }
    }
    let model = model.filter(|v| !v.is_empty()).ok_or_else(|| public_error(
        StatusCode::BAD_REQUEST, "model_required", "必须提供 model",
    ))?;
    let prompt = prompt.filter(|v| !v.is_empty()).ok_or_else(|| public_error(
        StatusCode::BAD_REQUEST, "prompt_required", "必须提供 prompt",
    ))?;
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err(public_error(StatusCode::PAYLOAD_TOO_LARGE, "prompt_too_large", "提示词超过 32 KiB"));
    }
    let seconds = seconds.as_deref().unwrap_or("8").parse::<u64>().map_err(|_| public_error(
        StatusCode::BAD_REQUEST, "invalid_seconds", "seconds 必须是整数",
    ))?;
    if !(1..=60).contains(&seconds) {
        return Err(public_error(StatusCode::BAD_REQUEST, "invalid_seconds", "seconds 必须在 1 至 60 之间"));
    }
    let size = size_to_aspect(size.as_deref().unwrap_or("1280x720")).ok_or_else(|| public_error(
        StatusCode::BAD_REQUEST, "invalid_size", "size 仅支持 1280x720、720x1280、1024x1024、1440x1080、1080x1440",
    ))?;
    Ok((model, prompt, seconds, size.to_string()))
}

/// POST /v1/videos (multipart/form-data).
pub async fn create(
    State(state): State<ServerState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    scope: Option<Extension<KeyScope>>,
    fake_mode: Option<Extension<bool>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let owner = match api_key_owner(&identity) { Ok(value) => value, Err(response) => return response };
    let (model, prompt, seconds, aspect) = match parse_multipart(multipart).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    // Parse under the strict streaming byte budget before returning the feature gate.
    // Oversized requests must consistently fail with 413 even while public creation is disabled.
    let fake_acceptance = fake_acceptance_enabled(fake_mode.as_ref());
    if let Err(response) = public_video_gate(fake_acceptance) { return response; }
    let scope = scope.as_ref().map(|value| &value.0);
    if !crate::server::core::key_scope::allows_model(scope, &model) {
        return public_error(StatusCode::FORBIDDEN, "model_not_allowed", "当前 API Key 无权使用该视频模型");
    }
    // Resolve the requested model to an installed provider that explicitly declares video generation.
    let mut provider = providers_for_model(&model).into_iter().find(|provider| {
        crate::server::core::key_scope::allows_provider(scope, provider)
            && adapter_by_id(provider).is_some_and(|adapter| {
                let wire_model = direct_wire_target_for_provider(&model, provider).model;
                adapter.supports_video_generation(&wire_model)
            })
    });
    // Test-only fake providers are capability descriptors, not a hard-coded
    // provider identity. Production builds compile this lookup out entirely.
    if provider.is_none() && fake_acceptance {
        provider = crate::server::core::video_task_contract::test_fake_provider_for_model(&model);
    }
    let Some(provider) = provider else {
        return public_error(StatusCode::BAD_REQUEST, "model_not_supported", "没有已安装的提供商声明支持该视频模型");
    };
    let idempotency_key = match headers.get("idempotency-key") {
        None => None,
        Some(value) => match value.to_str().ok().map(str::trim).filter(|value| !value.is_empty() && value.len() <= 256) {
            Some(value) => Some(value.to_string()),
            None => return public_error(StatusCode::BAD_REQUEST, "invalid_idempotency_key", "Idempotency-Key 无效"),
        },
    };
    let request = json!({
        "model": model,
        "prompt": prompt,
        "duration_seconds": seconds,
        "aspect_ratio": aspect
    });
    let request_json = match serde_json::to_string(&request) {
        Ok(value) => value,
        Err(_) => return public_error(StatusCode::BAD_REQUEST, "invalid_request", "视频任务请求无法序列化"),
    };
    let digest_input = match serde_json::to_vec(&json!({"media_kind":"video","request":request})) {
        Ok(value) => value,
        Err(_) => return public_error(StatusCode::BAD_REQUEST, "invalid_request", "视频任务摘要无法计算"),
    };
    let digest = sha2::Sha256::digest(&digest_input);
    let request_digest = digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    if let Some(key) = idempotency_key.as_deref() {
        let existing = match task_store(&state).and_then(|store| store.get_by_api_key_and_idempotency(
            &owner, &provider, "video", key,
        ).map_err(|message| public_error(StatusCode::INTERNAL_SERVER_ERROR, "video_task_read_failed", message))) {
            Ok(value) => value,
            Err(response) => return response,
        };
        if let Some(existing) = existing {
            if !crate::server::core::key_scope::allows_account(scope, &existing.account_id) {
                return public_error(StatusCode::NOT_FOUND, "video_not_found", "视频任务不存在");
            }
            if existing.request_digest != request_digest {
                return public_error(StatusCode::CONFLICT, "idempotency_conflict", "Idempotency-Key 已用于不同的视频请求");
            }
            return (StatusCode::ACCEPTED, Json(public_task(&existing))).into_response();
        }
    }
    if !fake_acceptance && adapter_by_id(&provider).is_none() {
        return public_error(StatusCode::SERVICE_UNAVAILABLE, "provider_unavailable", "视频提供商暂不可用");
    }

    let accounts = state.store().list_accounts();
    let candidates = accounts.get("accounts").and_then(Value::as_array);
    let account = candidates.into_iter().flatten().find_map(|entry| {
        let id = entry.get("id")?.as_str()?;
        if entry.get("enabled").and_then(Value::as_bool) != Some(true)
            || state.store().account_provider_of(id).as_deref() != Some(provider.as_str())
            || !crate::server::core::key_scope::allows_account(scope, id)
        {
            return None;
        }
        Some(id.to_string())
    });
    let Some(account) = account else {
        return public_error(StatusCode::SERVICE_UNAVAILABLE, "no_eligible_account", "没有符合当前 API Key 账号权限的可用视频生成账号");
    };

    let input = crate::server::db::provider_media_tasks::Create {
        task_id: crate::server::core::protocol::random_id("video"),
        provider_id: provider.clone(),
        account_id: account,
        media_kind: "video".into(),
        request_json,
        request_digest,
        idempotency_key,
        api_key_id: Some(owner),
        now: now_ms(),
        expires_at: None,
    };
    match task_store(&state).and_then(|store| store.create(input).map_err(|message| {
        let status = if message.contains("idempotency key") { StatusCode::CONFLICT } else { StatusCode::INTERNAL_SERVER_ERROR };
        public_error(status, "video_task_create_failed", message)
    })) {
        Ok(task) => (StatusCode::ACCEPTED, Json(public_task(&task))).into_response(),
        Err(response) => response,
    }
}

/// GET /v1/videos/{id}; only the creating API Key can read the task.
pub async fn get(
    State(state): State<ServerState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    fake_mode: Option<Extension<bool>>,
    Path(task_id): Path<String>,
) -> Response {
    if let Err(response) = public_video_gate(fake_acceptance_enabled(fake_mode.as_ref())) { return response; }
    let owner = match api_key_owner(&identity) { Ok(value) => value, Err(response) => return response };
    match task_store(&state).and_then(|store| store.get_by_api_key(&owner, &task_id)
        .map_err(|message| public_error(StatusCode::INTERNAL_SERVER_ERROR, "video_task_read_failed", message))) {
        Ok(Some(task)) => Json(public_task(&task)).into_response(),
        Ok(None) => public_error(StatusCode::NOT_FOUND, "video_not_found", "视频任务不存在"),
        Err(response) => response,
    }
}

/// POST /v1/videos/{id}/cancel.
pub async fn cancel(
    State(state): State<ServerState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    fake_mode: Option<Extension<bool>>,
    Path(task_id): Path<String>,
) -> Response {
    let fake_acceptance = fake_acceptance_enabled(fake_mode.as_ref());
    if let Err(response) = public_video_gate(fake_acceptance) { return response; }
    let owner = match api_key_owner(&identity) { Ok(value) => value, Err(response) => return response };
    let store = match task_store(&state) { Ok(value) => value, Err(response) => return response };
    match store.request_cancel_by_api_key(&owner, &task_id, now_ms()) {
        Ok(task) => {
            // A queued task can be canceled locally. Once upstream work exists,
            // cancellation is only legal when the selected provider explicitly
            // declared the cancel capability for that model.
            if !fake_acceptance && matches!(task.status, Status::Processing | Status::CancelPending) {
                let adapter = match adapter_by_id(&task.provider_id) {
                    Some(adapter) => adapter,
                    None => return public_error(
                        StatusCode::SERVICE_UNAVAILABLE, "provider_unavailable", "视频提供商暂不可用",
                    ),
                };
                let model = serde_json::from_str::<Value>(&task.request_json).ok()
                    .and_then(|request| request.get("model").and_then(Value::as_str).map(str::trim).map(str::to_owned));
                if !model.as_deref().is_some_and(|model| adapter.supports_video_task_cancel(model)) {
                    return public_error(
                        StatusCode::NOT_IMPLEMENTED, "video_cancel_capability_missing",
                        "当前提供商未声明视频任务取消能力",
                    );
                }
            }
            if task.status == Status::CancelPending {
                let stopped = if fake_acceptance {
                    Ok(json!({"cancel_recorded":true}))
                } else if let Some(adapter) = adapter_by_id(&task.provider_id) {
                    adapter.cancel_video_async(
                        state.store(),
                        &task.account_id,
                        &json!({"task_id":task_id}),
                    ).await.map_err(|error| error.to_string())
                } else {
                    Err("video provider runtime unavailable".to_string())
                };
                return (StatusCode::ACCEPTED, Json(json!({
                    "task":public_task(&task),
                    "cancellation":{"status":"pending","browser_stop_recorded":stopped.as_ref().is_ok_and(|v| v["cancel_recorded"] == true)}
                }))).into_response();
            }
            (StatusCode::OK, Json(public_task(&task))).into_response()
        }
        Err(message) if message.contains("无权访问") || message.contains("不存在") =>
            public_error(StatusCode::NOT_FOUND, "video_not_found", "视频任务不存在"),
        Err(message) => public_error(StatusCode::CONFLICT, "video_cancel_failed", message),
    }
}

fn parse_byte_range(value: &str, total: u64) -> Result<(u64, u64), ()> {
    let value = value.strip_prefix("bytes=").ok_or(())?;
    if value.contains(',') { return Err(()); }
    let (start, end) = value.split_once('-').ok_or(())?;
    if start.is_empty() {
        let suffix = end.parse::<u64>().map_err(|_| ())?;
        if suffix == 0 || total == 0 { return Err(()); }
        let length = suffix.min(total);
        return Ok((total - length, total - 1));
    }
    let start = start.parse::<u64>().map_err(|_| ())?;
    if start >= total { return Err(()); }
    let end = if end.is_empty() { total - 1 } else { end.parse::<u64>().map_err(|_| ())?.min(total - 1) };
    if end < start { return Err(()); }
    Ok((start, end))
}

/// Apply the entity-tag comparison used by If-None-Match (weak comparison).
/// A wildcard matches any existing representation; a list matches when any
/// quoted or weakly quoted tag carries the sealed asset digest.
fn if_none_match_matches(value: &str, digest: &str) -> bool {
    // An entity-tag's quoted opaque value may itself contain a comma. Split
    // the header list only at commas outside quotes, otherwise a malformed
    // substring could be mistaken for a separate validator.
    let mut start = 0;
    let mut quoted = false;
    for (index, character) in value.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                if entity_tag_matches(value[start..index].trim(), digest) {
                    return true;
                }
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    !quoted && entity_tag_matches(value[start..].trim(), digest)
}

fn entity_tag_matches(candidate: &str, digest: &str) -> bool {
    if candidate == "*" {
        return true;
    }
    let tag = candidate.strip_prefix("W/").unwrap_or(candidate);
    tag.strip_prefix('"').and_then(|value| value.strip_suffix('"')) == Some(digest)
}

/// If-Range uses strong entity-tag comparison. Weak tags and dates do not
/// match our digest ETag, so callers must ignore the Range and send the full
/// representation when either is supplied.
fn if_range_matches(value: &str, digest: &str) -> bool {
    value.trim() == format!("\"{digest}\"")
}

/// Return the requested byte range only when If-Range permits partial content.
/// A missing If-Range keeps normal Range behavior; a present validator must
/// strongly match the current sealed asset digest or the server sends the full body.
fn select_range<'a>(
    requested_range: Option<&'a str>,
    if_range: Option<&str>,
    digest: Option<&str>,
) -> Option<&'a str> {
    requested_range.filter(|_| match if_range {
        None => true,
        Some(value) => digest.is_some_and(|digest| if_range_matches(value, digest)),
    })
}

fn content_headers(mime: &str, total: u64, digest: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_str(mime) { headers.insert(header::CONTENT_TYPE, value); }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(digest) = digest {
        if let Ok(value) = HeaderValue::from_str(&format!("\"{digest}\"")) { headers.insert(header::ETAG, value); }
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(axum::http::HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    headers
}

async fn serve_content(
    state: ServerState, task_id: String, identity: ApiKeyIdentity, request_headers: HeaderMap, head_only: bool,
) -> Response {
    let owner = match api_key_owner(&identity) { Ok(value) => value, Err(response) => return response };
    let tasks = match task_store(&state) { Ok(value) => value, Err(response) => return response };
    let task = match tasks.get_by_api_key(&owner, &task_id) {
        Ok(Some(task)) => task,
        Ok(None) => return public_error(StatusCode::NOT_FOUND, "video_not_found", "视频任务不存在"),
        Err(message) => return public_error(StatusCode::INTERNAL_SERVER_ERROR, "video_task_read_failed", message),
    };
    if task.status != Status::Completed {
        return public_error(StatusCode::CONFLICT, "video_not_ready", "视频尚未生成完成");
    }
    let Some(asset_id) = task.resource_id.as_deref() else {
        return public_error(StatusCode::NOT_FOUND, "video_content_missing", "视频内容不存在");
    };
    let db = match state.db() {
        Some(db) => db.clone(),
        None => return public_error(StatusCode::SERVICE_UNAVAILABLE, "media_store_unavailable", "媒体存储暂不可用"),
    };
    let assets = match AssetStore::new(db) {
        Ok(value) => value,
        Err(message) => return public_error(StatusCode::SERVICE_UNAVAILABLE, "media_store_unavailable", message),
    };
    let asset = match assets.get(&task.provider_id, &task.account_id, asset_id) {
        Ok(Some(asset)) if asset.state == "sealed" => asset,
        _ => return public_error(StatusCode::NOT_FOUND, "video_content_missing", "视频内容不存在"),
    };
    let total = asset.byte_length.unwrap_or(0);
    if let Some(tag) = asset.sha256.as_deref() {
        if request_headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok())
            .is_some_and(|value| if_none_match_matches(value, tag))
        {
            return (StatusCode::NOT_MODIFIED, content_headers(&asset.mime_type, total, Some(tag))).into_response();
        }
    }
    let requested_range = request_headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    // Preserve presence even for a malformed non-ASCII header: an invalid
    // If-Range validator must suppress partial delivery, not act like no validator.
    let if_range = request_headers.get(header::IF_RANGE).map(|v| v.to_str().unwrap_or(""));
    let range = select_range(requested_range, if_range, asset.sha256.as_deref());
    if head_only && range.is_none() {
        let mut headers = content_headers(&asset.mime_type, total, asset.sha256.as_deref());
        if let Ok(value) = HeaderValue::from_str(&total.to_string()) { headers.insert(header::CONTENT_LENGTH, value); }
        return (StatusCode::OK, headers).into_response();
    }
    let (start, end, partial) = match range {
        Some(value) => match parse_byte_range(value, total) {
            Ok((start, end)) => (start, end, true),
            Err(_) => {
                let mut response = public_error(StatusCode::RANGE_NOT_SATISFIABLE, "invalid_range", "请求的字节范围无效");
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) { response.headers_mut().insert(header::CONTENT_RANGE, value); }
                return response;
            }
        },
        None if total <= 1024 * 1024 => (0, total.saturating_sub(1), false),
        None => {
            let mut response = public_error(StatusCode::RANGE_NOT_SATISFIABLE, "range_required", "视频文件请使用不超过 1 MiB 的 Range 分段下载");
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) { response.headers_mut().insert(header::CONTENT_RANGE, value); }
            return response;
        }
    };
    let length = if total == 0 { 0 } else { end.saturating_sub(start).saturating_add(1) };
    if length > 1024 * 1024 {
        let mut response = public_error(StatusCode::RANGE_NOT_SATISFIABLE, "range_too_large", "单次下载最多 1 MiB");
        if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) { response.headers_mut().insert(header::CONTENT_RANGE, value); }
        return response;
    }
    let mut headers = content_headers(&asset.mime_type, total, asset.sha256.as_deref());
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) { headers.insert(header::CONTENT_LENGTH, value); }
    if partial {
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) { headers.insert(header::CONTENT_RANGE, value); }
    }
    if head_only {
        return (if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK }, headers).into_response();
    }
    match assets.read_range(&task.provider_id, &task.account_id, asset_id, start, length as usize) {
        Ok((_asset, bytes)) => (if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK }, headers, Body::from(bytes)).into_response(),
        Err(message) => public_error(StatusCode::INTERNAL_SERVER_ERROR, "video_download_failed", message),
    }
}

/// GET /v1/videos/{id}/content.
pub async fn content(
    State(state): State<ServerState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    fake_mode: Option<Extension<bool>>,
) -> Response {
    if let Err(response) = public_video_gate(fake_acceptance_enabled(fake_mode.as_ref())) { return response; }
    serve_content(state, task_id, identity, headers, false).await
}

/// HEAD /v1/videos/{id}/content.
pub async fn content_head(
    State(state): State<ServerState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    fake_mode: Option<Extension<bool>>,
) -> Response {
    if let Err(response) = public_video_gate(fake_acceptance_enabled(fake_mode.as_ref())) { return response; }
    serve_content(state, task_id, identity, headers, true).await
}

/// Maps host lifecycle states to the stable public video-task vocabulary.
pub fn public_status(status: &Status) -> &'static str {
    match status {
        Status::Queued | Status::Submitting => "queued",
        Status::Processing => "in_progress",
        Status::CancelPending => "canceling",
        Status::Completed => "completed",
        Status::Failed => "failed",
        Status::Canceled => "canceled",
    }
}

/// Build the public, provider-neutral task view. Internal ownership and resource
/// identifiers are intentionally omitted from the response.
pub fn public_task(task: &Task) -> Value {
    let request = serde_json::from_str::<Value>(&task.request_json).unwrap_or(Value::Null);
    let model = request.get("model").and_then(Value::as_str).unwrap_or("unknown");
    let mut result = json!({
        "id": task.task_id,
        "object": "video",
        "model": model,
        "status": public_status(&task.status),
        "created_at": task.created_at.div_euclid(1000),
    });
    if task.status == Status::Completed {
        result["completed_at"] = json!(task.updated_at.div_euclid(1000));
    }
    if let Some(expires_at) = task.expires_at {
        result["expires_at"] = json!(expires_at.div_euclid(1000));
    }
    if task.status == Status::Failed {
        let code = task.error_code.as_deref().unwrap_or("video_generation_failed");
        let message = task.error_message.as_deref().unwrap_or("视频生成失败");
        result["error"] = json!({
            "code": safe_error_code(code),
            "message": plugin_host::redact_diagnostic(message).chars().take(512).collect::<String>(),
        });
    }
    result
}

fn safe_error_code(value: &str) -> &str {
    if !value.is_empty() && value.len() <= 64 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-') {
        value
    } else {
        "video_generation_failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::provider_media_tasks::Task;

    fn task(status: Status) -> Task {
        Task {
            task_id: "vid_test_123".into(),
            provider_id: "muse".into(),
            account_id: "account-secret".into(),
            media_kind: "video".into(),
            status,
            request_json: r#"{"model":"muse-video","prompt":"private prompt"}"#.into(),
            request_digest: "digest-secret".into(),
            idempotency_key: Some("idem-secret".into()),
            upstream_task_id: Some("upstream-secret".into()),
            resource_id: Some("resource-secret".into()),
            error_code: Some("provider_failed".into()),
            error_message: Some("provider failed".into()),
            cancel_requested: false,
            poll_attempts: 2,
            revision: 7,
            created_at: 1_800_000_000_123,
            updated_at: 1_800_000_060_999,
            expires_at: Some(1_800_086_400_000),
            api_key_id: None,
        }
    }

    #[test]
    fn multipart_fields_must_be_supported_and_unique() {
        let mut seen = HashSet::new();
        assert!(validate_multipart_field(&mut seen, "model").is_ok());
        assert!(validate_multipart_field(&mut seen, "prompt").is_ok());
        assert!(validate_multipart_field(&mut seen, "model").is_err());
        assert!(validate_multipart_field(&mut seen, "input_reference").is_err());
        assert!(validate_multipart_field(&mut seen, "unexpected").is_err());
    }

    #[test]
    fn multipart_limit_is_aggregate_and_checked_before_buffer_growth() {
        let mut first = Vec::new();
        let mut total = 0usize;
        append_multipart_chunk(&mut first, &mut total, &vec![b'a'; MAX_MULTIPART_BYTES - 8]).unwrap();
        assert_eq!(total, MAX_MULTIPART_BYTES - 8);
        let mut second = Vec::new();
        append_multipart_chunk(&mut second, &mut total, b"12345678").unwrap();
        assert_eq!(total, MAX_MULTIPART_BYTES);
        let before = second.len();
        assert!(append_multipart_chunk(&mut second, &mut total, b"x").is_err());
        assert_eq!(second.len(), before);
        assert_eq!(total, MAX_MULTIPART_BYTES);
    }

    #[test]
    fn public_video_routes_remain_fail_closed_until_fake_provider_acceptance() {
        assert!(!PUBLIC_VIDEO_API_ENABLED);
        assert!(public_video_gate(false).is_err());
        assert!(public_video_gate(true).is_ok(), "the test-only fake provider gate should be injectable");
    }

    // Database/store simulation only: this deliberately does not claim to exercise
    // Wasmtime, the Native Helper process, or the public HTTP router.
    #[test]
    fn fake_provider_database_lifecycle_survives_restart_without_resubmission_and_serves_ranges() {
        use crate::server::db::{
            Db,
            provider_media_assets::Store as AssetStore,
            provider_media_tasks::{Create, Store as TaskStore},
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("a2a-fake-provider-{nonce}"));
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open(&root.join("gateway.db")).unwrap();
        let tasks = TaskStore::new(db.clone());
        let assets = AssetStore::new(db.clone()).unwrap();
        let submissions = AtomicUsize::new(0);

        let create = |task_id: &str| Create {
            task_id: task_id.into(), provider_id: "muse".into(), account_id: "acct-A".into(),
            media_kind: "video".into(), request_json: r#"{"model":"fake-video","prompt":"acceptance"}"#.into(),
            request_digest: "fake-request-digest".into(), idempotency_key: Some("fake-idempotency".into()),
            api_key_id: Some("key:acceptance".into()), now: 100, expires_at: None,
        };
        let first = tasks.create(create("fake-task-1")).unwrap();
        if first.task_id == "fake-task-1" {
            submissions.fetch_add(1, Ordering::SeqCst);
            let processing = tasks.advance("muse", "acct-A", &first.task_id, first.revision,
                Status::Processing, Some("fake-upstream-1"), None, None, None, 110).unwrap();
            assert_eq!(processing.status, Status::Processing);
        }
        let retry = tasks.create(create("fake-task-retry")).unwrap();
        if retry.task_id == "fake-task-retry" { submissions.fetch_add(1, Ordering::SeqCst); }
        assert_eq!(retry.task_id, first.task_id);
        assert_eq!(submissions.load(Ordering::SeqCst), 1);

        // Simulate host restart: upstream-backed work remains recoverable and is never resubmitted.
        assert_eq!(tasks.recover_interrupted("muse", 200, 100).unwrap(), (0, 0));
        let recovered = tasks.list_recoverable_for_account_kind("muse", "acct-A", "video", 10).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].upstream_task_id.as_deref(), Some("fake-upstream-1"));
        assert_eq!(submissions.load(Ordering::SeqCst), 1);

        let asset = assets.begin("muse", "acct-A", &first.task_id, "video", "video/mp4", 210, None).unwrap();
        let bytes: &[u8] = &[0, 0, 0, 24, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', b'F', b'A', b'K', b'E', b'-', b'M', b'P', b'4', b'-', b'D', b'A', b'T', b'A'];
        assets.append("muse", "acct-A", &asset.resource_id, 0, bytes).unwrap();
        // The acceptance path must use the same atomic host operation as the
        // production Native Helper bridge: asset sealing and task completion
        // commit together, rather than exposing a sealed-but-uncompleted window.
        let completed_asset = assets.seal_and_complete("muse", "acct-A", &asset.resource_id).unwrap();
        assert_eq!(completed_asset.state, "sealed");
        assert_eq!(completed_asset.byte_length, Some(bytes.len() as u64));
        let completed = tasks.get("muse", "acct-A", &first.task_id).unwrap().unwrap();
        assert_eq!(completed.status, Status::Completed);
        assert_eq!(completed.resource_id.as_deref(), Some(asset.resource_id.as_str()));
        // A retried seal is idempotent and must not create another resource/task.
        let retried_asset = assets.seal_and_complete("muse", "acct-A", &asset.resource_id).unwrap();
        assert_eq!(retried_asset.resource_id, completed_asset.resource_id);
        assert_eq!(retried_asset.sha256, completed_asset.sha256);
        let (download, range) = assets.read_range("muse", "acct-A", &asset.resource_id, 4, 8).unwrap();
        assert_eq!(download.byte_length, Some(bytes.len() as u64));
        assert_eq!(range, b"ftypisom");
        assert!(tasks.get_by_api_key_and_idempotency(
            "key:other", "muse", "video", "fake-idempotency",
        ).unwrap().is_none());
        assert_eq!(tasks.get_by_api_key_and_idempotency(
            "key:acceptance", "muse", "video", "fake-idempotency",
        ).unwrap().unwrap().status, Status::Completed);
        // Public task lookup and cancellation use the same owner boundary even
        // when another key could otherwise access the same provider/account.
        assert!(tasks.get_by_api_key("key:other", &first.task_id).unwrap().is_none());
        assert!(tasks.request_cancel_by_api_key("key:other", &first.task_id, 230).is_err());
        assert_eq!(tasks.get_by_api_key("key:acceptance", &first.task_id).unwrap().unwrap().status, Status::Completed);

        drop(assets);
        drop(tasks);
        drop(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn if_none_match_supports_strong_weak_lists_and_wildcard_tags() {
        assert!(if_none_match_matches("\"abc123\"", "abc123"));
        assert!(if_none_match_matches("W/\"abc123\"", "abc123"));
        assert!(if_none_match_matches("\"older\", W/\"abc123\"", "abc123"));
        assert!(if_none_match_matches("*", "abc123"));
        assert!(!if_none_match_matches("\"older\"", "abc123"));
        assert!(!if_none_match_matches("W/\"abc123x\"", "abc123"));
        assert!(!if_none_match_matches("abc123", "abc123"));
        assert!(!if_none_match_matches("\"\"abc123\"\"", "abc123"));
        assert!(!if_none_match_matches("", "abc123"));
    }

    #[test]
    fn if_none_match_keeps_commas_inside_quoted_entity_tags() {
        assert!(!if_none_match_matches("\"prefix,abc123\"", "abc123"));
        assert!(if_none_match_matches("\"older,tag\", W/\"abc123\"", "abc123"));
        assert!(!if_none_match_matches("\"unterminated, W/\"abc123\"", "abc123"));
    }
    #[test]
    fn size_aliases_map_to_supported_muse_aspect_hints() {
        assert_eq!(size_to_aspect("1280x720"), Some("16:9"));
        assert_eq!(size_to_aspect("720x1280"), Some("9:16"));
        assert_eq!(size_to_aspect("1024x1024"), Some("1:1"));
        assert_eq!(size_to_aspect("640x480"), None);
    }

    #[test]
    fn byte_ranges_are_single_and_bounded() {
        assert_eq!(parse_byte_range("bytes=0-9", 100), Ok((0, 9)));
        assert_eq!(parse_byte_range("bytes=90-", 100), Ok((90, 99)));
        assert_eq!(parse_byte_range("bytes=-10", 100), Ok((90, 99)));
        assert_eq!(parse_byte_range("bytes=-500", 100), Ok((0, 99)));
        assert_eq!(parse_byte_range("bytes=10-500", 100), Ok((10, 99)));
        assert!(parse_byte_range("bytes=0-9,20-29", 100).is_err());
        assert!(parse_byte_range("bytes=100-", 100).is_err());
        assert!(parse_byte_range("bytes=9-8", 100).is_err());
        assert!(parse_byte_range("bytes=-0", 100).is_err());
        assert!(parse_byte_range("bytes=-1", 0).is_err());
        assert!(parse_byte_range("bytes=0-", 0).is_err());
        assert!(parse_byte_range("bytes=18446744073709551616-", 100).is_err());
        assert!(parse_byte_range("bytes=-18446744073709551616", 100).is_err());
    }

    #[test]
    fn if_range_controls_whether_range_is_applied() {
        let range = Some("bytes=10-19");
        assert_eq!(select_range(range, None, Some("abc123")), range);
        assert_eq!(select_range(range, Some("\"abc123\""), Some("abc123")), range);
        assert_eq!(select_range(range, Some("W/\"abc123\""), Some("abc123")), None);
        assert_eq!(select_range(range, Some("\"stale\""), Some("abc123")), None);
        assert_eq!(select_range(range, Some("\"abc123\""), None), None);
        assert_eq!(select_range(range, Some(""), Some("abc123")), None);
        assert_eq!(select_range(None, Some("\"abc123\""), Some("abc123")), None);
    }

    #[test]
    fn if_range_requires_an_exact_strong_digest_etag() {
        assert!(if_range_matches("\"abc123\"", "abc123"));
        assert!(!if_range_matches("W/\"abc123\"", "abc123"));
        assert!(!if_range_matches("\"older\"", "abc123"));
        assert!(!if_range_matches("abc123", "abc123"));
        assert!(!if_range_matches("Mon, 01 Jan 2024 00:00:00 GMT", "abc123"));
        assert!(!if_range_matches("*", "abc123"));
    }

    #[test]
    fn media_content_headers_are_private_and_prevent_sniffing() {
        let headers = content_headers("video/mp4", 1234, Some("abc123"));
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "video/mp4");
        assert_eq!(headers.get(header::ACCEPT_RANGES).unwrap(), "bytes");
        assert_eq!(headers.get(header::ETAG).unwrap(), "\"abc123\"");
        assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    }

    #[test]
    fn only_persisted_key_identity_can_own_public_tasks() {
        let key = ApiKeyIdentity { id: "key-123".into(), source: "key".into(), ..Default::default() };
        assert_eq!(api_key_owner(&key).unwrap(), "key:key-123");
        let env = ApiKeyIdentity { source: "env".into(), ..Default::default() };
        assert_eq!(api_key_owner(&env).unwrap(), "env");
        let none = ApiKeyIdentity { source: "none".into(), ..Default::default() };
        assert!(api_key_owner(&none).is_err());
    }

    #[test]
    fn maps_all_public_lifecycle_states() {
        assert_eq!(public_status(&Status::Queued), "queued");
        assert_eq!(public_status(&Status::Processing), "in_progress");
        assert_eq!(public_status(&Status::CancelPending), "canceling");
        assert_eq!(public_status(&Status::Completed), "completed");
        assert_eq!(public_status(&Status::Failed), "failed");
        assert_eq!(public_status(&Status::Canceled), "canceled");
    }

    #[test]
    fn public_view_omits_internal_ownership_and_submission_secrets() {
        let view = public_task(&task(Status::Processing));
        let serialized = view.to_string();
        for forbidden in ["account-secret", "digest-secret", "idem-secret", "upstream-secret", "resource-secret", "private prompt", "provider_id", "account_id", "request_json", "revision"] {
            assert!(!serialized.contains(forbidden), "leaked {forbidden}");
        }
        assert_eq!(view["id"], "vid_test_123");
        assert_eq!(view["object"], "video");
        assert_eq!(view["model"], "muse-video");
        assert_eq!(view["status"], "in_progress");
        assert_eq!(view["created_at"], 1_800_000_000i64);
        assert_eq!(view["expires_at"], 1_800_086_400i64);
        assert!(view.get("completed_at").is_none());
        assert!(view.get("error").is_none());
    }

    #[test]
    fn completed_view_has_completion_time_but_no_error() {
        let view = public_task(&task(Status::Completed));
        assert_eq!(view["status"], "completed");
        assert_eq!(view["completed_at"], 1_800_000_060i64);
        assert!(view.get("error").is_none());
    }

    #[test]
    fn failed_view_contains_sanitized_error_only() {
        let mut value = task(Status::Failed);
        value.error_code = Some("bad code with spaces".into());
        value.error_message = Some("failure".into());
        let view = public_task(&value);
        assert_eq!(view["error"]["code"], "video_generation_failed");
        assert_eq!(view["error"]["message"], "failure");
        value.error_code = Some(String::new());
        assert_eq!(public_task(&value)["error"]["code"], "video_generation_failed");
    }
}
