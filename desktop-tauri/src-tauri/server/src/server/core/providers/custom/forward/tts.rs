//! Google AI Studio（Gemini）语音合成的请求构造与响应解码。
//!
//! 网关对外仍是 OpenAI 形状的 `POST /v1/audio/speech`（`{model, input, voice, speed}`），
//! 到上游换成 Gemini 的 `generateContent`：文本塞进 `contents`，用
//! `generationConfig.responseModalities = ["AUDIO"]` + `speechConfig` 指定音色，
//! 音频在 `candidates[0].content.parts[].inlineData.data`（base64 PCM）。
//!
//! 本模块只做形状转换与解码，不碰选路、凭证与记账。

use base64::Engine;
use serde_json::{json, Value};

/// Gemini 语音合成默认音色。
pub const DEFAULT_VOICE: &str = "Kore";

/// 上游 PCM 采样率：Gemini TTS 固定 24 kHz、单声道、16 bit。
pub const PCM_SAMPLE_RATE: u32 = 24_000;

/// 把 OpenAI 形状的请求映射成 Gemini `generateContent` 的请求体。
pub fn build_request(model: &str, input: &str, voice: Option<&str>, speed: Option<f64>) -> Value {
    // Gemini TTS 把纯文本当「指令」：只给正文它有时会去生成文本并回 400
    // （"Model tried to generate text, but it should only be used for TTS"）。
    // 实测 "Read aloud: …" 与 "请朗读以下内容：…" 都能稳定出音频，这里统一用英文前缀。
    let spoken = format!("Read aloud: {}", input.trim());
    let voice = voice.map(str::trim).filter(|text| !text.is_empty()).unwrap_or(DEFAULT_VOICE);
    let mut generation = json!({
        "responseModalities": ["AUDIO"],
        "speechConfig": {
            "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } }
        }
    });
    if let Some(speed) = speed.filter(|value| (0.25..=4.0).contains(value)) {
        generation["x-speed"] = json!(speed);
    }
    json!({
        "model": model,
        "contents": [{ "role": "user", "parts": [{ "text": spoken }] }],
        "generationConfig": generation,
    })
}

/// 上游 URL：`{base}/models/{model}:generateContent`（base 允许带或不带 `/v1beta`）。
pub fn endpoint(base_url: &str, model: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let base = if base.ends_with("/v1beta") || base.ends_with("/v1") {
        base.to_string()
    } else {
        format!("{base}/v1beta")
    };
    format!("{base}/models/{model}:generateContent")
}

/// 从 Gemini 响应里取出音频字节与 MIME。
pub fn extract_audio(payload: &Value) -> Result<(Vec<u8>, String), String> {
    if let Some(error) = payload.get("error").filter(|error| !error.is_null()) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("上游语音合成失败");
        return Err(message.to_string());
    }
    let candidate = payload
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .ok_or_else(|| "上游没有返回候选结果（模型可能不是语音合成模型）".to_string())?;
    if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
        if !matches!(reason, "STOP" | "MAX_TOKENS" | "FINISH_REASON_UNSPECIFIED") {
            return Err(format!("上游因 {reason} 中止了语音合成"));
        }
    }
    let parts = candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .ok_or_else(|| "上游响应里没有 content.parts".to_string())?;
    for part in parts {
        let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) else {
            continue;
        };
        let Some(data) = inline.get("data").and_then(Value::as_str) else {
            continue;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .map_err(|_| "上游音频不是有效的 base64".to_string())?;
        let mime = inline
            .get("mimeType")
            .or_else(|| inline.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("audio/L16;codec=pcm;rate=24000")
            .to_string();
        return Ok((bytes, mime));
    }
    Err("上游响应里没有音频数据（inlineData 缺失）".to_string())
}

/// 把裸 PCM 包成 WAV；已经是 wav/mp3 的原样返回。
pub fn to_playable(bytes: Vec<u8>, mime: &str) -> (Vec<u8>, &'static str) {
    let lower = mime.to_ascii_lowercase();
    if lower.contains("wav") {
        return (bytes, "audio/wav");
    }
    if lower.contains("mpeg") || lower.contains("mp3") {
        return (bytes, "audio/mpeg");
    }
    (wrap_wav(&bytes, PCM_SAMPLE_RATE), "audio/wav")
}

/// 16 bit / 单声道 WAV 头 + PCM 数据。
pub fn wrap_wav(pcm: &[u8], sample_rate: u32) -> Vec<u8> {
    let channels: u16 = 1;
    let bits: u16 = 16;
    let block_align = channels * bits / 8;
    let byte_rate = sample_rate * u32::from(block_align);
    let data_len = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_carries_audio_modality_and_voice() {
        let body = build_request("gemini-2.5-flash-preview-tts", "你好", Some("Puck"), Some(1.5));
        assert_eq!(body["contents"][0]["parts"][0]["text"], "Read aloud: 你好");
        assert_eq!(body["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Puck"
        );
        assert_eq!(body["generationConfig"]["x-speed"], 1.5);
    }

    #[test]
    fn request_falls_back_to_default_voice_and_drops_out_of_range_speed() {
        let body = build_request("m", "hi", Some("  "), Some(9.0));
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            DEFAULT_VOICE
        );
        assert!(body["generationConfig"].get("x-speed").is_none());
    }

    #[test]
    fn endpoint_adds_version_prefix_once() {
        assert_eq!(
            endpoint("https://generativelanguage.googleapis.com", "m"),
            "https://generativelanguage.googleapis.com/v1beta/models/m:generateContent"
        );
        assert_eq!(
            endpoint("https://generativelanguage.googleapis.com/v1beta/", "m"),
            "https://generativelanguage.googleapis.com/v1beta/models/m:generateContent"
        );
    }

    #[test]
    fn extracts_inline_audio_and_wraps_pcm() {
        let payload = json!({
            "candidates": [{
                "content": { "parts": [{ "inlineData": { "mimeType": "audio/L16;codec=pcm;rate=24000", "data": "AAECAwQ=" } }] }
            }]
        });
        let (bytes, mime) = extract_audio(&payload).unwrap();
        assert_eq!(bytes, vec![0, 1, 2, 3, 4]);
        let (playable, content_type) = to_playable(bytes, &mime);
        assert_eq!(content_type, "audio/wav");
        assert_eq!(&playable[0..4], b"RIFF");
        assert_eq!(playable.len(), 44 + 5);
        assert_eq!(u32::from_le_bytes(playable[24..28].try_into().unwrap()), 24_000);
    }

    #[test]
    fn rejects_text_only_or_blocked_candidates() {
        let empty = json!({ "candidates": [] });
        assert!(extract_audio(&empty).is_err());
        let blocked = json!({ "candidates": [{ "finishReason": "SAFETY" }] });
        assert!(extract_audio(&blocked).unwrap_err().contains("SAFETY"));
        let text = json!({ "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }] });
        assert!(extract_audio(&text).unwrap_err().contains("inlineData"));
    }
}

use std::sync::Arc;
use std::time::Duration;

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
use super::{apply_user_agent_override, describe_proxy, errors, ProviderQuirks};

/// 自定义上游的一次语音合成（OpenAI 形状进、Gemini 形状出）。
///
/// 返回 `Completion { body: { audio: <base64>, contentType } }`：网关没有二进制
/// 的转发结果形态（见 `ForwardOutcome`），由入口层解码后回音频字节。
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
    if protocol_owned != custom_providers::PROTOCOL_TTS {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为语音合成协议（当前为 {protocol_owned}），请在模型管理中将请求协议调整为 Speech",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("tts_not_supported"));
    }
    telemetry.note_upstream_protocol(custom_providers::PROTOCOL_TTS);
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
    let input = body.get("input").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if input.is_empty() {
        return Err(GatewayError::bad_request("input 不能为空").with_code("invalid_speech_input"));
    }
    if wire_model.is_empty() {
        return Err(GatewayError::bad_request("model 必须是非空字符串").with_code("invalid_speech_input"));
    }
    let voice = body.get("voice").and_then(Value::as_str);
    let speed = body.get("speed").and_then(Value::as_f64);

    let url = endpoint(&base_url, &wire_model);
    let mut outbound = build_request(&wire_model, &input, voice, speed);
    if let Some(object) = outbound.as_object_mut() {
        object.remove("model");
    }
    quirks.apply_extra_body(&mut outbound);

    let api_key = credential.api_key.trim();
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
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
            "POST {url} protocol=tts model={wire_model} account={account_id} 出口={}",
            describe_proxy(proxy.as_ref(), system_proxy_when_unset),
        ),
    );

    let system_proxy = proxy.is_none() && system_proxy_when_unset;
    let transport = TransportRequest { url, headers, payload, proxy, system_proxy_when_unset: system_proxy };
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

    let bytes = read_json_bytes(response, status, budget, telemetry, "语音合成").await?;
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| GatewayError::with_status(502, "上游语音合成响应不是有效 JSON"))?;
    if payload.get("error").is_some_and(|error| !error.is_null()) {
        let detail = detail_from_payload(&payload, "上游语音合成接口返回错误");
        return Err(errors::from_detail(status, &detail, &response_headers));
    }
    let (audio, mime) = extract_audio(&payload)
        .map_err(|message| GatewayError::with_status(502, message).with_code("tts_upstream_invalid"))?;
    let (playable, content_type) = to_playable(audio, &mime);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&playable);
    Ok(ForwardOutcome::Completion {
        body: json!({ "audio": encoded, "contentType": content_type }),
    })
}
