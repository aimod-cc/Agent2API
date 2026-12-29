//! Gemini（Google AI Studio）语音合成的请求构造与响应解码。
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
///
/// **`speed` 不下发**：Gemini 官方接口的 `generateContent` 没有语速字段
/// （proto JSON 对未知字段校验严格，多传一个 `x-speed` 会被原生接口 400）。
/// 语速要调只能写进提示词，或由上游自己的扩展字段承载。
pub fn build_request(model: &str, input: &str, voice: Option<&str>) -> Value {
    // Gemini TTS 把纯文本当「指令」：只给正文它有时会去生成文本并回 400
    // （"Model tried to generate text, but it should only be used for TTS"）。
    // 实测 "Read aloud: …" 与 "请朗读以下内容：…" 都能稳定出音频，这里统一用英文前缀。
    let spoken = format!("Read aloud: {}", input.trim());
    let voice = voice
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(DEFAULT_VOICE);
    json!({
        "model": model,
        "contents": [{ "role": "user", "parts": [{ "text": spoken }] }],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } }
            }
        },
    })
}

/// 上游 URL：`{versioned_base}/models/{model}:generateContent`（复用 Gemini 统一基址规范化，
/// 同时兼容 AI Studio 与 Vertex AI 极速模式 `/v1/publishers/google`）。
///
/// 模型 ID 可能自带 `models/` 或 `publishers/google/models/` 前缀，拼接前先剥掉。
pub fn endpoint(base_url: &str, model: &str) -> String {
    let versioned = crate::server::core::protocol::gemini::versioned_base_url(base_url);
    let model = crate::server::core::protocol::gemini::strip_models_prefix(model);
    format!("{versioned}/models/{model}:generateContent")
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
        let body = build_request("gemini-2.5-flash-preview-tts", "你好", Some("Puck"));
        assert_eq!(body["contents"][0]["parts"][0]["text"], "Read aloud: 你好");
        assert_eq!(body["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Puck"
        );
    }

    #[test]
    fn request_never_emits_speed_field() {
        // Gemini 原生接口对未知字段校验严格：多一个 x-speed 就是 400。
        let body = build_request("m", "hi", None);
        let generation = &body["generationConfig"];
        assert!(generation.get("x-speed").is_none());
        assert!(generation.get("speed").is_none());
    }

    #[test]
    fn request_falls_back_to_default_voice() {
        let body = build_request("m", "hi", Some("  "));
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            DEFAULT_VOICE
        );
    }

    #[test]
    fn endpoint_adds_version_prefix_once_and_strips_models_prefix() {
        assert_eq!(
            endpoint("https://generativelanguage.googleapis.com", "m"),
            "https://generativelanguage.googleapis.com/v1beta/models/m:generateContent"
        );
        assert_eq!(
            endpoint("https://generativelanguage.googleapis.com/v1beta/", "m"),
            "https://generativelanguage.googleapis.com/v1beta/models/m:generateContent"
        );
        assert_eq!(
            endpoint("https://generativelanguage.googleapis.com", "models/m"),
            "https://generativelanguage.googleapis.com/v1beta/models/m:generateContent"
        );
        assert_eq!(
            endpoint("https://aiplatform.googleapis.com/v1/publishers/google", "gemini-2.5-flash-preview-tts"),
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash-preview-tts:generateContent"
        );
        assert_eq!(
            endpoint("https://aiplatform.googleapis.com/v1/publishers/google/", "publishers/google/models/gemini-2.5-flash-preview-tts"),
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash-preview-tts:generateContent"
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
