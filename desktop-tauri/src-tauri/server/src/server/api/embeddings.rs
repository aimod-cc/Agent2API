//! OpenAI Embeddings 接口入口（POST /v1/embeddings）；鉴权、模型解析、账号调度与明细记账复用网关主链。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::Value;

use crate::server::core::key_scope::KeyScope;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors::GatewayError;
use crate::server::{logging, ServerState};

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{self, RecordContext};

const MAX_MODEL_CHARS: usize = 256;

fn validate_input_item(item: &Value) -> Result<(), GatewayError> {
    match item {
        Value::String(text) if !text.is_empty() => Ok(()),
        Value::String(_) => Err(GatewayError::bad_request("input 数组中的文本项不能为空")),
        Value::Object(map) if !map.is_empty() => Ok(()),
        Value::Object(_) => Err(GatewayError::bad_request("input 数组中的对象项不能为空")),
        Value::Number(num) if num.as_i64().is_some() || num.as_u64().is_some() => Ok(()),
        Value::Array(tokens)
            if !tokens.is_empty()
                && tokens
                    .iter()
                    .all(|token| token.as_i64().is_some() || token.as_u64().is_some()) =>
        {
            Ok(())
        }
        _ => Err(GatewayError::bad_request(
            "input 数组元素必须是有效字符串、多模态对象或 token 整数",
        )),
    }
}

pub(super) fn validate(payload: &mut Value) -> Result<(), GatewayError> {
    let Some(object) = payload.as_object_mut() else {
        return Err(GatewayError::bad_request("请求体必须是 JSON 对象"));
    };
    let model = match object.get("model") {
        Some(Value::String(raw)) => raw.trim().to_string(),
        _ => String::new(),
    };
    if model.is_empty() {
        return Err(GatewayError::bad_request("model 必须是非空字符串"));
    }
    if model.chars().count() > MAX_MODEL_CHARS {
        return Err(GatewayError::bad_request(format!(
            "model 最多 {MAX_MODEL_CHARS} 个字符"
        )));
    }
    object.insert("model".to_string(), Value::String(model));

    match object.get("input") {
        Some(Value::String(text)) if !text.is_empty() => {}
        Some(Value::String(_)) => return Err(GatewayError::bad_request("input 不能为空字符串")),
        Some(Value::Object(map)) if !map.is_empty() => {}
        Some(Value::Object(_)) => return Err(GatewayError::bad_request("input 对象不能为空")),
        Some(Value::Array(items)) if !items.is_empty() => {
            for item in items {
                validate_input_item(item)?;
            }
        }
        Some(Value::Array(_)) => return Err(GatewayError::bad_request("input 数组不能为空")),
        _ => {
            return Err(GatewayError::bad_request(
                "input 必须是非空字符串、多模态对象或非空数组",
            ))
        }
    }

    if let Some(format) = object
        .get("encoding_format")
        .filter(|value| !value.is_null())
    {
        if !format
            .as_str()
            .is_some_and(|value| matches!(value, "float" | "base64"))
        {
            return Err(GatewayError::bad_request(
                "encoding_format 必须是 float 或 base64",
            ));
        }
    }

    if let Some(dimensions) = object.get("dimensions").filter(|value| !value.is_null()) {
        if !dimensions.as_u64().is_some_and(|value| value >= 1) {
            return Err(GatewayError::bad_request("dimensions 必须是正整数"));
        }
    }

    if object
        .get("user")
        .is_some_and(|value| !value.is_string() && !value.is_null())
    {
        return Err(GatewayError::bad_request("user 必须是字符串"));
    }

    Ok(())
}

/// POST /v1/embeddings
pub(crate) async fn create(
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
            "隐私脱敏已开启，嵌入（Embeddings）接口不支持本地脱敏，未转发",
        )
        .with_code("privacy_unsupported_endpoint");
        pipeline::record_early_failure(
            &state,
            started_at,
            "",
            "",
            "embeddings",
            &source,
            &error,
        );
        return error.payload_response();
    }
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(payload) => payload,
        Err(_) => {
            let error = GatewayError::bad_request("请求体必须是有效 JSON 对象");
            pipeline::record_early_failure(
                &state,
                started_at,
                "",
                "",
                "embeddings",
                &source,
                &error,
            );
            return error.payload_response();
        }
    };
    respond(
        execute(
            &state,
            payload,
            EmbeddingExecution {
                headers,
                scope: scope.map(|Extension(scope)| scope),
                key_source: key_source.map(|Extension(source)| source),
                source,
                started_at,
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

struct EmbeddingExecution {
    headers: HeaderMap,
    scope: Option<KeyScope>,
    key_source: Option<Arc<crate::server::config::model_key_source::Source>>,
    source: crate::server::request_stats::RequestSource,
    started_at: i64,
}

async fn execute(
    state: &ServerState,
    mut payload: Value,
    input: EmbeddingExecution,
) -> Result<Value, GatewayError> {
    let telemetry = Arc::new(RequestTelemetry::with_model_key(input.key_source.clone()));
    let EmbeddingExecution {
        headers,
        scope,
        key_source: _,
        source,
        started_at,
    } = input;
    let client_model = pipeline::model_field_text(&payload);
    let state_copy = state.clone();
    let scope_copy = scope.clone();
    let (prepared, resolved) = crate::server::core::blocking::run(move || {
        let resolved = validate(&mut payload).and_then(|()| {
            pipeline::resolve_embedding_model(&state_copy, &mut payload, scope_copy.as_ref())
        });
        (payload, resolved)
    })
    .await?;
    payload = prepared;
    let model = match resolved {
        Ok(model) => model,
        Err(error) => {
            pipeline::record_early_failure(
                state,
                started_at,
                &client_model,
                "",
                "embeddings",
                &source,
                &error,
            );
            return Err(error);
        }
    };
    let raw = serde_json::to_vec(&payload)
        .map_err(|_| GatewayError::bad_request("嵌入请求无法序列化"))?;
    pipeline::write_debug_files(
        &raw,
        "POST",
        "/v1/embeddings",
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
        "embeddings",
        &source,
        false,
    )
    .await;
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
        body: payload,
        stream: false,
        dedupe_key: String::new(),
        client_headers: headers,
        telemetry: telemetry.clone(),
        allowed_providers: scope,
        pinned_account: None,
        ignore_model_gate: false,
        proxy_override: None,
    };
    let outcome = match state.upstream().create_embeddings(request).await {
        Ok(ForwardOutcome::Completion { body }) => Ok(body),
        Ok(ForwardOutcome::Stream { .. } | ForwardOutcome::Native(_)) => Err(
            GatewayError::with_status(502, "上游错误地将嵌入响应当作流式或原生对话返回"),
        ),
        Err(error) => Err(error),
    };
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
            client_protocol: "embeddings".to_string(),
            status,
            raw_request,
            raw_response,
            is_test: false,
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
    use serde_json::json;

    #[test]
    fn validate_accepts_text_and_multimodal_inputs() {
        let mut text = json!({
            "model": "  Qwen/Qwen3-VL-Embedding-8B ",
            "input": "hello world",
            "encoding_format": "float",
            "dimensions": 1024
        });
        assert!(validate(&mut text).is_ok());
        assert_eq!(text["model"], "Qwen/Qwen3-VL-Embedding-8B");

        let mut multimodal = json!({
            "model": "Qwen/Qwen3-VL-Embedding-8B",
            "input": [
                { "text": "describe this image" },
                { "image": "https://example.com/demo.png" }
            ]
        });
        assert!(validate(&mut multimodal).is_ok());

        let mut tokens = json!({
            "model": "text-embedding-3-small",
            "input": [[15496, 995], [318, 257]]
        });
        assert!(validate(&mut tokens).is_ok());
    }

    #[test]
    fn validate_rejects_invalid_fields() {
        assert!(validate(&mut json!({ "model": "", "input": "hi" })).is_err());
        assert!(validate(&mut json!({ "model": "bge-m3", "input": [] })).is_err());
        assert!(validate(&mut json!({ "model": "bge-m3", "input": {} })).is_err());
        assert!(validate(&mut json!({
            "model": "bge-m3",
            "input": "hi",
            "encoding_format": "int8"
        }))
        .is_err());
        assert!(validate(&mut json!({
            "model": "bge-m3",
            "input": "hi",
            "dimensions": 0
        }))
        .is_err());
    }
}
