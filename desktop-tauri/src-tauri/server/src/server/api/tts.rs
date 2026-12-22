//! OpenAI 语音合成入口（POST /v1/audio/speech）。
//!
//! 对外是 OpenAI 形状（model / input / voice / speed）。转发层按提供商的协议
//! 分两条路：
//!   - `tts`：**标准透传** —— 请求体原样发给上游，上游回的音频字节原样回给
//!     客户端（连上游的 Content-Type 一起带回去）。
//!   - `gemini_tts`：**翻译** —— 转发层把请求翻译成 Google AI Studio 的
//!     `generateContent` + AUDIO，再把裸 PCM 包成 WAV。
//!
//! 音频以 base64 走 ForwardOutcome::Completion 回来，在这里解码成二进制响应。

use std::sync::Arc;

use axum::body::Body;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use base64::Engine;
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
const MAX_INPUT_CHARS: usize = 20_000;

/// 校验并归一化请求体：只认 OpenAI 的四个字段，其余原样保留（上游扩展用）。
pub(super) fn validate(payload: &mut Value) -> Result<(), GatewayError> {
    let Some(object) = payload.as_object_mut() else {
        return Err(GatewayError::bad_request("请求体必须是 JSON 对象"));
    };
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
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
        Some(Value::String(text)) if !text.trim().is_empty() => {
            if text.chars().count() > MAX_INPUT_CHARS {
                return Err(GatewayError::bad_request(format!(
                    "input 最多 {MAX_INPUT_CHARS} 个字符"
                )));
            }
        }
        Some(Value::String(_)) => return Err(GatewayError::bad_request("input 不能为空字符串")),
        Some(_) => return Err(GatewayError::bad_request("input 必须是字符串")),
        None => return Err(GatewayError::bad_request("input 是必填字段")),
    }
    if object
        .get("voice")
        .is_some_and(|value| !value.is_string() && !value.is_null())
    {
        return Err(GatewayError::bad_request("voice 必须是字符串"));
    }
    if let Some(speed) = object.get("speed").filter(|value| !value.is_null()) {
        let valid = speed
            .as_f64()
            .is_some_and(|value| (0.25..=4.0).contains(&value));
        if !valid {
            return Err(GatewayError::bad_request("speed 必须是 0.25 ~ 4.0 之间的数字"));
        }
    }
    Ok(())
}

/// POST /v1/audio/speech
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
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(payload) => payload,
        Err(_) => {
            let error = GatewayError::bad_request("请求体必须是有效 JSON 对象");
            pipeline::record_early_failure(&state, started_at, "", "", "tts", &source, &error);
            return error.payload_response();
        }
    };
    match execute(
        &state,
        payload,
        SpeechExecution {
            headers,
            scope: scope.map(|Extension(scope)| scope),
            key_source: key_source.map(|Extension(source)| source),
            source,
            started_at,
        },
    )
    .await
    {
        Ok((content_type, bytes)) => Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| GatewayError::with_status(500, "音频响应构造失败").payload_response()),
        Err(error) => error.payload_response(),
    }
}

struct SpeechExecution {
    headers: HeaderMap,
    scope: Option<KeyScope>,
    key_source: Option<Arc<crate::server::config::model_key_source::Source>>,
    source: crate::server::request_stats::RequestSource,
    started_at: i64,
}

async fn execute(
    state: &ServerState,
    mut payload: Value,
    input: SpeechExecution,
) -> Result<(String, Vec<u8>), GatewayError> {
    let telemetry = Arc::new(RequestTelemetry::with_model_key(input.key_source.clone()));
    let SpeechExecution {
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
            pipeline::resolve_speech_model(&state_copy, &mut payload, scope_copy.as_ref())
        });
        (payload, resolved)
    })
    .await?;
    payload = prepared;
    let model = match resolved {
        Ok(model) => model,
        Err(error) => {
            pipeline::record_early_failure(state, started_at, &client_model, "", "tts", &source, &error);
            return Err(error);
        }
    };
    let raw = serde_json::to_vec(&payload)
        .map_err(|_| GatewayError::bad_request("语音合成请求无法序列化"))?;
    pipeline::write_debug_files(&raw, "POST", "/v1/audio/speech", &pipeline::user_agent_of(&headers));
    let id = telemetry.id();
    super::request_prepare::record_started(
        state.request_stats(),
        &id,
        started_at,
        &model,
        &client_model,
        "",
        "tts",
        &source,
        false,
    )
    .await;
    if let Some(token) = cancellation::register(&id) {
        telemetry.set_cancel_token(token);
    }
    let mut guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    telemetry.set_live_sink(pipeline::live_row_sink(state.request_stats(), id, started_at));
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
    let outcome = state.upstream().create_speech(request).await;
    // 失败时把**上游的真实错误**带出去：早先这里统一回「语音合成失败」，把
    // 401/400 的具体文案全吞了，排查时只能看服务端日志。
    let mut failure: Option<GatewayError> = None;
    let (status, raw_response, error, audio) = match outcome {
        Ok(ForwardOutcome::Completion { body }) => {
            let content_type = body
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or("audio/wav")
                .to_string();
            let encoded = body.get("audio").and_then(Value::as_str).unwrap_or("");
            match base64::engine::general_purpose::STANDARD.decode(encoded.trim()) {
                Ok(bytes) if !bytes.is_empty() => (
                    200,
                    pipeline::capture_raw_json(&serde_json::json!({
                        "contentType": content_type,
                        "bytes": bytes.len(),
                    })),
                    None,
                    Some((content_type, bytes)),
                ),
                _ => {
                    let err = GatewayError::with_status(502, "上游返回了空音频或无效的 base64");
                    let message = err.message.clone();
                    failure = Some(err);
                    (502, None, Some(message), None)
                }
            }
        }
        Ok(ForwardOutcome::Stream { .. } | ForwardOutcome::Native(_)) => {
            let err = GatewayError::with_status(502, "上游错误地将语音合成当作文本响应返回");
            let message = err.message.clone();
            failure = Some(err);
            (502, None, Some(message), None)
        }
        Err(err) => {
            let status = i64::from(err.http_status().as_u16());
            let message = err.message.clone();
            failure = Some(err);
            (status, None, Some(message), None)
        }
    };
    pipeline::record_entry(
        &RecordContext {
            stats: state.request_stats(),
            telemetry,
            started_at,
            model,
            client_model,
            client_reasoning: String::new(),
            client_protocol: "tts".to_string(),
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
    match audio {
        Some((content_type, bytes)) => Ok((content_type, bytes)),
        None => Err(failure.unwrap_or_else(|| GatewayError::with_status(502, "语音合成失败"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_accepts_openai_shape() {
        let mut ok = json!({ "model": " gemini-2.5-flash-preview-tts ", "input": "你好", "voice": "Kore", "speed": 1.2 });
        assert!(validate(&mut ok).is_ok());
        assert_eq!(ok["model"], "gemini-2.5-flash-preview-tts");
    }

    #[test]
    fn validate_rejects_missing_or_invalid_fields() {
        assert!(validate(&mut json!({ "input": "hi" })).is_err());
        assert!(validate(&mut json!({ "model": "m" })).is_err());
        assert!(validate(&mut json!({ "model": "m", "input": "   " })).is_err());
        assert!(validate(&mut json!({ "model": "m", "input": 1 })).is_err());
        assert!(validate(&mut json!({ "model": "m", "input": "hi", "speed": 9 })).is_err());
        assert!(validate(&mut json!({ "model": "m", "input": "hi", "voice": 1 })).is_err());
    }
}
