//! Ollama 兼容入口（服务 Visual Studio Copilot Chat BYOM 等本地 Ollama 客户端）。
//!
//! 暴露端点：
//!   GET  /api/version                  返回兼容版本号
//!   GET  /api/tags                     返回可用模型列表（复用聚合目录 + 可选 KeyScope）
//!   GET  /api/ps                       返回运行中模型列表（空数组探针）
//!   POST /api/show                     返回模型详情与能力声明（capabilities / context_length）
//!   POST /api/chat                     Ollama 原生对话接口（内部转 OpenAI 复用主转发链路）
//!
//! 另外 `POST /openai/v1/chat/completions` 在 `http.rs` 直接复用 `api::chat::chat_completions`。

use std::sync::Arc;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{Extension, State};
use axum::http::{header, Extensions, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::server::errors::GatewayError;
use crate::server::http::raw_json;
use crate::server::ServerState;

const OLLAMA_COMPAT_VERSION: &str = "0.12.0";
/// 模型条目没声明输入窗口时的兜底值。它只该是「探测不到」的退路，
/// 不该被当成真实窗口 —— 取不到真实值时会静默按 128k 截断，掩盖字段缺失。
const DEFAULT_CONTEXT_LENGTH: u64 = 128_000;

/// GET /api/version
pub async fn version() -> Response {
    raw_json(json!({ "version": OLLAMA_COMPAT_VERSION }))
}

/// GET /api/ps
pub async fn ps() -> Response {
    raw_json(json!({ "models": [] }))
}

/// GET /api/tags
pub async fn tags(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let scope = match optional_key_scope(&headers, &extensions) {
        Ok(scope) => scope,
        Err(resp) => return resp,
    };
    let body = crate::server::core::providers::catalog::models_response(
        state.store(),
        scope.as_ref(),
    );
    let empty = Vec::new();
    let items = body.get("data").and_then(Value::as_array).unwrap_or(&empty);
    let modified_at = refreshed_iso(&body);
    let models: Vec<Value> = items
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim();
            if id.is_empty() {
                return None;
            }
            let family = infer_family(id);
            Some(json!({
                "name": id,
                "model": id,
                "modified_at": modified_at,
                "size": 0,
                "digest": "",
                "details": {
                    "parent_model": "",
                    "format": "gguf",
                    "family": family,
                    "families": [family],
                    "parameter_size": "unknown",
                    "quantization_level": "unknown"
                }
            }))
        })
        .collect();
    raw_json(json!({ "models": models }))
}

/// POST /api/show
pub async fn show(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    let scope = match optional_key_scope(&headers, &extensions) {
        Ok(scope) => scope,
        Err(resp) => return resp,
    };
    let parsed = match serde_json::from_slice::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "error": "invalid request body" })),
            )
                .into_response();
        }
    };
    let requested = parsed
        .get("model")
        .or_else(|| parsed.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if requested.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "error": "model is required" })),
        )
            .into_response();
    }

    let catalog = crate::server::core::providers::catalog::models_response(
        state.store(),
        scope.as_ref(),
    );
    let item = find_catalog_model(&catalog, requested);
    let family = infer_family(requested);
    let context_length = item
        .and_then(extract_context_length)
        .unwrap_or(DEFAULT_CONTEXT_LENGTH);

    let mut capabilities = vec!["completion", "tools"];
    if item.map(supports_vision).unwrap_or(false) {
        capabilities.push("vision");
    }
    if item.map(supports_thinking).unwrap_or(false) {
        capabilities.push("thinking");
    }

    let mut model_info = Map::new();
    model_info.insert("general.architecture".into(), json!(family));
    model_info.insert("general.basename".into(), json!(requested));
    model_info.insert(format!("{family}.context_length"), json!(context_length));

    raw_json(json!({
        "modelfile": format!("FROM {requested}"),
        "parameters": "",
        "template": "{{ .Prompt }}",
        "details": {
            "parent_model": "",
            "format": "gguf",
            "family": family,
            "families": [family],
            "parameter_size": "unknown",
            "quantization_level": "unknown"
        },
        "model_info": Value::Object(model_info),
        "capabilities": capabilities
    }))
}

/// POST /api/chat
pub async fn chat(
    State(state): State<ServerState>,
    headers: HeaderMap,
    key_scope: Option<Extension<crate::server::core::key_scope::KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    let parsed = match serde_json::from_slice::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => {
            return GatewayError::bad_request("请求体必须是 JSON 对象").payload_response();
        }
    };
    let requested_model = parsed
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    // Ollama /api/chat 规范：未显式传 stream 时默认为 true（流式）
    let stream = parsed
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let openai_req = ollama_chat_to_openai(&parsed, stream);
    let openai_bytes = match serde_json::to_vec(&openai_req) {
        Ok(bytes) => Bytes::from(bytes),
        Err(err) => {
            return GatewayError::with_status(500, format!("序列化请求失败: {err}"))
                .payload_response();
        }
    };

    let response = super::chat::chat_completions(
        State(state),
        headers,
        key_scope,
        key_identity,
        key_source,
        client_ip,
        openai_bytes,
    )
    .await;

    if !response.status().is_success() {
        return response;
    }

    if !stream {
        let status = response.status();
        let bytes = match to_bytes(response.into_body(), usize::MAX).await {
            Ok(collected) => collected,
            Err(err) => {
                return GatewayError::with_status(502, format!("读取响应体失败: {err}"))
                    .payload_response();
            }
        };
        let openai_resp: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => return (status, bytes).into_response(),
        };
        return raw_json(openai_to_ollama_non_stream(&openai_resp, &requested_model));
    }

    // 流式：把 OpenAI SSE 实时转成 Ollama NDJSON（application/x-ndjson）
    let data_stream = response.into_body().into_data_stream();
    let ndjson_stream = sse_to_ollama_ndjson_stream(data_stream, requested_model);
    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-ndjson"),
        )
        .header(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"))
        .body(Body::from_stream(ndjson_stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn optional_key_scope(
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<Option<crate::server::core::key_scope::KeyScope>, Response> {
    if headers.contains_key("x-api-key") || headers.contains_key(header::AUTHORIZATION) {
        let auth_result = super::model_access::authenticate(headers, "");
        crate::server::http::record_gateway_auth_outcome(headers, extensions, &auth_result);
        match auth_result {
            Ok(access) => Ok(access.scope),
            Err(error) => Err(error.payload_response()),
        }
    } else {
        Ok(None)
    }
}

fn refreshed_iso(body: &Value) -> String {
    if let Some(ms) = body.pointer("/meta/lastRefreshedAt").and_then(Value::as_i64) {
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(ms) {
            return dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        }
    }
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn find_catalog_model<'a>(catalog: &'a Value, requested: &str) -> Option<&'a Value> {
    let items = catalog.get("data").and_then(Value::as_array)?;
    let stripped = requested.strip_suffix(":latest");
    let match_exact = |target: &str| {
        items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(target))
    };
    let match_ignore_case = |target: &str| {
        items.iter().find(|item| {
            item.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.eq_ignore_ascii_case(target))
        })
    };
    match_exact(requested)
        .or_else(|| stripped.and_then(match_exact))
        .or_else(|| match_ignore_case(requested))
        .or_else(|| stripped.and_then(match_ignore_case))
}

fn extract_context_length(item: &Value) -> Option<u64> {
    // `/v1/models` 的条目由 `core::models::shape` 导出，键名统一转成 snake_case
    // （`maxInputTokens` → `max_input_tokens`），所以 catalog 里的键是
    // `max_input_tokens`；camelCase 只在未过 shape 的原始模型条目上出现。
    // 两边都认，否则永远取不到、静默落到 DEFAULT_CONTEXT_LENGTH。
    [
        "max_input_tokens",
        "maxInputTokens",
        "context_window",
        "contextWindow",
        "context_length",
    ]
    .into_iter()
    .find_map(|key| item.get(key).and_then(Value::as_u64).filter(|&v| v > 0))
}

fn supports_vision(item: &Value) -> bool {
    if let Some(supported) = [
        "supports_images",
        "supportsImages",
        "supports_vision",
        "supportsVision",
        "vision",
    ]
    .into_iter()
    .find_map(|key| item.get(key).and_then(Value::as_bool))
    {
        return supported;
    }
    item.get("input_modalities")
        .and_then(Value::as_array)
        .is_some_and(|modalities| {
            modalities
                .iter()
                .any(|m| m.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
        })
}

fn supports_thinking(item: &Value) -> bool {
    [
        "supports_reasoning",
        "supportsReasoning",
        "supports_thinking",
        "thinking",
    ]
    .into_iter()
    .find_map(|key| item.get(key).and_then(Value::as_bool))
    .unwrap_or(false)
}

fn infer_family(model_id: &str) -> &'static str {
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("claude") {
        "claude"
    } else if lower.contains("gpt") || lower.contains("o1") || lower.contains("o3") || lower.contains("o4") {
        "gpt"
    } else if lower.contains("gemini") {
        "gemini"
    } else if lower.contains("deepseek") {
        "deepseek"
    } else if lower.contains("qwen") {
        "qwen2"
    } else if lower.contains("glm") {
        "glm"
    } else if lower.contains("llama") {
        "llama"
    } else {
        "llama"
    }
}

fn ollama_chat_to_openai(req: &Value, stream: bool) -> Value {
    let mut out = Map::new();
    if let Some(model) = req.get("model").and_then(Value::as_str) {
        out.insert("model".into(), json!(model));
    }
    out.insert("stream".into(), json!(stream));
    if stream {
        out.insert("stream_options".into(), json!({ "include_usage": true }));
    }

    if let Some(messages) = req.get("messages").and_then(Value::as_array) {
        let converted: Vec<Value> = messages.iter().map(convert_ollama_message).collect();
        out.insert("messages".into(), Value::Array(converted));
    }
    if let Some(tools) = req.get("tools").filter(|v| v.is_array()) {
        out.insert("tools".into(), tools.clone());
    }
    if let Some(options) = req.get("options").and_then(Value::as_object) {
        if let Some(v) = options.get("temperature") {
            out.insert("temperature".into(), v.clone());
        }
        if let Some(v) = options.get("top_p") {
            out.insert("top_p".into(), v.clone());
        }
        if let Some(v) = options.get("num_predict") {
            out.insert("max_tokens".into(), v.clone());
        }
        if let Some(v) = options.get("stop") {
            out.insert("stop".into(), v.clone());
        }
    }
    Value::Object(out)
}

fn convert_ollama_message(msg: &Value) -> Value {
    let mut out = Map::new();
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
    out.insert("role".into(), json!(role));

    let text = msg.get("content").and_then(Value::as_str).unwrap_or("");
    if let Some(images) = msg.get("images").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let mut parts = Vec::with_capacity(images.len() + 1);
        if !text.is_empty() {
            parts.push(json!({ "type": "text", "text": text }));
        }
        for img in images {
            if let Some(b64) = img.as_str() {
                let url = if b64.starts_with("data:") {
                    b64.to_string()
                } else {
                    format!("data:image/png;base64,{b64}")
                };
                parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
            }
        }
        out.insert("content".into(), Value::Array(parts));
    } else if let Some(content) = msg.get("content") {
        out.insert("content".into(), content.clone());
    } else {
        out.insert("content".into(), json!(""));
    }

    if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
        let converted_calls: Vec<Value> = tool_calls
            .iter()
            .enumerate()
            .map(|(idx, tc)| {
                let id = tc
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{idx}"));
                let name = tc
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = match tc.pointer("/function/arguments") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => "{}".to_string(),
                };
                json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args
                    }
                })
            })
            .collect();
        out.insert("tool_calls".into(), Value::Array(converted_calls));
    }
    if let Some(tool_call_id) = msg.get("tool_call_id") {
        out.insert("tool_call_id".into(), tool_call_id.clone());
    }
    Value::Object(out)
}

fn openai_to_ollama_non_stream(resp: &Value, fallback_model: &str) -> Value {
    let model = resp
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model);
    let choice = resp.pointer("/choices/0");
    let message = choice.and_then(|c| c.get("message"));
    let content = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let thinking = message
        .and_then(|m| m.get("reasoning_content").or_else(|| m.get("reasoning")))
        .and_then(Value::as_str);

    let mut msg_obj = Map::new();
    msg_obj.insert("role".into(), json!("assistant"));
    msg_obj.insert("content".into(), json!(content));
    if let Some(t) = thinking.filter(|s| !s.is_empty()) {
        msg_obj.insert("thinking".into(), json!(t));
    }
    if let Some(calls) = message.and_then(|m| m.get("tool_calls")).and_then(Value::as_array) {
        let ollama_calls: Vec<Value> = calls.iter().map(openai_tool_call_to_ollama).collect();
        if !ollama_calls.is_empty() {
            msg_obj.insert("tool_calls".into(), Value::Array(ollama_calls));
        }
    }

    let done_reason = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        .unwrap_or("stop");
    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert(
        "created_at".into(),
        json!(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()),
    );
    out.insert("message".into(), Value::Object(msg_obj));
    out.insert("done".into(), json!(true));
    out.insert("done_reason".into(), json!(done_reason));
    if let Some(prompt_tokens) = resp.pointer("/usage/prompt_tokens").and_then(Value::as_u64) {
        out.insert("prompt_eval_count".into(), json!(prompt_tokens));
    }
    if let Some(completion_tokens) = resp.pointer("/usage/completion_tokens").and_then(Value::as_u64) {
        out.insert("eval_count".into(), json!(completion_tokens));
    }
    Value::Object(out)
}

fn openai_tool_call_to_ollama(tc: &Value) -> Value {
    let name = tc
        .pointer("/function/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let args = match tc.pointer("/function/arguments") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({})),
        Some(v) if v.is_object() => v.clone(),
        _ => json!({}),
    };
    json!({
        "function": {
            "name": name,
            "arguments": args
        }
    })
}

fn sse_to_ollama_ndjson_stream<S, E>(
    mut upstream: S,
    fallback_model: String,
) -> ReceiverStream<Result<Bytes, std::io::Error>>
where
    S: futures::Stream<Item = Result<Bytes, E>> + Unpin + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    tokio::spawn(async move {
        let mut buffer = String::new();
        let mut model_name = fallback_model;
        let mut done_sent = false;
        let mut finish_reason: Option<String> = None;
        let mut prompt_tokens: Option<u64> = None;
        let mut completion_tokens: Option<u64> = None;
        let mut pending_tools: std::collections::BTreeMap<usize, (String, String)> =
            std::collections::BTreeMap::new();

        while let Some(chunk) = upstream.next().await {
            let bytes = match chunk {
                Ok(b) => b,
                Err(_) => break,
            };
            buffer.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(pos) = buffer.find('\n') {
                let line = buffer[..pos].trim_end_matches('\r').to_string();
                buffer.drain(..=pos);

                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() {
                    continue;
                }
                if data == "[DONE]" {
                    if !pending_tools.is_empty() {
                        let calls = drain_pending_tools(&mut pending_tools);
                        let line = make_ollama_chunk(&model_name, "", None, Some(calls), false, None, None, None);
                        if tx.send(Ok(Bytes::from(line))).await.is_err() {
                            return;
                        }
                    }
                    if !done_sent {
                        let line = make_ollama_chunk(
                            &model_name,
                            "",
                            None,
                            None,
                            true,
                            Some(finish_reason.as_deref().unwrap_or("stop")),
                            prompt_tokens,
                            completion_tokens,
                        );
                        done_sent = true;
                        if tx.send(Ok(Bytes::from(line))).await.is_err() {
                            return;
                        }
                    }
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                if let Some(m) = val.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    model_name = m.to_string();
                }
                if let Some(p) = val.pointer("/usage/prompt_tokens").and_then(Value::as_u64) {
                    prompt_tokens = Some(p);
                }
                if let Some(c) = val.pointer("/usage/completion_tokens").and_then(Value::as_u64) {
                    completion_tokens = Some(c);
                }
                if let Some(choice) = val.pointer("/choices/0") {
                    if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                        finish_reason = Some(fr.to_string());
                    }
                    if let Some(delta) = choice.get("delta") {
                        let content = delta.get("content").and_then(Value::as_str).unwrap_or("");
                        let thinking = delta
                            .get("reasoning_content")
                            .or_else(|| delta.get("reasoning"))
                            .and_then(Value::as_str);
                        if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                            for tc in tcs {
                                let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                                let entry = pending_tools.entry(idx).or_default();
                                if let Some(n) = tc.pointer("/function/name").and_then(Value::as_str) {
                                    entry.0.push_str(n);
                                }
                                if let Some(a) = tc.pointer("/function/arguments").and_then(Value::as_str) {
                                    entry.1.push_str(a);
                                }
                            }
                        }
                        if !content.is_empty() || thinking.is_some_and(|t| !t.is_empty()) {
                            let line = make_ollama_chunk(&model_name, content, thinking, None, false, None, None, None);
                            if tx.send(Ok(Bytes::from(line))).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }

        if !pending_tools.is_empty() {
            let calls = drain_pending_tools(&mut pending_tools);
            let line = make_ollama_chunk(&model_name, "", None, Some(calls), false, None, None, None);
            let _ = tx.send(Ok(Bytes::from(line))).await;
        }
        if !done_sent {
            let line = make_ollama_chunk(
                &model_name,
                "",
                None,
                None,
                true,
                Some(finish_reason.as_deref().unwrap_or("stop")),
                prompt_tokens,
                completion_tokens,
            );
            let _ = tx.send(Ok(Bytes::from(line))).await;
        }
    });
    ReceiverStream::new(rx)
}

fn drain_pending_tools(
    pending: &mut std::collections::BTreeMap<usize, (String, String)>,
) -> Vec<Value> {
    std::mem::take(pending)
        .into_values()
        .map(|(name, args_raw)| {
            let args = serde_json::from_str::<Value>(&args_raw).unwrap_or_else(|_| json!({}));
            json!({
                "function": {
                    "name": name,
                    "arguments": args
                }
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn make_ollama_chunk(
    model: &str,
    content: &str,
    thinking: Option<&str>,
    tool_calls: Option<Vec<Value>>,
    done: bool,
    done_reason: Option<&str>,
    prompt_eval_count: Option<u64>,
    eval_count: Option<u64>,
) -> String {
    let mut msg = Map::new();
    msg.insert("role".into(), json!("assistant"));
    msg.insert("content".into(), json!(content));
    if let Some(t) = thinking.filter(|s| !s.is_empty()) {
        msg.insert("thinking".into(), json!(t));
    }
    if let Some(calls) = tool_calls.filter(|c| !c.is_empty()) {
        msg.insert("tool_calls".into(), Value::Array(calls));
    }
    let mut obj = Map::new();
    obj.insert("model".into(), json!(model));
    obj.insert(
        "created_at".into(),
        json!(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()),
    );
    obj.insert("message".into(), Value::Object(msg));
    obj.insert("done".into(), json!(done));
    if let Some(reason) = done_reason {
        obj.insert("done_reason".into(), json!(reason));
    }
    if let Some(p) = prompt_eval_count {
        obj.insert("prompt_eval_count".into(), json!(p));
    }
    if let Some(e) = eval_count {
        obj.insert("eval_count".into(), json!(e));
    }
    let mut s = Value::Object(obj).to_string();
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_context_length_reads_shaped_catalog_item() {
        // `/v1/models` 导出的是 snake_case 键；catalog 条目就是这个形状。
        let item = json!({ "id": "deepseek-flash", "max_input_tokens": 1_048_576u64 });
        assert_eq!(extract_context_length(&item), Some(1_048_576));
    }

    #[test]
    fn extract_context_length_still_reads_camel_case_and_aliases() {
        assert_eq!(
            extract_context_length(&json!({ "maxInputTokens": 200_000u64 })),
            Some(200_000)
        );
        assert_eq!(
            extract_context_length(&json!({ "context_window": 98_304u64 })),
            Some(98_304)
        );
        assert_eq!(
            extract_context_length(&json!({ "contextWindow": 65_536u64 })),
            Some(65_536)
        );
        assert_eq!(
            extract_context_length(&json!({ "context_length": 32_768u64 })),
            Some(32_768)
        );
    }

    #[test]
    fn extract_context_length_rejects_missing_or_zero() {
        // 取不到时返回 None，由调用方回落 DEFAULT_CONTEXT_LENGTH；
        // 0 视为「未声明」，不能当成窗口 0。
        assert_eq!(extract_context_length(&json!({ "id": "x" })), None);
        assert_eq!(extract_context_length(&json!({ "max_input_tokens": 0u64 })), None);
    }

    #[test]
    fn ollama_metadata_matches_shaped_catalog_item() {
        let raw = json!({
            "id": "Qwen4-Max",
            "maxInputTokens": 1_048_576,
            "supportsImages": true,
            "supportsReasoning": true
        });
        let shaped = crate::server::core::models::list_item(&raw, "qwen");
        assert_eq!(extract_context_length(&shaped), Some(1_048_576));
        assert!(supports_vision(&shaped));
        assert!(supports_thinking(&shaped));

        let catalog = json!({ "data": [shaped] });
        assert!(find_catalog_model(&catalog, "Qwen4-Max").is_some());
        assert!(find_catalog_model(&catalog, "Qwen4-Max:latest").is_some());
        assert!(find_catalog_model(&catalog, "qwen4-max").is_some());
        assert!(find_catalog_model(&catalog, "qwen4-max:latest").is_some());
    }

    #[test]
    fn supports_vision_and_thinking_accept_modalities_and_legacy_keys() {
        assert!(supports_vision(&json!({ "input_modalities": ["text", "image"] })));
        assert!(supports_vision(&json!({ "supportsVision": true })));
        assert!(!supports_vision(&json!({ "supports_images": false })));
        assert!(supports_thinking(&json!({ "supports_reasoning": true })));
        assert!(supports_thinking(&json!({ "supportsReasoning": true })));
        assert!(!supports_thinking(&json!({ "supports_reasoning": false })));
    }
}
