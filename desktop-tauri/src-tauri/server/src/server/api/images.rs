//! OpenAI Images 生成与编辑入口；鉴权、模型绑定、账号重试与记账复用网关主链。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::key_scope::{self, KeyScope};
use crate::server::core::providers::{catalog, images as image_models};
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors::GatewayError;
use crate::server::{logging, ServerState};

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{self, RecordContext};

pub use super::image_assets::download;

pub(super) fn parameter_supported(field: &str) -> bool {
    matches!(
        field,
        "model"
            | "prompt"
            | "n"
            | "size"
            | "response_format"
            | "output_format"
            | "output_compression"
            | "quality"
            | "style"
            | "background"
            | "moderation"
            | "user"
            | "stream"
            | "partial_images"
    )
}

fn codar_parameters(payload: &Value) -> bool {
    ["resolution", "image_urls", "mask_url"].iter().any(|key| payload.get(*key).is_some())
        || payload["size"].as_str().is_some_and(|size| size.contains(':'))
}

fn validate_codar_url(value: &Value) -> Result<(), GatewayError> {
    let raw = value.as_str().filter(|raw| raw.len() <= 8192 && !raw.chars().any(char::is_control))
        .ok_or_else(|| GatewayError::bad_request("科搭参考图必须是有效的 HTTPS 链接"))?;
    let url = url::Url::parse(raw).map_err(|_| GatewayError::bad_request("科搭参考图链接无效"))?;
    if url.scheme() != "https" || url.host_str().is_none() || !url.username().is_empty()
        || url.password().is_some() || url.fragment().is_some()
    {
        return Err(GatewayError::bad_request("科搭参考图链接不能带用户凭据或片段"));
    }
    // DNS、公网地址和真实图片内容由插件内既有 resource.fetch_public 再核，不在此处直连下载。
    Ok(())
}

pub(super) fn validate(
    payload: &mut Value,
    operation: image_models::ImageOperation,
) -> Result<(), GatewayError> {
    validate_parameters(payload, operation, false, false)
}

fn validate_basic(
    payload: &Value,
    operation: image_models::ImageOperation,
) -> Result<(), GatewayError> {
    if !payload.is_object() {
        return Err(GatewayError::bad_request("请求体必须是 JSON 对象"));
    }
    let prompt = payload
        .get("prompt")
        .and_then(Value::as_str)
        .filter(|prompt| !prompt.trim().is_empty())
        .ok_or_else(|| GatewayError::bad_request("prompt 必须是非空字符串"))?;
    if prompt.chars().count() > 32_000 {
        return Err(GatewayError::bad_request("prompt 最多 32000 个字符"));
    }
    if payload
        .get("model")
        .is_some_and(|model| !model.is_string() && !model.is_null())
    {
        return Err(GatewayError::bad_request("model 必须是字符串"));
    }
    if payload
        .get("stream")
        .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
    {
        return Err(GatewayError::bad_request(
            "当前图片生成仅支持非流式响应，请使用 stream=false",
        ));
    }
    if payload
        .get("partial_images")
        .is_some_and(|value| !value.is_null() && value.as_u64() != Some(0))
    {
        return Err(GatewayError::bad_request(
            "当前图片生成不支持 partial_images",
        ));
    }
    let editing = operation == image_models::ImageOperation::Edit;
    if payload.get("image").is_some() || (!editing && payload.get("images").is_some()) {
        return Err(GatewayError::bad_request(
            "参考图请通过 /v1/images/edits 上传 image 文件或 JSON images[].image_url",
        ));
    }
    if editing
        && !payload
            .get("images")
            .and_then(Value::as_array)
            .is_some_and(|images| !images.is_empty() && images.len() <= 16)
    {
        return Err(GatewayError::bad_request("图片编辑需要 1 到 16 张参考图"));
    }
    Ok(())
}

fn validate_parameters(
    payload: &mut Value,
    operation: image_models::ImageOperation,
    codar: bool,
    custom_passthrough: bool,
) -> Result<(), GatewayError> {
    validate_basic(payload, operation)?;
    let n = match payload.get("n").filter(|n| !n.is_null()) {
        Some(n) => n
            .as_u64()
            .filter(|n| (1..=10).contains(n))
            .ok_or_else(|| GatewayError::bad_request("n 必须是 1 到 10 之间的整数"))?,
        None => 1,
    };
    payload["n"] = json!(n);
    for (field, values) in [
        ("response_format", &["b64_json", "url"][..]),
        ("output_format", &["png", "jpeg", "webp"][..]),
    ] {
        if let Some(value) = payload.get(field).filter(|value| !value.is_null()) {
            if !value.as_str().is_some_and(|value| values.contains(&value)) {
                return Err(GatewayError::bad_request(format!(
                    "{field} 必须是 {}",
                    values.join(" 或 ")
                )));
            }
        }
    }
    if !custom_passthrough {
        for (field, values) in [
            ("background", &["auto", "opaque", "transparent"][..]),
            (
                "quality",
                &[
                    "auto", "standard", "hd", "low", "medium", "high", "xhigh", "max",
                ][..],
            ),
            ("style", &["natural", "vivid"][..]),
            ("moderation", &["auto", "low"][..]),
        ] {
            if let Some(value) = payload.get(field).filter(|value| !value.is_null()) {
                if !value.as_str().is_some_and(|value| values.contains(&value)) {
                    return Err(GatewayError::bad_request(format!(
                        "{field} 必须是 {}",
                        values.join(" 或 ")
                    )));
                }
            }
        }
    }
    if let Some(size) = payload.get("size").filter(|size| !size.is_null()) {
        let valid = if custom_passthrough {
            size.as_str().is_some_and(|text| {
                let trimmed = text.trim();
                !trimmed.is_empty()
                    && trimmed.chars().count() <= 64
                    && !trimmed.chars().any(char::is_control)
            })
        } else {
            size.as_str().is_some_and(|size| {
                size == "auto"
                    || size
                        .split_once('x')
                        .and_then(|(width, height)| {
                            Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
                        })
                        .is_some_and(|(width, height)| {
                            (1..=8192).contains(&width) && (1..=8192).contains(&height)
                        })
                    || codar
                        && size.len() <= 32
                        && size
                            .split_once(':')
                            .and_then(|(width, height)| {
                                Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
                            })
                            .is_some_and(|(width, height)| {
                                (1..=8192).contains(&width) && (1..=8192).contains(&height)
                            })
            })
        };
        if !valid {
            return Err(GatewayError::bad_request(
                if custom_passthrough {
                    "size 必须是非空字符串"
                } else {
                    "size 必须是 auto 或 WIDTHxHEIGHT，边长不得超过 8192"
                },
            ));
        }
    }
    if codar {
        if operation != image_models::ImageOperation::Generate {
            return Err(GatewayError::bad_request("科搭专属图片参数只用于图片生成"));
        }
        if let Some(resolution) = payload.get("resolution") {
            if !resolution.as_str().is_some_and(|value| matches!(value.to_ascii_uppercase().as_str(), "1K" | "2K" | "4K")) {
                return Err(GatewayError::bad_request("科搭 resolution 必须是 1K、2K 或 4K"));
            }
        }
        if let Some(references) = payload.get("image_urls") {
            let references = references.as_array().filter(|references| references.len() <= 16)
                .ok_or_else(|| GatewayError::bad_request("科搭 image_urls 必须是最多 16 项的链接数组"))?;
            for reference in references { validate_codar_url(reference)?; }
        }
        if let Some(mask) = payload.get("mask_url").filter(|mask| !mask.is_null()) {
            if payload["image_urls"].as_array().is_none_or(Vec::is_empty) {
                return Err(GatewayError::bad_request("科搭遮罩需要同时提供参考图"));
            }
            validate_codar_url(mask)?;
        }
    }
    if let Some(compression) = payload
        .get("output_compression")
        .filter(|value| !value.is_null())
    {
        if !compression.as_u64().is_some_and(|value| value <= 100) {
            return Err(GatewayError::bad_request(
                "output_compression 必须是 0 到 100 的整数",
            ));
        }
        if payload.get("output_format").and_then(Value::as_str) != Some("jpeg") {
            return Err(GatewayError::bad_request(
                "output_compression 目前仅支持 output_format=jpeg",
            ));
        }
    }
    let editing = operation == image_models::ImageOperation::Edit;
    if !custom_passthrough
        && ["mask", "input_fidelity"]
            .iter()
            .any(|key| payload.get(*key).is_some_and(|value| !value.is_null()))
    {
        return Err(GatewayError::bad_request(
            "当前参考图编辑通道不支持 mask 或 input_fidelity，请在 prompt 中描述修改范围",
        ));
    }
    if payload.get("response_format").is_none_or(Value::is_null) {
        payload["response_format"] = json!("b64_json");
    }
    if !custom_passthrough {
        if let Some(field) = payload.as_object().and_then(|object| {
            object.keys().find(|key| {
                !parameter_supported(key)
                    && !(codar && matches!(key.as_str(), "resolution" | "image_urls" | "mask_url"))
                    && !(editing && matches!(key.as_str(), "images" | "mask" | "input_fidelity"))
            })
        }) {
            return Err(GatewayError::bad_request(format!(
                "当前图片生成不支持参数 {field}"
            )));
        }
    }
    if payload
        .get("user")
        .is_some_and(|value| !value.is_string() && !value.is_null())
    {
        return Err(GatewayError::bad_request("user 必须是字符串"));
    }
    Ok(())
}

/// 该模型在所有可用提供商下是否都**只能改图**（配的是 `images_edits` 协议）。
fn is_edit_only_model(model: &str) -> bool {
    let providers = catalog::forwarding_providers(model);
    !providers.is_empty()
        && providers.iter().all(|provider| {
            crate::server::core::custom_providers::is_custom_provider_id(provider)
                && crate::server::core::custom_providers::effective_protocol_for(provider, Some(model))
                    .as_deref()
                    == Some(crate::server::core::custom_providers::PROTOCOL_IMAGES_EDITS)
        })
}

fn resolve_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
    operation: image_models::ImageOperation,
) -> Result<String, GatewayError> {
    if pipeline::model_field_text(payload).trim().is_empty() {
        let models = catalog::models_response(state.store(), scope);
        let default = models
            .get("data")
            .and_then(Value::as_array)
            .and_then(|items| {
                items.iter().find(|item| {
                    if !image_models::model_is_image(item) {
                        return false;
                    }
                    let model = crate::server::core::models::model_id(item);
                    image_models::operation_providers(&model, operation)
                        .iter()
                        .any(|provider| key_scope::allows_provider(scope, provider))
                })
            })
            .and_then(|item| item.get("id"))
            .cloned();
        let Some(default) = default else {
            return Err(GatewayError::with_status(
                503,
                format!(
                    "没有可用的{}模型：请添加并启用支持该能力的账号，并更新提供商插件和模型目录",
                    operation.label()
                ),
            ));
        };
        payload["model"] = default;
    }
    if let Some(model) = payload.get_mut("model") {
        if let Some(name) = model.as_str() {
            *model = json!(name.trim());
        }
    }
    let requested = pipeline::resolve_image_model(state, payload, scope)?;
    if !key_scope::allows_model(scope, &requested) {
        return Err(GatewayError::with_status(
            404,
            format!("模型 '{requested}' 不在这把网关 Key 的可用模型列表里"),
        )
        .with_code("model_not_found"));
    }
    let candidates = image_models::operation_providers(&requested, operation);
    if !candidates
        .iter()
        .any(|provider| key_scope::allows_provider(scope, provider))
    {
        // 该模型配的是「只改图」协议时，给出可直接照做的提示：换成改图入口。
        if operation == image_models::ImageOperation::Generate && is_edit_only_model(&requested) {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested}' 配置为图片编辑协议，请通过 POST /v1/images/edits 调用"
            ))
            .with_code("image_edit_required"));
        }
        return Err(GatewayError::bad_request(format!(
            "模型 '{requested}' 没有获准使用的{}通道，请从 GET /v1/models 选择对应能力的模型并更新插件", operation.label()
        )).with_code(if operation == image_models::ImageOperation::Edit {
            "image_editing_not_supported"
        } else { "image_generation_not_supported" }));
    }
    Ok(requested)
}

fn image_client_protocol(operation: image_models::ImageOperation) -> &'static str {
    match operation {
        image_models::ImageOperation::Generate => "images_generations",
        image_models::ImageOperation::Edit => "images_edits",
    }
}

pub async fn generations(
    State(state): State<ServerState>,
    headers: HeaderMap,
    scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    let started_at = logging::now_ms();
    let source = pipeline::request_source(&headers, key_identity, client_ip);
    if crate::server::config::current().privacy_settings().settings.enabled {
        let error = GatewayError::bad_request(
            "隐私脱敏已开启，图片生成接口不支持本地脱敏，未转发",
        )
        .with_code("privacy_unsupported_endpoint");
        pipeline::record_early_failure(&state, started_at, "", "", "images_generations", &source, &error);
        return error.payload_response();
    }
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(payload) => payload,
        Err(_) => {
            let error = GatewayError::bad_request("请求体必须是有效 JSON 对象");
            pipeline::record_early_failure(&state, started_at, "", "", "images_generations", &source, &error);
            return error.payload_response();
        }
    };
    respond(
        execute(
            &state,
            payload,
            ImageExecution {
                operation: image_models::ImageOperation::Generate,
                headers,
                scope: scope.map(|Extension(scope)| scope),
                key_source: key_source.map(|Extension(source)| source),
                source,
                started_at,
                is_assistant: false,
            },
        )
        .await,
    )
}

pub async fn edits(
    State(state): State<ServerState>,
    headers: HeaderMap,
    scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    request: axum::extract::Request,
) -> Response {
    let started_at = logging::now_ms();
    let source = pipeline::request_source(&headers, key_identity, client_ip);
    if crate::server::config::current().privacy_settings().settings.enabled {
        let error = GatewayError::bad_request(
            "隐私脱敏已开启，图片编辑接口不支持本地脱敏，未转发",
        )
        .with_code("privacy_unsupported_endpoint");
        pipeline::record_early_failure(&state, started_at, "", "", "images_edits", &source, &error);
        return error.payload_response();
    }
    let payload = match super::image_input::parse(request, &state).await {
        Ok(payload) => payload,
        Err(error) => {
            pipeline::record_early_failure(&state, started_at, "", "", "images_edits", &source, &error);
            return error.payload_response();
        }
    };
    respond(
        execute(
            &state,
            payload,
            ImageExecution {
                operation: image_models::ImageOperation::Edit,
                headers,
                scope: scope.map(|Extension(scope)| scope),
                key_source: key_source.map(|Extension(source)| source),
                source,
                started_at,
                is_assistant: false,
            },
        )
        .await,
    )
}

fn respond(result: Result<Value, GatewayError>) -> Response {
    match result {
        Ok(body) => pipeline::json_response(body),
        Err(error) => error.payload_response(),
    }
}

pub(super) struct ImageExecution {
    pub operation: image_models::ImageOperation,
    pub headers: HeaderMap,
    pub scope: Option<KeyScope>,
    pub key_source: Option<Arc<crate::server::config::model_key_source::Source>>,
    pub source: crate::server::request_stats::RequestSource,
    pub started_at: i64,
    pub is_assistant: bool,
}

pub(super) async fn execute(
    state: &ServerState,
    payload: Value,
    input: ImageExecution,
) -> Result<Value, GatewayError> {
    let telemetry = Arc::new(RequestTelemetry::with_model_key(input.key_source.clone()));
    execute_with_telemetry(state, payload, input, telemetry, None).await
}

pub(super) async fn execute_with_telemetry(
    state: &ServerState,
    mut payload: Value,
    input: ImageExecution,
    telemetry: Arc<RequestTelemetry>,
    timeout: Option<std::time::Duration>,
) -> Result<Value, GatewayError> {
    let deadline = timeout.map(|budget| tokio::time::Instant::now() + budget);
    let ImageExecution {
        operation,
        headers,
        mut scope,
        key_source: _,
        source,
        started_at,
        is_assistant,
    } = input;
    let client_model = pipeline::model_field_text(&payload);
    let state_copy = state.clone();
    let scope_copy = scope.clone();
    let codar = codar_parameters(&payload);
    let (prepared, resolved, restrict_codar) = crate::server::core::blocking::run(move || {
        let mut restrict_codar = false;
        let resolved = validate_basic(&payload, operation).and_then(|()| {
            let model = resolve_model(&state_copy, &mut payload, scope_copy.as_ref(), operation)?;
            let allowed_candidates: Vec<String> = image_models::operation_providers(&model, operation)
                .into_iter()
                .filter(|provider| key_scope::allows_provider(scope_copy.as_ref(), provider))
                .collect();
            let has_custom = allowed_candidates
                .iter()
                .any(|provider| crate::server::core::custom_providers::is_custom_provider_id(provider));
            let has_codar = allowed_candidates.iter().any(|provider| provider == "codar");
            let use_codar = codar && (!has_custom || has_codar);
            if use_codar {
                // 非标准参数只能交给当前实际安装、模型已绑定且原Key获准的科搭通道。
                if !crate::server::core::plugin_host::wasm::owns("codar")
                    || !crate::server::core::plugin_host::wasm::has_capability("codar", "images.v1")
                    || !has_codar
                {
                    return Err(GatewayError::bad_request("这些图片参数需要当前模型获准的科搭 WASM 图片生成通道"));
                }
                validate_parameters(&mut payload, operation, true, false)?;
                restrict_codar = true;
            } else {
                validate_parameters(&mut payload, operation, false, has_custom)?;
            }
            Ok(model)
        });
        (payload, resolved, restrict_codar)
    }).await?;
    payload = prepared;
    let client_protocol = image_client_protocol(operation);
    let model = match resolved {
        Ok(model) => model,
        Err(error) => {
            pipeline::record_early_failure(state, started_at, &client_model, "", client_protocol, &source, &error);
            return Err(error);
        }
    };
    if restrict_codar {
        let original_scope = scope.unwrap_or_default();
        let original_account = original_scope.account_id().unwrap_or("").to_string();
        scope = Some(original_scope.restrict_image_target("codar", &original_account)
            .ok_or_else(|| GatewayError::with_status(403, "原网关 Key 未授权科搭图片通道"))?);
    }
    if operation == image_models::ImageOperation::Edit {
        if let Err(error) = super::image_input::prepare(&mut payload).await {
            pipeline::record_early_failure(state, started_at, &client_model, "", client_protocol, &source, &error);
            return Err(error);
        }
    }
    let raw = serde_json::to_vec(&payload)
        .map_err(|_| GatewayError::bad_request("图片请求无法序列化"))?;
    pipeline::write_debug_files(
        &raw,
        "POST",
        operation.path(),
        &pipeline::user_agent_of(&headers),
    );
    let id = telemetry.id();
    super::request_prepare::record_started(
        state.request_stats(),
        &id,
        started_at,
        &model,
        &client_model,
        "",
        client_protocol,
        &source,
        is_assistant,
    ).await;
    if let Some(token) = cancellation::register(&id) {
        telemetry.set_cancel_token(token);
    }
    let mut guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    telemetry.set_live_sink(pipeline::live_row_sink(
        state.request_stats(),
        id,
        started_at,
    ));
    let raw_request = pipeline::capture_raw_body(&raw);
    let request = ForwardRequest {
        body: payload.clone(),
        stream: false,
        dedupe_key: String::new(),
        client_headers: if is_assistant {
            HeaderMap::new()
        } else {
            headers.clone()
        },
        telemetry: telemetry.clone(),
        allowed_providers: scope,
        pinned_account: None,
        ignore_model_gate: false,
        proxy_override: None,
    };
    let work = async {
        let result = match operation {
            image_models::ImageOperation::Generate => state.upstream().generate_images(request).await,
            image_models::ImageOperation::Edit => state.upstream().edit_images(request).await,
        };
        match result {
            Ok(ForwardOutcome::Completion { body }) => {
                super::image_output::normalize(state, &payload, body, &headers, &telemetry).await
            }
            Ok(ForwardOutcome::Stream { .. } | ForwardOutcome::Native(_)) => Err(GatewayError::with_status(
                502, "插件错误地把图片响应当作对话流",
            )),
            Err(error) => Err(error),
        }
    };
    let outcome = if let Some(deadline) = deadline {
        match tokio::time::timeout_at(deadline, work).await {
            Ok(result) => result,
            Err(_) => {
                if let Some(token) = telemetry.cancel_token() { token.cancel(); }
                Err(GatewayError::with_status(504, "图片任务超时，上游可能已消耗额度，未重新提交")
                    .with_code("image_result_uncertain"))
            }
        }
    } else { work.await };
    let (status, raw_response, error) = match &outcome {
        Ok(body) => (200, pipeline::capture_raw_json(body), None),
        Err(error) => (
            i64::from(error.http_status().as_u16()),
            None,
            Some(error.message.clone()),
        ),
    };
    pipeline::record_entry(
        &RecordContext {
            stats: state.request_stats(),
            telemetry,
            started_at,
            model,
            client_model,
            client_reasoning: String::new(),
            client_protocol: client_protocol.to_string(),
            status,
            raw_request,
            raw_response,
            is_test: is_assistant,
            is_stream: false,
            source,
        },
        error,
    );
    guard.complete();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_passthrough_allows_vendor_extensions_while_builtin_keeps_strict_whitelist() {
        let mut custom_edit = json!({
            "model": "sensenova/sensenova-u1.6-lite",
            "prompt": "改为浅灰背景",
            "images": [{ "image_url": "data:image/png;base64,AAAA" }],
            "size": "2K",
            "watermark": true,
            "prompt_extend": true,
            "self_correction": true
        });
        validate_parameters(&mut custom_edit, image_models::ImageOperation::Edit, false, true)
            .expect("自定义提供商应放行扩展参数");
        assert_eq!(custom_edit["response_format"], json!("b64_json"));
        assert_eq!(custom_edit["self_correction"], json!(true));

        let mut strict_edit = custom_edit.clone();
        assert!(
            validate_parameters(&mut strict_edit, image_models::ImageOperation::Edit, false, false)
                .is_err(),
            "非自定义提供商仍应拦截未知参数"
        );
    }
}
