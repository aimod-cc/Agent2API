//! 自定义上游的 OpenAI 语音转写转发（POST {baseUrl}/audio/transcriptions）。
//!
//! 标准透传链路：
//!   - 将入站解析后的音频与表单字段打包为标准 `multipart/form-data`（`file` + `model` +
//!     客户端透传字段如 `language` / `prompt` / `response_format` / `temperature` /
//!     `timestamp_granularities[]` 等，保序并支持同名重复字段）；
//!   - 上游响应按原始字节 + 上游 `Content-Type` 经 base64 封入 `ForwardOutcome::Completion`，
//!     兼顾 `json` / `verbose_json` 与 `text` / `srt` / `vtt` 等纯文本格式。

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

use super::embeddings::detail_from_payload;
use super::{apply_user_agent_override, describe_proxy, errors, ProviderQuirks};

/// 转写响应体上限（16 MiB，足以容纳长音频 verbose_json / 词级时间戳）。
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn resolve_endpoint_url(base_url: &str, url_suffix: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let base = if lower.ends_with("/audio/transcriptions") {
        &trimmed[..trimmed.len() - "/audio/transcriptions".len()]
    } else {
        trimmed
    };
    format!("{base}/audio/transcriptions{url_suffix}")
}

fn build_multipart_payload(
    body: &Value,
    wire_model: &str,
    quirks: &ProviderQuirks,
) -> Result<(Value, Value), GatewayError> {
    let meta = body
        .get("_wb_transcription")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            GatewayError::bad_request("语音转写请求缺少音频上传数据")
                .with_code("invalid_transcription_input")
        })?;
    let file = meta
        .get("file")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            GatewayError::bad_request("语音转写请求缺少音频文件 file")
                .with_code("invalid_transcription_input")
        })?;
    let filename = file
        .get("filename")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("audio.wav")
        .to_string();
    let content_type = file
        .get("content_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("application/octet-stream")
        .to_string();
    let encoded = file
        .get("base64")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            GatewayError::bad_request("语音转写音频文件内容不能为空")
                .with_code("invalid_transcription_input")
        })?
        .to_string();
    let bytes = file.get("bytes").and_then(Value::as_u64).unwrap_or(0);

    let mut entries: Vec<(String, String)> = Vec::new();
    entries.push(("model".to_string(), wire_model.to_string()));
    if let Some(fields) = meta.get("fields").and_then(Value::as_array) {
        for pair in fields {
            let Some(items) = pair.as_array().filter(|items| items.len() == 2) else {
                continue;
            };
            let Some(name) = items[0].as_str().map(str::trim).filter(|name| !name.is_empty()) else {
                continue;
            };
            if name == "model" || name == "file" || name.starts_with("_wb_") {
                continue;
            }
            let Some(value) = items[1].as_str() else {
                continue;
            };
            entries.push((name.to_string(), value.to_string()));
        }
    }
    apply_extra_body_to_entries(quirks, &mut entries);

    let field_entries: Vec<Value> = entries
        .iter()
        .map(|(k, v)| json!([k, v]))
        .collect();
    let envelope = json!({
        "multipart": {
            "fields": {},
            "field_entries": field_entries,
            "files": [{
                "field": "file",
                "filename": filename,
                "content_type": content_type,
                "base64": encoded,
            }],
        }
    });
    let summary = json!({
        "model": wire_model,
        "fields": entries
            .iter()
            .filter(|(k, _)| k != "model")
            .map(|(k, v)| json!([k, v]))
            .collect::<Vec<_>>(),
        "file": {
            "filename": filename,
            "content_type": content_type,
            "bytes": bytes,
        },
    });
    Ok((envelope, summary))
}

fn apply_extra_body_to_entries(quirks: &ProviderQuirks, entries: &mut Vec<(String, String)>) {
    if quirks.extra_body.is_empty() {
        return;
    }
    for (key, value) in &quirks.extra_body {
        if custom_providers::is_protected_extra_body_key(key) || key == "file" {
            continue;
        }
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(_) | Value::Bool(_) => value.to_string(),
            _ => continue,
        };
        let exists = entries.iter().any(|(name, _)| name == key);
        if quirks.extra_body_override {
            entries.retain(|(name, _)| name != key);
            entries.push((key.clone(), text));
        } else if !exists {
            entries.push((key.clone(), text));
        }
    }
}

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
    if !custom_providers::is_transcription_protocol(&protocol_owned) {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为语音转写协议（当前为 {protocol_owned}），请在模型管理中将请求协议调整为 Transcription",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("transcription_not_supported"));
    }
    telemetry.note_upstream_protocol(custom_providers::PROTOCOL_TRANSCRIPTION);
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
    let url = resolve_endpoint_url(&base_url, &quirks.url_suffix);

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
    if wire_model.is_empty() {
        return Err(GatewayError::bad_request("model 必须是非空字符串")
            .with_code("invalid_transcription_input"));
    }

    let (envelope, capture_body) = build_multipart_payload(body, &wire_model, &quirks)?;

    let api_key = credential.api_key.trim();
    let mut headers = vec![("Content-Type".to_string(), "multipart/form-data".to_string())];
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
    let payload = serde_json::to_string(&envelope).map_err(|error| {
        GatewayError::with_status(500, format!("语音转写请求体序列化失败: {error}"))
    })?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);

    logging::verbose(
        "[CustomProvider]",
        &format!(
            "POST {url} protocol=transcription model={wire_model} account={account_id} 出口={}",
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
        .map_err(|_| GatewayError::with_status(502, "读取上游语音转写错误响应超时"))?;
        return Err(errors::from_detail(status, &detail, &response_headers));
    }

    let bytes = read_response_bytes(response, status, budget, telemetry).await?;
    let upstream_content_type = response_headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("application/json; charset=utf-8")
        .to_string();
    let mime = upstream_content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let is_json = mime == "application/json" || mime.ends_with("+json");

    let extracted_text = if is_json {
        let parsed: Value = serde_json::from_slice(&bytes)
            .map_err(|_| GatewayError::with_status(502, "上游语音转写响应不是有效 JSON"))?;
        if parsed.get("error").is_some_and(|error| !error.is_null()) && parsed.get("text").is_none()
        {
            let detail = detail_from_payload(&parsed, "上游语音转写接口返回错误");
            return Err(errors::from_detail(status, &detail, &response_headers));
        }
        if let Some(usage) = parsed.get("usage") {
            telemetry.report_usage(usage);
        }
        parsed
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        std::str::from_utf8(&bytes).ok().map(str::to_string)
    };

    let body_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(ForwardOutcome::Completion {
        body: json!({
            "contentType": upstream_content_type,
            "bodyBase64": body_b64,
            "text": extracted_text,
        }),
    })
}

async fn read_response_bytes(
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
                        "上游语音转写响应传输中断: {}",
                        crate::server::core::egress::describe_error_detail(&error)
                    ),
                )
            })?;
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(GatewayError::with_status(
                    502,
                    "上游语音转写响应超过 16 MiB 上限",
                ));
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
            .map_err(|_| GatewayError::with_status(504, "上游语音转写响应超时"))?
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
    fn resolve_endpoint_url_normalizes_trailing_path_and_suffix() {
        assert_eq!(
            resolve_endpoint_url("https://api.openai.com/v1/", ""),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(
            resolve_endpoint_url("https://api.openai.com/v1/audio/transcriptions", "?foo=1"),
            "https://api.openai.com/v1/audio/transcriptions?foo=1"
        );
        assert_eq!(
            resolve_endpoint_url("http://127.0.0.1:8000/v1", ""),
            "http://127.0.0.1:8000/v1/audio/transcriptions"
        );
    }

    #[test]
    fn build_multipart_payload_preserves_repeated_fields_and_applies_extra_body() {
        let mut provider = json!({
            "extraBody": {
                "language": "en",
                "response_format": "verbose_json",
                "model": "ignored-model",
                "file": "ignored-file"
            },
            "extraBodyMode": "default"
        });
        let quirks = ProviderQuirks::from_provider(&provider);
        let body = json!({
            "model": "whisper-alias",
            "_wb_transcription": {
                "file": {
                    "filename": "clip.wav",
                    "content_type": "audio/wav",
                    "base64": base64::engine::general_purpose::STANDARD.encode(b"RIFFdemo"),
                    "bytes": 8
                },
                "fields": [
                    ["language", "zh"],
                    ["languages[]", "zh"],
                    ["languages[]", "en"],
                    ["keywords[]", "Agent2API"]
                ]
            }
        });
        let (envelope, summary) = build_multipart_payload(&body, "whisper-1", &quirks).unwrap();
        let entries = envelope["multipart"]["field_entries"].as_array().unwrap();
        assert_eq!(entries[0], json!(["model", "whisper-1"]));
        // language 已由客户端传入，default 模式下不覆盖
        assert!(entries.contains(&json!(["language", "zh"])));
        assert!(!entries.contains(&json!(["language", "en"])));
        // response_format 缺省时由 extraBody 补充
        assert!(entries.contains(&json!(["response_format", "verbose_json"])));
        // 重复同名字段完整保留
        assert!(entries.contains(&json!(["languages[]", "zh"])));
        assert!(entries.contains(&json!(["languages[]", "en"])));
        assert!(entries.contains(&json!(["keywords[]", "Agent2API"])));
        assert_eq!(summary["file"]["bytes"], json!(8));

        // override 模式会覆盖 language，但绝不覆盖受保护的 model / file
        provider["extraBodyMode"] = json!("override");
        let override_quirks = ProviderQuirks::from_provider(&provider);
        let (envelope2, _) = build_multipart_payload(&body, "whisper-1", &override_quirks).unwrap();
        let entries2 = envelope2["multipart"]["field_entries"].as_array().unwrap();
        assert_eq!(entries2[0], json!(["model", "whisper-1"]));
        assert!(entries2.contains(&json!(["language", "en"])));
        assert!(!entries2.contains(&json!(["language", "zh"])));
    }
}
