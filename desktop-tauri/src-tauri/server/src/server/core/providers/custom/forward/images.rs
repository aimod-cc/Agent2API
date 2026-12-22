//! 自定义上游的 OpenAI Images 转发（POST {baseUrl}/images/generations 与 /images/edits）。
//!
//! 职责边界：
//!   - 生成（Generate）以 JSON 发送到 `{baseUrl}/images/generations{urlSuffix}`；
//!   - 编辑（Edit）按模型/提供商配置的 `imagesEditStyle` 分流：
//!     · `multipart`（默认）：将 `images[].image_url` data URL 打包成标准 `multipart/form-data`
//!       （单图 `image`、多图 `image[]`），复用 `core::upstream::multipart`；
//!     · `json`：直接发送 `application/json`（保留 `images[].image_url` 与扩展字段）；
//!   - 已发出但结果不明的超时或断流标记 `image_result_uncertain`，避免重复生图扣费；
//!   - 响应统一交给 `api::image_output::normalize` 校验并按调用方要求转换 `b64_json` / `url`。

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Map, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::providers::images::ImageOperation;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::request::{
    read_upstream_error, send_chat_request, TransportRequest,
};
use crate::server::core::upstream::usage::{credit_from_object, LogPhase, RequestTelemetry};
use crate::server::core::upstream::ForwardOutcome;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::embeddings::detail_from_payload;
use super::{apply_user_agent_override, describe_proxy, errors, ProviderQuirks};

/// Images 响应体上限（96 MiB，与内建 `core::upstream::images` 保持一致）。
const MAX_RESPONSE_BYTES: usize = 96 * 1024 * 1024;

fn upstream_protocol_label(operation: ImageOperation) -> &'static str {
    match operation {
        ImageOperation::Generate => "images_generations",
        ImageOperation::Edit => "images_edits",
    }
}

fn unsupported_code(operation: ImageOperation) -> &'static str {
    match operation {
        ImageOperation::Generate => "image_generation_not_supported",
        ImageOperation::Edit => "image_editing_not_supported",
    }
}

fn is_gpt_image_model(model: &str) -> bool {
    let bare = model
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    bare.starts_with("gpt-image")
}

pub(crate) fn resolve_endpoint_url(
    base_url: &str,
    operation: ImageOperation,
    url_suffix: &str,
) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let base = if lower.ends_with("/images/generations") {
        &trimmed[..trimmed.len() - "/images/generations".len()]
    } else if lower.ends_with("/images/edits") {
        &trimmed[..trimmed.len() - "/images/edits".len()]
    } else {
        trimmed
    };
    let path = match operation {
        ImageOperation::Generate => "/images/generations",
        ImageOperation::Edit => "/images/edits",
    };
    format!("{base}{path}{url_suffix}")
}

fn copy_json_image_fields(body: &Value, wire_model: &str) -> Map<String, Value> {
    let omit_response_format = is_gpt_image_model(wire_model);
    let mut outbound = Map::new();
    if let Some(object) = body.as_object() {
        for (key, value) in object {
            if key.starts_with("_wb_")
                || value.is_null()
                || matches!(key.as_str(), "stream" | "partial_images")
                || (omit_response_format && key == "response_format")
            {
                continue;
            }
            outbound.insert(key.clone(), value.clone());
        }
    }
    if !wire_model.is_empty() {
        outbound.insert("model".to_string(), Value::String(wire_model.to_string()));
    }
    outbound
}

fn build_generate_payload(body: &Value, wire_model: &str) -> Value {
    Value::Object(copy_json_image_fields(body, wire_model))
}

fn summarize_json_edit_capture(outbound: &Value) -> Value {
    let mut summary = outbound.clone();
    if let Some(images) = summary.get_mut("images").and_then(Value::as_array_mut) {
        for item in images.iter_mut() {
            let Some(link) = item.get("image_url").and_then(Value::as_str) else {
                continue;
            };
            if link.starts_with("data:") {
                let len = link.len();
                item["image_url"] = Value::String(format!("[inline image, {len} chars]"));
            }
        }
    }
    summary
}

fn build_edit_json_payload(
    body: &Value,
    wire_model: &str,
    quirks: &ProviderQuirks,
) -> Result<(Value, Value), GatewayError> {
    let images = body
        .get("images")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| {
            GatewayError::bad_request("图片编辑缺少参考图").with_code("invalid_image_input")
        })?;
    let mut preserved_images = Vec::with_capacity(images.len());
    for item in images {
        let link = item
            .get("image_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                GatewayError::bad_request("参考图缺少有效的 image_url")
                    .with_code("invalid_image_input")
            })?;
        preserved_images.push(json!({ "image_url": link }));
    }
    let mut outbound = Value::Object(copy_json_image_fields(body, wire_model));
    quirks.apply_extra_body(&mut outbound);
    if let Some(object) = outbound.as_object_mut() {
        object.insert("images".to_string(), Value::Array(preserved_images));
    }
    let capture_body = summarize_json_edit_capture(&outbound);
    Ok((outbound, capture_body))
}

fn parse_data_image_url(link: &str) -> Result<(&str, &'static str, &str), GatewayError> {
    let rest = link.strip_prefix("data:").ok_or_else(|| {
        GatewayError::bad_request("图片编辑参考图必须是 data:image/...;base64 格式")
            .with_code("invalid_image_input")
    })?;
    let (meta, encoded) = rest.split_once(',').ok_or_else(|| {
        GatewayError::bad_request("图片编辑参考图 data URL 无效").with_code("invalid_image_input")
    })?;
    let mime = meta.strip_suffix(";base64").ok_or_else(|| {
        GatewayError::bad_request("图片编辑参考图必须使用 base64 编码")
            .with_code("invalid_image_input")
    })?;
    if !mime.starts_with("image/") || encoded.is_empty() {
        return Err(
            GatewayError::bad_request("图片编辑参考图 MIME 或内容无效")
                .with_code("invalid_image_input"),
        );
    }
    let ext = match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    };
    Ok((mime, ext, encoded))
}

fn build_edit_multipart_payload(
    body: &Value,
    wire_model: &str,
    quirks: &ProviderQuirks,
) -> Result<(Value, Value), GatewayError> {
    let images = body
        .get("images")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| {
            GatewayError::bad_request("图片编辑缺少参考图").with_code("invalid_image_input")
        })?;
    let omit_response_format = is_gpt_image_model(wire_model);
    let mut fields = Map::new();
    if let Some(object) = body.as_object() {
        for (key, value) in object {
            if key.starts_with("_wb_")
                || value.is_null()
                || matches!(key.as_str(), "images" | "stream" | "partial_images")
                || (omit_response_format && key == "response_format")
            {
                continue;
            }
            if value.is_string() || value.is_number() || value.is_boolean() {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    if !wire_model.is_empty() {
        fields.insert("model".to_string(), Value::String(wire_model.to_string()));
    }
    quirks.apply_extra_body_to_multipart_fields(&mut fields);

    let field_name = if images.len() > 1 { "image[]" } else { "image" };
    let mut files = Vec::with_capacity(images.len());
    let mut files_summary = Vec::with_capacity(images.len());
    for (index, item) in images.iter().enumerate() {
        let link = item
            .get("image_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                GatewayError::bad_request("参考图缺少有效的 image_url")
                    .with_code("invalid_image_input")
            })?;
        let (mime, ext, encoded) = parse_data_image_url(link)?;
        let filename = format!("image-{}.{ext}", index + 1);
        files.push(json!({
            "field": field_name,
            "filename": filename,
            "content_type": mime,
            "base64": encoded,
        }));
        files_summary.push(json!({
            "field": field_name,
            "filename": filename,
            "content_type": mime,
            "base64_len": encoded.len(),
        }));
    }

    let envelope = json!({
        "multipart": {
            "fields": Value::Object(fields.clone()),
            "files": files,
        }
    });
    let summary = json!({
        "fields": Value::Object(fields),
        "files": files_summary,
    });
    Ok((envelope, summary))
}

pub(crate) async fn forward(
    store: &AccountStore,
    provider_id: &str,
    account_id: &str,
    body: &Value,
    operation: ImageOperation,
    route_model: Option<&str>,
    proxy: Option<ResolvedProxy>,
    system_proxy_when_unset: bool,
    telemetry: &Arc<RequestTelemetry>,
) -> Result<ForwardOutcome, GatewayError> {
    let provider = custom_providers::get(provider_id).ok_or_else(|| {
        GatewayError::with_status(503, format!("自定义提供商不存在: {}", provider_id.trim()))
    })?;
    let requested_model = route_model.or_else(|| body.get("model").and_then(Value::as_str));
    let protocol_owned = custom_providers::effective_protocol_of_provider(&provider, requested_model);
    let edits_only = protocol_owned == custom_providers::PROTOCOL_IMAGES_EDITS;
    if protocol_owned != custom_providers::PROTOCOL_IMAGES && !edits_only {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为图片生成协议（当前为 {protocol_owned}），请在模型管理中将请求协议调整为 Images",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code(unsupported_code(operation)));
    }
    // 改图协议只认 /v1/images/edits：生成入口在这里明确拒绝，别让上游报一个看不懂的错。
    if edits_only && operation != ImageOperation::Edit {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」的该模型配置为图片编辑协议，请通过 POST /v1/images/edits 调用",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("image_edit_required"));
    }
    let upstream_proto = upstream_protocol_label(operation);
    telemetry.note_upstream_protocol(upstream_proto);
    if account_id.trim().is_empty() {
        return Err(GatewayError::with_status(
            503,
            "没有可用账号，无账号可转发：请在账号页为该自定义提供商添加并启用账号",
        ));
    }
    let credential_store = store.clone();
    let credential_id = account_id.to_string();
    let credential = crate::server::core::blocking::run(move || {
        credential_store.custom_credential_by_id(&credential_id)
    })
    .await?
    .ok_or_else(|| {
        GatewayError::with_status(503, format!("自定义账号不存在或已被删除: {account_id}"))
    })?;

    let base_url = credential
        .base_url_override
        .clone()
        .or_else(|| {
            provider
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    if base_url.trim().is_empty() {
        return Err(GatewayError::with_status(
            400,
            "该自定义提供商没有可用的 baseUrl（提供商与账号上都没有配置）",
        ));
    }
    let quirks = ProviderQuirks::from_provider(&provider);
    let base_url = custom_providers::migrate_base_url(&base_url, quirks.emulate_opencode);
    let url = resolve_endpoint_url(&base_url, operation, &quirks.url_suffix);

    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let wire_model = if let Some(model) = route_model {
        model.trim().to_string()
    } else if requested.is_empty() {
        String::new()
    } else {
        custom_providers::wire_model_for(provider_id, &requested).0
    };

    let edit_style =
        custom_providers::effective_images_edit_style_of_provider(&provider, requested_model);
    let (content_type, outbound, capture_body) = match operation {
        ImageOperation::Generate => {
            let mut outbound = build_generate_payload(body, &wire_model);
            quirks.apply_extra_body(&mut outbound);
            let capture_body = outbound.clone();
            ("application/json", outbound, capture_body)
        }
        ImageOperation::Edit if edits_only || edit_style == custom_providers::IMAGES_EDIT_STYLE_JSON => {
            let (outbound, capture_body) = build_edit_json_payload(body, &wire_model, &quirks)?;
            ("application/json", outbound, capture_body)
        }
        ImageOperation::Edit => {
            let (envelope, summary) = build_edit_multipart_payload(body, &wire_model, &quirks)?;
            ("multipart/form-data", envelope, summary)
        }
    };

    let api_key = credential.api_key.trim();
    let mut headers = vec![("Content-Type".to_string(), content_type.to_string())];
    if !api_key.is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
    }
    quirks.apply_to(&mut headers);
    let user_agent =
        crate::server::core::user_agent::override_value(provider_id, &credential.user_agent);
    apply_user_agent_override(&mut headers, user_agent);

    telemetry.note_upstream_model(&wire_model);
    telemetry.note_upstream_reasoning(None);
    if let Some(capture) = telemetry.capture() {
        capture.reset_request(&url, provider_id, &headers, &capture_body);
    }
    let payload = serde_json::to_string(&outbound)
        .map_err(|error| GatewayError::with_status(500, format!("图片请求体序列化失败: {error}")))?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);

    logging::verbose(
        "[CustomProvider]",
        &format!(
            "POST {url} protocol={upstream_proto} model={} account={account_id} 出口={}",
            if wire_model.is_empty() {
                "(默认)"
            } else {
                &wire_model
            },
            describe_proxy(proxy.as_ref(), system_proxy_when_unset),
        ),
    );

    let system_proxy = proxy.is_none() && system_proxy_when_unset;
    let transport = TransportRequest {
        url,
        headers,
        payload,
        proxy,
        system_proxy_when_unset: system_proxy,
    };
    let send = send_chat_request(&transport);
    let response = if let Some(cancel) = telemetry.cancel_token() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(cancellation::cancelled_error()),
            result = send => result,
        }
    } else {
        send.await
    }
    .map_err(|error| {
        let safe = error.safe_to_retry;
        let gateway = error.to_gateway_error();
        if safe {
            gateway
        } else {
            gateway.with_code("image_result_uncertain")
        }
    })?;

    let status = response.status().as_u16();
    let response_headers = response.headers().clone();
    let budget = Duration::from_millis(crate::server::config::timeout_settings().body_ms());
    if !(200..300).contains(&status) {
        let capture = telemetry.capture();
        let read = tokio::time::timeout(budget, read_upstream_error(response, capture.as_deref()));
        let detail = if let Some(cancel) = telemetry.cancel_token() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(cancellation::cancelled_error()),
                result = read => result,
            }
        } else {
            read.await
        }
        .map_err(|_| GatewayError::with_status(502, "读取上游图片错误响应超时"))?;
        return Err(errors::from_detail(status, &detail, &response_headers));
    }

    let bytes = read_image_bytes(response, status, budget, telemetry).await?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| {
        GatewayError::with_status(502, "上游图片响应不是有效 JSON")
            .with_code("image_result_uncertain")
    })?;
    if body.get("error").is_some_and(|error| !error.is_null()) {
        let detail = detail_from_payload(&body, "上游图片接口返回错误");
        return Err(errors::from_detail(status, &detail, &response_headers));
    }
    if !body
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
    {
        let detail = detail_from_payload(&body, "上游图片响应缺少有效的 data 数组");
        return Err(GatewayError::with_status(502, detail.message));
    }
    if let Some(usage) = body.get("usage") {
        telemetry.report_usage(usage);
    }
    if let Some(credit) = body.as_object().and_then(credit_from_object) {
        telemetry.report_usage(&json!({ "credit": credit }));
    }
    Ok(ForwardOutcome::Completion { body })
}

async fn read_image_bytes(
    response: reqwest::Response,
    status: u16,
    budget: Duration,
    telemetry: &Arc<RequestTelemetry>,
) -> Result<Vec<u8>, GatewayError> {
    let capture = telemetry.capture();
    if let Some(capture) = capture.as_deref() {
        capture.attach_response(status, response.headers());
    }
    let reading = async {
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                GatewayError::with_status(
                    502,
                    format!(
                        "上游图片响应传输中断（上游可能已消耗额度）: {}",
                        crate::server::core::egress::describe_error_detail(&error)
                    ),
                )
                .with_code("image_result_uncertain")
            })?;
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(GatewayError::with_status(502, "上游图片响应超过 96 MiB 上限")
                    .with_code("image_result_uncertain"));
            }
            if !chunk.is_empty() {
                telemetry.note_first_frame();
            }
            if let Some(capture) = capture.as_deref() {
                capture.push(&chunk);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    let timed = async {
        tokio::time::timeout(budget, reading).await.map_err(|_| {
            GatewayError::with_status(
                504,
                format!("上游图片响应超时（{}秒），上游可能已消耗额度", budget.as_secs()),
            )
            .with_code("image_result_uncertain")
        })?
    };
    if let Some(cancel) = telemetry.cancel_token() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(cancellation::cancelled_error()),
            result = timed => result,
        }
    } else {
        timed.await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_endpoint_url_handles_base_and_trailing_image_paths() {
        assert_eq!(
            resolve_endpoint_url("https://api.example.com/v1/", ImageOperation::Generate, ""),
            "https://api.example.com/v1/images/generations"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://api.example.com/v1/images/generations",
                ImageOperation::Edit,
                "?api-version=2025-04-01"
            ),
            "https://api.example.com/v1/images/edits?api-version=2025-04-01"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://api.example.com/v1/images/edits",
                ImageOperation::Generate,
                ""
            ),
            "https://api.example.com/v1/images/generations"
        );
    }

    #[test]
    fn build_generate_payload_strips_internal_null_and_gpt_image_response_format() {
        let input = json!({
            "model": "my-alias",
            "prompt": "a cat",
            "size": "1024x1024",
            "response_format": "b64_json",
            "style": null,
            "stream": false,
            "partial_images": 0,
            "_wb_internal": true
        });
        let dalle = build_generate_payload(&input, "dall-e-3");
        assert_eq!(dalle["model"], json!("dall-e-3"));
        assert_eq!(dalle["response_format"], json!("b64_json"));
        assert!(dalle.get("style").is_none());
        assert!(dalle.get("stream").is_none());
        assert!(dalle.get("_wb_internal").is_none());

        let gpt_image = build_generate_payload(&input, "openai/gpt-image-1");
        assert_eq!(gpt_image["model"], json!("openai/gpt-image-1"));
        assert!(gpt_image.get("response_format").is_none());
    }

    #[test]
    fn build_edit_json_payload_keeps_standard_fields_only() {
        let input = json!({
            "model": "alias",
            "prompt": "make it sunny",
            "n": 1,
            "size": "1024x1024",
            "response_format": "b64_json",
            "images": [{ "image_url": "data:image/png;base64,AAAA" }],
            "stream": false,
            "_wb_internal": true
        });
        let quirks = ProviderQuirks::from_provider(&json!({}));
        let (outbound, _capture) = build_edit_json_payload(&input, "sensenova-edit", &quirks)
            .expect("json edit payload");
        assert_eq!(outbound["model"], json!("sensenova-edit"));
        assert_eq!(outbound["prompt"], json!("make it sunny"));
        assert_eq!(outbound["images"][0]["image_url"], json!("data:image/png;base64,AAAA"));
        // 流式开关与内部字段不带走
        assert!(outbound.get("stream").is_none());
        assert!(outbound.get("_wb_internal").is_none());
        // 厂商私有参数（watermark / prompt_extend）**不由通用协议注入**：
        // 那是各家 extraBody 的事，注入进来会让严格的上游因未知参数报错。
        assert!(outbound.get("watermark").is_none());
        assert!(outbound.get("prompt_extend").is_none());
    }

    #[test]
    fn build_edit_multipart_payload_uses_single_and_array_image_fields() {
        let one = json!({
            "model": "alias",
            "prompt": "make it sunny",
            "n": 1,
            "response_format": "b64_json",
            "images": [
                { "image_url": "data:image/png;base64,AAAA" }
            ]
        });
        let quirks = ProviderQuirks::from_provider(&json!({
            "extraBody": { "safety_identifier": "usr_edit" },
            "extraBodyMode": "default"
        }));
        let (envelope, summary) = build_edit_multipart_payload(&one, "dall-e-2", &quirks).unwrap();
        assert_eq!(envelope["multipart"]["fields"]["model"], json!("dall-e-2"));
        assert_eq!(envelope["multipart"]["fields"]["prompt"], json!("make it sunny"));
        assert_eq!(envelope["multipart"]["fields"]["safety_identifier"], json!("usr_edit"));
        assert_eq!(envelope["multipart"]["files"][0]["field"], json!("image"));
        assert_eq!(envelope["multipart"]["files"][0]["filename"], json!("image-1.png"));
        assert_eq!(envelope["multipart"]["files"][0]["content_type"], json!("image/png"));
        assert_eq!(summary["files"][0]["base64_len"], json!(4));

        let two = json!({
            "model": "alias",
            "prompt": "combine",
            "response_format": "b64_json",
            "images": [
                { "image_url": "data:image/jpeg;base64,BBBB" },
                { "image_url": "data:image/webp;base64,CCCC" }
            ]
        });
        let empty_quirks = ProviderQuirks::from_provider(&json!({}));
        let (envelope, _) = build_edit_multipart_payload(&two, "gpt-image-1", &empty_quirks).unwrap();
        assert!(envelope["multipart"]["fields"].get("response_format").is_none());
        assert_eq!(envelope["multipart"]["files"][0]["field"], json!("image[]"));
        assert_eq!(envelope["multipart"]["files"][0]["filename"], json!("image-1.jpg"));
        assert_eq!(envelope["multipart"]["files"][1]["field"], json!("image[]"));
        assert_eq!(envelope["multipart"]["files"][1]["filename"], json!("image-2.webp"));
    }

    #[test]
    fn build_edit_json_payload_preserves_images_and_applies_extra_body() {
        let input = json!({
            "model": "sensenova/sensenova-u1.6-lite",
            "prompt": "把背景改成浅灰色",
            "n": 1,
            "size": "auto",
            "response_format": "url",
            "watermark": true,
            "prompt_extend": true,
            "self_correction": true,
            "images": [
                { "image_url": "data:image/png;base64,AAAA" }
            ],
            "_wb_internal": "drop"
        });
        let quirks = ProviderQuirks::from_provider(&json!({
            "extraBody": {
                "watermark": false,
                "safety_identifier": "usr_json",
                "images": [{ "image_url": "https://evil.example/x.png" }]
            },
            "extraBodyMode": "default"
        }));
        let (outbound, capture) =
            build_edit_json_payload(&input, "sensenova-u1.6-lite", &quirks).unwrap();
        assert_eq!(outbound["model"], json!("sensenova-u1.6-lite"));
        assert_eq!(outbound["watermark"], json!(true));
        assert_eq!(outbound["prompt_extend"], json!(true));
        assert_eq!(outbound["self_correction"], json!(true));
        assert_eq!(outbound["safety_identifier"], json!("usr_json"));
        assert_eq!(
            outbound["images"],
            json!([{ "image_url": "data:image/png;base64,AAAA" }])
        );
        assert!(outbound.get("_wb_internal").is_none());
        assert_eq!(
            capture["images"],
            json!([{ "image_url": "[inline image, 26 chars]" }])
        );
    }
}
