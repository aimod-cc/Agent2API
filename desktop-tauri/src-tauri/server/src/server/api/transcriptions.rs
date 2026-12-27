//! OpenAI 语音转写入口（POST /v1/audio/transcriptions）。
//!
//! 仅支持标准 OpenAI `multipart/form-data` 契约（`file` + `model` + 可选扩展字段），
//! 鉴权、模型绑定、Key 白名单、多账号选路重试与请求统计复用网关主链；
//! 不承接厂商私有路径（如 `/v1/tools/asr`）或重复 `/v1/v1/` 前缀。

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::{Extension, FromRequest, Multipart, Request, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use base64::Engine;
use serde_json::{json, Value};

use crate::server::core::key_scope::KeyScope;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors::GatewayError;
use crate::server::{logging, ServerState};

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{self, RecordContext};

/// 单音频文件上限：25 MiB（与 OpenAI `/v1/audio/transcriptions` 官方规范对齐）。
pub(super) const MAX_AUDIO_FILE_BYTES: usize = 25 * 1024 * 1024;
/// multipart 整体请求体上限：28 MiB（给 25 MiB 音频文件留足表单边界与扩展字段空间）。
pub(super) const MAX_REQUEST_BYTES: usize = 28 * 1024 * 1024;
const MAX_MODEL_CHARS: usize = 256;
const MAX_FORM_FIELDS: usize = 64;
const MAX_FIELD_VALUE_BYTES: usize = 128 * 1024;

fn invalid(message: impl Into<String>) -> GatewayError {
    GatewayError::bad_request(message).with_code("invalid_transcription_input")
}

/// 实际生效的上限：语音转写固定上限与网关配置上限中较小者。
fn effective_request_limit() -> usize {
    crate::server::http::configured_inference_limit()
        .map_or(MAX_REQUEST_BYTES, |limit| limit.min(MAX_REQUEST_BYTES))
}

fn format_limit(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if bytes % MIB == 0 {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} 字节")
    }
}

fn safe_field_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !name.starts_with("_wb_")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-[]".contains(&byte))
}

fn extension_from_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" | "audio/opus" | "application/ogg" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/webm" | "video/webm" => "webm",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "video/mp4" => "mp4",
        _ => "wav",
    }
}

fn mime_from_extension(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "wav" => "audio/wav",
        "mp3" | "mpga" | "mpeg" => "audio/mpeg",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "webm" => "audio/webm",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// 将客户端上传文件名清洗为安全的 ASCII 文件名（保留后缀，避免中文或空格被出站 multipart 拒绝）。
fn sanitize_audio_filename(raw: Option<&str>, content_type: &str) -> String {
    let base = raw
        .and_then(|name| name.rsplit(['/', '\\']).next())
        .map(str::trim)
        .unwrap_or("");
    let (stem_raw, ext_raw) = match base.rsplit_once('.') {
        Some((stem, ext)) => (stem, ext),
        None => (base, ""),
    };
    let ext: String = ext_raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase();
    let final_ext = if ext.is_empty() {
        extension_from_mime(content_type).to_string()
    } else {
        ext
    };
    let stem: String = stem_raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed_stem = stem.trim_matches('_');
    let final_stem = if trimmed_stem.is_empty() {
        "audio"
    } else {
        &trimmed_stem[..trimmed_stem.len().min(64)]
    };
    format!("{final_stem}.{final_ext}")
}

fn normalize_content_type(raw: Option<&str>, filename: &str) -> String {
    if let Some(value) = raw {
        let mime = value.split(';').next().unwrap_or("").trim();
        if !mime.is_empty()
            && mime.len() <= 128
            && mime.contains('/')
            && mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/+-._".contains(&b))
        {
            return mime.to_ascii_lowercase();
        }
    }
    let ext = filename.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    mime_from_extension(ext).to_string()
}

/// 生成一段最小合法 16 kHz / 16-bit 单声道 PCM WAV（0.5 秒，16,044 字节），
/// 供管理面板「测试模型」验证语音转写上游连通性。
pub(crate) fn synthetic_test_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 16_000;
    const NUM_CHANNELS: u16 = 1;
    const BITS_PER_SAMPLE: u16 = 16;
    const NUM_SAMPLES: u32 = 8_000; // 0.5 秒
    let data_bytes: u32 = NUM_SAMPLES * u32::from(NUM_CHANNELS) * u32::from(BITS_PER_SAMPLE / 8);
    let byte_rate: u32 = SAMPLE_RATE * u32::from(NUM_CHANNELS) * u32::from(BITS_PER_SAMPLE / 8);
    let block_align: u16 = NUM_CHANNELS * (BITS_PER_SAMPLE / 8);
    let riff_size: u32 = 36 + data_bytes;

    let mut out = Vec::with_capacity((44 + data_bytes) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format = 1
    out.extend_from_slice(&NUM_CHANNELS.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    // 静音 PCM 数据（足够多数 ASR 端点正常通过音频解码并返回 200）
    out.resize(44 + data_bytes as usize, 0);
    out
}

/// 构造 `ForwardRequest::body` 所需的内部载荷与轻量调试摘要。
pub(crate) fn build_internal_payload(
    model: &str,
    filename: &str,
    content_type: &str,
    audio_bytes: &[u8],
    fields: &[(String, String)],
) -> (Value, Value) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(audio_bytes);
    let field_pairs: Vec<Value> = fields.iter().map(|(k, v)| json!([k, v])).collect();
    let payload = json!({
        "model": model,
        "_wb_transcription": {
            "file": {
                "filename": filename,
                "content_type": content_type,
                "base64": encoded,
                "bytes": audio_bytes.len(),
            },
            "fields": field_pairs,
        }
    });
    let summary = json!({
        "model": model,
        "file": {
            "filename": filename,
            "content_type": content_type,
            "bytes": audio_bytes.len(),
        },
        "fields": field_pairs,
    });
    (payload, summary)
}

struct ParsedTranscription {
    payload: Value,
    summary: Value,
}

async fn parse(request: Request) -> Result<ParsedTranscription, GatewayError> {
    let (parts, body) = request.into_parts();
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.starts_with("multipart/form-data") {
        return Err(invalid(
            "语音转写请使用 multipart/form-data 上传音频 file 与 model",
        ));
    }
    let limit = effective_request_limit();
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        GatewayError::with_status(
            413,
            format!("语音转写请求总大小不得超过 {}", format_limit(limit)),
        )
    })?;
    let request = Request::from_parts(parts, Body::from(bytes));
    let mut multipart = Multipart::from_request(request, &())
        .await
        .map_err(|_| invalid("无法解析 multipart/form-data，请检查 boundary"))?;

    let mut model: Option<String> = None;
    let mut file_data: Option<(String, String, Vec<u8>)> = None;
    let mut fields: Vec<(String, String)> = Vec::new();

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| invalid("语音转写上传表单不完整"))?
    {
        let name = field.name().unwrap_or("").to_string();
        if !safe_field_name(&name) {
            return Err(invalid("语音转写表单字段名无效"));
        }
        if name == "file" {
            if file_data.is_some() {
                return Err(invalid("语音转写只支持上传单个 file 音频文件"));
            }
            let raw_filename = field.file_name().map(str::to_string);
            let raw_mime = field.content_type().map(str::to_string);
            let mut data = Vec::new();
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| invalid("音频文件上传中断"))?
            {
                if data.len().saturating_add(chunk.len()) > MAX_AUDIO_FILE_BYTES {
                    return Err(GatewayError::with_status(
                        413,
                        format!(
                            "单个音频文件不得超过 {}",
                            format_limit(MAX_AUDIO_FILE_BYTES)
                        ),
                    ));
                }
                data.extend_from_slice(&chunk);
            }
            if data.is_empty() {
                return Err(invalid("音频文件 file 不能为空"));
            }
            let mime_hint = raw_mime.as_deref().unwrap_or("");
            let filename = sanitize_audio_filename(raw_filename.as_deref(), mime_hint);
            let mime = normalize_content_type(raw_mime.as_deref(), &filename);
            file_data = Some((filename, mime, data));
            continue;
        }
        let text = field
            .text()
            .await
            .map_err(|_| invalid(format!("参数 {name} 必须是 UTF-8 文本")))?;
        if text.len() > MAX_FIELD_VALUE_BYTES {
            return Err(invalid(format!("参数 {name} 长度超出限制")));
        }
        if name == "model" {
            if model.is_some() {
                return Err(invalid("参数 model 不能重复提交"));
            }
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                return Err(invalid("model 必须是非空字符串"));
            }
            if trimmed.chars().count() > MAX_MODEL_CHARS {
                return Err(invalid(format!("model 最多 {MAX_MODEL_CHARS} 个字符")));
            }
            model = Some(trimmed);
            continue;
        }
        if name == "stream" {
            let trimmed = text.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && trimmed != "false" && trimmed != "0" {
                return Err(invalid("当前语音转写暂不支持流式响应，请使用 stream=false"));
            }
            continue;
        }
        if name == "temperature" {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let valid = trimmed
                    .parse::<f64>()
                    .is_ok_and(|value| value.is_finite() && (0.0..=2.0).contains(&value));
                if !valid {
                    return Err(invalid("temperature 必须是 0 ~ 2 之间的数字"));
                }
            }
        }
        if fields.len() >= MAX_FORM_FIELDS {
            return Err(invalid("语音转写表单字段数量过多"));
        }
        fields.push((name, text));
    }

    let Some(model) = model else {
        return Err(invalid("model 是必填字段"));
    };
    let Some((filename, mime, data)) = file_data else {
        return Err(invalid("file 是必填音频文件字段"));
    };
    let (payload, summary) = build_internal_payload(&model, &filename, &mime, &data, &fields);
    Ok(ParsedTranscription { payload, summary })
}

/// POST /v1/audio/transcriptions
pub(crate) async fn create(
    State(state): State<ServerState>,
    headers: HeaderMap,
    scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    request: Request,
) -> Response {
    let started_at = logging::now_ms();
    let source = pipeline::request_source(&headers, key_identity, client_ip);
    let parsed = match parse(request).await {
        Ok(parsed) => parsed,
        Err(error) => {
            pipeline::record_early_failure(
                &state,
                started_at,
                "",
                "",
                "transcription",
                &source,
                &error,
            );
            return error.payload_response();
        }
    };
    match execute(
        &state,
        parsed,
        TranscriptionExecution {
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
            .unwrap_or_else(|_| {
                GatewayError::with_status(500, "语音转写响应构造失败").payload_response()
            }),
        Err(error) => error.payload_response(),
    }
}

struct TranscriptionExecution {
    headers: HeaderMap,
    scope: Option<KeyScope>,
    key_source: Option<Arc<crate::server::config::model_key_source::Source>>,
    source: crate::server::request_stats::RequestSource,
    started_at: i64,
}

async fn execute(
    state: &ServerState,
    parsed: ParsedTranscription,
    input: TranscriptionExecution,
) -> Result<(String, Vec<u8>), GatewayError> {
    let telemetry = Arc::new(RequestTelemetry::with_model_key(input.key_source.clone()));
    let TranscriptionExecution {
        headers,
        scope,
        key_source: _,
        source,
        started_at,
    } = input;
    let ParsedTranscription {
        mut payload,
        summary,
    } = parsed;
    let client_model = pipeline::model_field_text(&payload);
    let state_copy = state.clone();
    let scope_copy = scope.clone();
    let (prepared, resolved) = crate::server::core::blocking::run(move || {
        let resolved =
            pipeline::resolve_transcription_model(&state_copy, &mut payload, scope_copy.as_ref());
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
                "transcription",
                &source,
                &error,
            );
            return Err(error);
        }
    };
    let summary_bytes = serde_json::to_vec(&summary)
        .map_err(|_| GatewayError::bad_request("语音转写摘要无法序列化"))?;
    pipeline::write_debug_files(
        &summary_bytes,
        "POST",
        "/v1/audio/transcriptions",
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
        "transcription",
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
    let raw_request = pipeline::capture_raw_body(&summary_bytes);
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
    let outcome = state.upstream().create_transcription(request).await;
    let mut failure: Option<GatewayError> = None;
    let (status, raw_response, error, result) = match outcome {
        Ok(ForwardOutcome::Completion { body }) => {
            let content_type = body
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or("application/json; charset=utf-8")
                .to_string();
            let encoded = body.get("bodyBase64").and_then(Value::as_str).unwrap_or("");
            match base64::engine::general_purpose::STANDARD.decode(encoded.trim()) {
                Ok(bytes) => {
                    let captured = pipeline::capture_raw_body(&bytes);
                    (200, captured, None, Some((content_type, bytes)))
                }
                Err(_) => {
                    let err = GatewayError::with_status(502, "上游语音转写响应解码失败");
                    let message = err.message.clone();
                    failure = Some(err);
                    (502, None, Some(message), None)
                }
            }
        }
        Ok(ForwardOutcome::Stream { .. } | ForwardOutcome::Native(_)) => {
            let err = GatewayError::with_status(502, "上游错误地将语音转写当作对话流返回");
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
            client_protocol: "transcription".to_string(),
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
    match result {
        Some((content_type, bytes)) => Ok((content_type, bytes)),
        None => Err(failure.unwrap_or_else(|| GatewayError::with_status(502, "语音转写失败"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multipart_request(boundary: &str, body: Vec<u8>) -> Request {
        Request::builder()
            .method("POST")
            .uri("/v1/audio/transcriptions")
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body))
            .unwrap()
    }

    #[test]
    fn sanitize_audio_filename_handles_unicode_spaces_and_missing_ext() {
        assert_eq!(sanitize_audio_filename(Some("录音 01.WAV"), "audio/wav"), "01.wav");
        assert_eq!(sanitize_audio_filename(Some("语音.wav"), "audio/wav"), "audio.wav");
        assert_eq!(sanitize_audio_filename(Some("speech"), "audio/mpeg"), "speech.mp3");
        assert_eq!(sanitize_audio_filename(None, "audio/ogg"), "audio.ogg");
        assert_eq!(
            sanitize_audio_filename(Some("../evil/clip-1.m4a"), "audio/mp4"),
            "clip-1.m4a"
        );
    }

    #[test]
    fn synthetic_test_wav_has_valid_riff_wave_header() {
        let wav = synthetic_test_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        let riff_size = u32::from_le_bytes(wav[4..8].try_into().unwrap());
        let data_size = u32::from_le_bytes(wav[40..44].try_into().unwrap());
        assert_eq!(riff_size as usize + 8, wav.len());
        assert_eq!(data_size as usize + 44, wav.len());
        assert_eq!(data_size, 16_000);
    }

    #[tokio::test]
    async fn parse_accepts_openai_and_repeated_sayhand_fields() {
        let boundary = "----wb-asr-test";
        let mut raw = Vec::new();
        let wav = synthetic_test_wav();
        raw.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nzh\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"languages[]\"\r\n\r\nzh\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"languages[]\"\r\n\r\nen\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"keywords[]\"\r\n\r\nAgent2API\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"录音.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
            )
            .as_bytes(),
        );
        raw.extend_from_slice(&wav);
        raw.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let parsed = parse(multipart_request(boundary, raw))
            .await
            .expect("should parse valid multipart");
        assert_eq!(parsed.payload["model"], json!("whisper-1"));
        assert_eq!(
            parsed.payload["_wb_transcription"]["file"]["filename"],
            json!("audio.wav")
        );
        assert_eq!(
            parsed.payload["_wb_transcription"]["file"]["bytes"],
            json!(wav.len())
        );
        let fields = parsed.payload["_wb_transcription"]["fields"]
            .as_array()
            .unwrap();
        assert_eq!(
            fields,
            &vec![
                json!(["language", "zh"]),
                json!(["languages[]", "zh"]),
                json!(["languages[]", "en"]),
                json!(["keywords[]", "Agent2API"]),
            ]
        );
    }

    #[tokio::test]
    async fn parse_rejects_missing_file_non_multipart_and_stream_true() {
        let json_req = Request::builder()
            .method("POST")
            .uri("/v1/audio/transcriptions")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"model":"whisper-1"}"#))
            .unwrap();
        assert!(parse(json_req).await.is_err());

        let boundary = "----wb-asr-bad";
        let missing_file = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n--{boundary}--\r\n"
        );
        assert!(parse(multipart_request(boundary, missing_file.into_bytes()))
            .await
            .is_err());

        let stream_true = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"stream\"\r\n\r\ntrue\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n\
             --{boundary}--\r\n"
        );
        assert!(parse(multipart_request(boundary, stream_true.into_bytes()))
            .await
            .is_err());
    }
}
