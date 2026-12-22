//! 自定义上游的语音合成转发（POST {baseUrl}/audio/speech）。
//!
//! 两种协议，两条链路：
//!   - `tts`（标准透传）：请求体原样发到上游，**响应字节原样回给客户端**
//!     （音频 + 上游自己的 Content-Type）。上游本身就是 OpenAI 兼容的 TTS
//!     （OpenAI 官方、OneAPI/NewAPI、SiliconFlow…）时选它。
//!   - `gemini_tts`（翻译）：把 OpenAI 形状翻译成 Google AI Studio 的
//!     `generateContent` + AUDIO，再把裸 PCM 包成 WAV。见 `gemini_tts` 模块。
//!
//! 网关没有二进制的转发结果形态（`ForwardOutcome` 只有 JSON / 流 / 原生），
//! 所以音频统一走 `Completion { body: { audio: <base64>, contentType } }`，
//! 由入口层（`api::tts`）解码后回字节。

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use futures::StreamExt;
use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::request::{
    read_upstream_error, send_chat_request, TransportRequest,
};
use crate::server::core::upstream::usage::{LogPhase, RequestTelemetry};
use crate::server::core::upstream::ForwardOutcome;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::embeddings::{detail_from_payload, read_json_bytes};
use super::gemini_tts;
use super::{apply_user_agent_override, describe_proxy, errors, ProviderQuirks};

/// 音频响应体上限（64 MiB，与 `core::upstream::images` 的量级一致）。
const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;

/// 自定义上游的一次语音合成。
///
/// `protocol` 是**已解析出来的生效协议**（`tts` 或 `gemini_tts`）：
/// 生效协议由**提供商记录**决定（`tts` 或 `gemini_tts`）：协议是记录的属性，
/// 不是请求的属性 —— 请求方换不了它。
pub(crate) async fn forward(
    store: &AccountStore,
    provider_id: &str,
    account_id: &str,
    body: &Value,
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
    if !custom_providers::is_speech_protocol(&protocol_owned) {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为语音合成协议（当前为 {protocol_owned}），请在模型管理中将请求协议调整为 Speech",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("tts_not_supported"));
    }
    // 以**生效协议**为准：记录里存的是 gemini_tts 而调用方按 tts 来的
    // （或反过来）时，按记录走 —— 协议是记录的属性，不是请求的属性。
    let protocol = protocol_owned.as_str();
    telemetry.note_upstream_protocol(protocol);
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
        .or_else(|| provider.get("baseUrl").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    if base_url.trim().is_empty() {
        return Err(GatewayError::with_status(
            400,
            "该自定义提供商没有可用的 baseUrl（提供商与账号上都没有配置）",
        ));
    }
    let quirks = ProviderQuirks::from_provider(&provider);
    let base_url = custom_providers::migrate_base_url(&base_url, quirks.emulate_opencode);

    let requested = body.get("model").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let wire_model = if let Some(model) = route_model {
        model.trim().to_string()
    } else if requested.is_empty() {
        String::new()
    } else {
        custom_providers::wire_model_for(provider_id, &requested).0
    };
    if wire_model.is_empty() {
        return Err(GatewayError::bad_request("model 必须是非空字符串")
            .with_code("invalid_speech_input"));
    }
    let input = body.get("input").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if input.is_empty() {
        return Err(GatewayError::bad_request("input 不能为空").with_code("invalid_speech_input"));
    }

    // ── URL 与请求体 ─────────────────────────────────────────────
    // 标准透传：请求体原样带走（模型名换成上游真名），URL 走 OpenAI 的
    // `{base}/audio/speech`；翻译：URL 与请求体都由 Gemini 形状决定。
    let (url, outbound, content_type) = if protocol == custom_providers::PROTOCOL_GEMINI_TTS {
        let voice = body.get("voice").and_then(Value::as_str);
        let url = format!(
            "{}{}",
            gemini_tts::endpoint(&base_url, &wire_model),
            quirks.url_suffix
        );
        let mut outbound = gemini_tts::build_request(&wire_model, &input, voice);
        if let Some(object) = outbound.as_object_mut() {
            object.remove("model");
        }
        quirks.apply_extra_body(&mut outbound);
        (url, outbound, "application/json")
    } else {
        let url = format!(
            "{}/audio/speech{}",
            base_url.trim_end_matches('/'),
            quirks.url_suffix
        );
        let mut outbound = json!({
            "model": wire_model,
            "input": input,
        });
        if let Some(voice) = body.get("voice").and_then(Value::as_str) {
            if !voice.trim().is_empty() {
                outbound["voice"] = json!(voice);
            }
        }
        // 标准 OpenAI TTS 认 speed（0.25~4.0）；原样透传。
        if let Some(speed) = body.get("speed").and_then(Value::as_f64) {
            if (0.25..=4.0).contains(&speed) {
                outbound["speed"] = json!(speed);
            }
        }
        // 上游可能还支持别的字段（response_format 等）：未知的顶层键原样带走。
        if let Some(object) = body.as_object() {
            for (key, value) in object {
                if matches!(key.as_str(), "model" | "input" | "voice" | "speed" | "stream")
                    || key.starts_with("_wb_")
                    || value.is_null()
                {
                    continue;
                }
                if !outbound.as_object().is_some_and(|map| map.contains_key(key)) {
                    outbound[key.clone()] = value.clone();
                }
            }
        }
        quirks.apply_extra_body(&mut outbound);
        (url, outbound, "application/json")
    };

    let api_key = credential.api_key.trim();
    let mut headers = vec![("Content-Type".to_string(), content_type.to_string())];
    if !api_key.is_empty() {
        // Gemini 原生接口只认 x-goog-api-key：再带一个 Authorization: Bearer 会被
        // 当成 OAuth 凭据而拒绝（401 "API keys are not supported by this API"）。
        // 第三方代理通常只认 Bearer，所以按上游 host 区分。
        let host = base_url.to_ascii_lowercase();
        let native_gemini = host.contains("generativelanguage.googleapis.com")
            || host.contains("aiplatform.googleapis.com");
        if native_gemini {
            headers.push(("x-goog-api-key".to_string(), api_key.to_string()));
        } else {
            headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
            headers.push(("x-goog-api-key".to_string(), api_key.to_string()));
        }
    }
    quirks.apply_to(&mut headers);
    let user_agent = crate::server::core::user_agent::override_value(provider_id, &credential.user_agent);
    apply_user_agent_override(&mut headers, user_agent);

    telemetry.note_upstream_model(&wire_model);
    telemetry.note_upstream_reasoning(None);
    if let Some(capture) = telemetry.capture() {
        capture.reset_request(&url, provider_id, &headers, &outbound);
    }
    let payload = serde_json::to_string(&outbound)
        .map_err(|error| GatewayError::with_status(500, format!("语音合成请求体序列化失败: {error}")))?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);
    logging::verbose(
        "[CustomProvider]",
        &format!(
            "POST {url} protocol={protocol} model={wire_model} account={account_id} 出口={}",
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
    .map_err(|error| error.to_gateway_error())?;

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
        .map_err(|_| GatewayError::with_status(502, "读取上游语音合成错误响应超时"))?;
        return Err(errors::from_detail(status, &detail, &response_headers));
    }

    if protocol == custom_providers::PROTOCOL_GEMINI_TTS {
        // Gemini 路径：响应是 JSON，音频在 inlineData 里（裸 PCM）。
        let bytes = read_json_bytes(response, status, budget, telemetry, "语音合成").await?;
        let payload: Value = serde_json::from_slice(&bytes)
            .map_err(|_| GatewayError::with_status(502, "上游语音合成响应不是有效 JSON"))?;
        if payload.get("error").is_some_and(|error| !error.is_null()) {
            let detail = detail_from_payload(&payload, "上游语音合成接口返回错误");
            return Err(errors::from_detail(status, &detail, &response_headers));
        }
        let (audio, mime) = gemini_tts::extract_audio(&payload)
            .map_err(|message| GatewayError::with_status(502, message).with_code("tts_upstream_invalid"))?;
        let (playable, content_type) = gemini_tts::to_playable(audio, &mime);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&playable);
        return Ok(ForwardOutcome::Completion {
            body: json!({ "audio": encoded, "contentType": content_type }),
        });
    }

    // 标准透传：上游回的**就是**音频字节，原样带走（不改内容类型）。
    let bytes = read_audio_bytes(response, status, budget, telemetry).await?;
    if bytes.is_empty() {
        return Err(GatewayError::with_status(502, "上游语音合成返回了空音频")
            .with_code("tts_upstream_invalid"));
    }
    let upstream_content_type = response_headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or(value).trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "audio/wav".to_string());
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(ForwardOutcome::Completion {
        body: json!({ "audio": encoded, "contentType": upstream_content_type }),
    })
}

/// 读上游的音频字节（非 JSON 路径）。
async fn read_audio_bytes(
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
                        "上游语音合成响应传输中断: {}",
                        crate::server::core::egress::describe_error_detail(&error)
                    ),
                )
            })?;
            if bytes.len().saturating_add(chunk.len()) > MAX_AUDIO_BYTES {
                return Err(GatewayError::with_status(502, "上游语音合成响应超过 64 MiB 上限"));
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
        tokio::time::timeout(budget, reading)
            .await
            .map_err(|_| GatewayError::with_status(504, "上游语音合成响应超时"))?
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
    fn standard_protocol_keeps_voice_and_speed_and_drops_unknown_stream() {
        let body = json!({ "model": "m", "input": "hi", "voice": "alloy", "speed": 1.5, "stream": false });
        // 复刻标准分支的构造逻辑（不联网）。
        let mut outbound = json!({ "model": "m", "input": "hi" });
        if let Some(voice) = body.get("voice").and_then(Value::as_str) {
            if !voice.trim().is_empty() {
                outbound["voice"] = json!(voice);
            }
        }
        if let Some(speed) = body.get("speed").and_then(Value::as_f64) {
            if (0.25..=4.0).contains(&speed) {
                outbound["speed"] = json!(speed);
            }
        }
        if let Some(object) = body.as_object() {
            for (key, value) in object {
                if matches!(key.as_str(), "model" | "input" | "voice" | "speed" | "stream")
                    || key.starts_with("_wb_")
                    || value.is_null()
                {
                    continue;
                }
                if !outbound.as_object().is_some_and(|map| map.contains_key(key)) {
                    outbound[key.clone()] = value.clone();
                }
            }
        }
        assert_eq!(outbound["voice"], json!("alloy"));
        assert_eq!(outbound["speed"], json!(1.5));
        assert!(outbound.get("stream").is_none());
    }

    #[test]
    fn gemini_endpoint_accepts_models_prefix_and_url_suffix_is_separate() {
        assert_eq!(
            gemini_tts::endpoint("https://generativelanguage.googleapis.com", "models/gemini-2.5-flash-preview-tts"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash-preview-tts:generateContent"
        );
    }
}
