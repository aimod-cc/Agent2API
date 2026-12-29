//! 出站 Gemini 协议翻译：
//!   - `gemini_request_from_chat`：内部 Chat 请求体 → Gemini `generateContent` 请求体
//!     （严禁写入顶层 `model` 字段；模型名只放在 URL 路径 `/models/{wire_model}:...`）
//!   - `ChatFromGeminiStream`：复用 `antigravity_stream::ChatFromAntigravityStream`，
//!     将上游 Gemini SSE 翻成内部标准 Chat SSE，共享签名缓存与思考/工具调用处理。

use std::collections::HashMap;

use bytes::Bytes;
use serde_json::{json, Map, Value};

use super::super::anthropic::parse_json_object;
use super::super::antigravity_signature_cache;
use super::super::antigravity_stream::ChatFromAntigravityStream;
use super::super::responses::ConvertError;
use super::super::{content_parts, content_text, native_tool, string_field, string_value};
use super::{data_uri_to_inline_data, gemini_schema_from_json_schema, set_thinking_effort};
use crate::server::logging;

/// 从 Chat 请求体派生稳定会话键（用于 `antigravity_signature_cache` 兜底档跨轮回填 `thoughtSignature`）。
pub fn session_key_from_chat(chat: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut seed = String::new();
    if let Some(messages) = chat.get("messages").and_then(Value::as_array) {
        for message in messages.iter().take(4) {
            let role = string_field(message, "role");
            let text = content_text(message.get("content").unwrap_or(&Value::Null));
            if !text.trim().is_empty() {
                seed.push_str(&role);
                seed.push(':');
                seed.extend(text.chars().take(256));
                seed.push('\n');
                if seed.len() >= 512 {
                    break;
                }
            }
        }
    }
    if seed.is_empty() {
        return String::new();
    }
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(20);
    out.push_str("gem_");
    for byte in &digest[..8] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 内部 Chat 请求体 → Gemini `generateContent` / `streamGenerateContent` 出站体。
///
/// 绝不输出顶层 `"model"` 字段（Google proto JSON 解析器会对未知顶层 `"model"` 报 400）。
pub fn gemini_request_from_chat(
    chat: &Value,
    model: &str,
    session: &str,
) -> Result<Value, ConvertError> {
    let Some(messages_in) = chat.get("messages").and_then(Value::as_array) else {
        return Err("缺少 messages 数组".to_string());
    };

    // 预扫描 assistant.tool_calls 建立 call_id -> function name 映射，供 tool 回合补齐 functionResponse.name
    let mut call_names: HashMap<String, String> = HashMap::new();
    for message in messages_in {
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let id = string_field(call, "id");
                let name = call
                    .pointer("/function/name")
                    .map(string_value)
                    .unwrap_or_default();
                if !id.is_empty() && !name.is_empty() {
                    call_names.insert(id, name);
                }
            }
        }
    }

    let mut system_parts: Vec<String> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();

    for message in messages_in {
        let raw_role = string_field(message, "role").trim().to_ascii_lowercase();
        let role = if raw_role.is_empty() { "user" } else { raw_role.as_str() };
        if matches!(role, "system" | "developer") {
            let text = content_text(message.get("content").unwrap_or(&Value::Null));
            if !text.trim().is_empty() {
                system_parts.push(text);
            }
            continue;
        }
        let (target_role, parts) = convert_message_parts(message, role, &call_names, session);
        if parts.is_empty() {
            continue;
        }
        append_merged(&mut contents, target_role, parts);
    }

    let mut out = Map::new();
    if !system_parts.is_empty() {
        out.insert(
            "systemInstruction".to_string(),
            json!({ "parts": [{ "text": system_parts.join("\n\n") }] }),
        );
    }
    out.insert("contents".to_string(), Value::Array(contents));

    if let Some(tools) = chat.get("tools").and_then(Value::as_array) {
        let gemini_tools = convert_outbound_tools(tools);
        if !gemini_tools.is_empty() {
            out.insert("tools".to_string(), Value::Array(gemini_tools));
        }
    }

    if let Some(choice) = chat.get("tool_choice").filter(|v| !v.is_null()) {
        if let Some(config) = convert_outbound_tool_choice(choice) {
            out.insert("toolConfig".to_string(), config);
        }
    }

    let gen_config = build_generation_config(chat);
    if !gen_config.is_empty() {
        out.insert("generationConfig".to_string(), Value::Object(gen_config));
    }

    let mut value = Value::Object(out);
    if let Some(effort) = crate::server::core::model_rules::read_client_level(chat) {
        set_thinking_effort(&mut value, model, &effort);
    }
    Ok(value)
}

fn convert_message_parts(
    message: &Value,
    role: &str,
    call_names: &HashMap<String, String>,
    session: &str,
) -> (&'static str, Vec<Value>) {
    if matches!(role, "tool" | "function") {
        let call_id = string_field(message, "tool_call_id");
        let name = {
            let direct = string_field(message, "name");
            if !direct.is_empty() {
                direct
            } else if let Some(found) = call_names.get(&call_id) {
                found.clone()
            } else {
                "unknown".to_string()
            }
        };
        let raw_content = message.get("content").unwrap_or(&Value::Null);
        let text = content_text(raw_content);
        let response_obj = match serde_json::from_str::<Value>(text.trim()) {
            Ok(val @ Value::Object(_)) => val,
            _ => json!({ "result": text }),
        };
        let mut fr = Map::new();
        fr.insert("name".to_string(), Value::String(name));
        fr.insert("response".to_string(), response_obj);
        if !call_id.is_empty() {
            fr.insert("id".to_string(), Value::String(call_id));
        }
        return ("user", vec![json!({ "functionResponse": Value::Object(fr) })]);
    }

    let mut parts: Vec<Value> = Vec::new();
    match message.get("content").unwrap_or(&Value::Null) {
        Value::String(text) if !text.is_empty() => {
            parts.push(json!({ "text": text }));
        }
        content @ Value::Array(_) => {
            for item in content_parts(content) {
                if let Some(text) = item.as_str() {
                    if !text.is_empty() {
                        parts.push(json!({ "text": text }));
                    }
                    continue;
                }
                let kind = string_field(item, "type").to_ascii_lowercase();
                match kind.as_str() {
                    "text" | "input_text" | "output_text" => {
                        let text = string_field(item, "text");
                        if !text.is_empty() {
                            parts.push(json!({ "text": text }));
                        }
                    }
                    "image_url" | "input_image" => {
                        let uri = item
                            .pointer("/image_url/url")
                            .or_else(|| item.get("image_url"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if let Some(inline) = data_uri_to_inline_data(uri) {
                            parts.push(json!({ "inlineData": inline }));
                        } else if !uri.is_empty() {
                            parts.push(json!({ "fileData": { "fileUri": uri } }));
                        }
                    }
                    "file" => {
                        let uri = item
                            .pointer("/file/file_data")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if let Some(inline) = data_uri_to_inline_data(uri) {
                            parts.push(json!({ "inlineData": inline }));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    if role == "assistant" {
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let id = string_field(call, "id");
                let name = call
                    .pointer("/function/name")
                    .map(string_value)
                    .unwrap_or_default();
                let args = parse_json_object(
                    call.pointer("/function/arguments").unwrap_or(&Value::Null),
                );
                let mut fc = Map::new();
                fc.insert("name".to_string(), Value::String(name.clone()));
                fc.insert("args".to_string(), args);
                if !id.is_empty() {
                    fc.insert("id".to_string(), Value::String(id.clone()));
                }
                let mut part = Map::new();
                part.insert("functionCall".to_string(), Value::Object(fc));
                let sig = call
                    .pointer("/extra_content/google/thought_signature")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| antigravity_signature_cache::lookup_call(session, &id))
                    .or_else(|| antigravity_signature_cache::lookup_for_session(session, &name));
                if let Some(sig) = sig {
                    part.insert("thoughtSignature".to_string(), Value::String(sig));
                }
                parts.push(Value::Object(part));
            }
        }
        return ("model", parts);
    }

    ("user", parts)
}

fn append_merged(contents: &mut Vec<Value>, role: &str, parts: Vec<Value>) {
    if let Some(last) = contents.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut) {
                existing.extend(parts);
                return;
            }
        }
    }
    contents.push(json!({ "role": role, "parts": parts }));
}

fn convert_outbound_tools(tools: &[Value]) -> Vec<Value> {
    let mut function_declarations: Vec<Value> = Vec::new();
    let mut native_restored: Vec<Value> = Vec::new();
    let mut dropped: Vec<Value> = Vec::new();

    for tool in tools {
        if let Some(origin) = native_tool::origin_of(tool) {
            if origin.eq_ignore_ascii_case(native_tool::ORIGIN_GEMINI) {
                native_restored.push(native_tool::restore(tool));
            } else {
                dropped.push(tool.clone());
            }
            continue;
        }
        if native_tool::is_native(tool) {
            dropped.push(tool.clone());
            continue;
        }
        let func = tool.get("function").unwrap_or(tool);
        let name = string_field(func, "name").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let description = string_field(func, "description");
        let mut decl = Map::new();
        decl.insert("name".to_string(), Value::String(name));
        if !description.is_empty() {
            decl.insert("description".to_string(), Value::String(description));
        }
        if let Some(params) = func.get("parameters").filter(|v| v.is_object()) {
            let has_props = params
                .get("properties")
                .and_then(Value::as_object)
                .is_some_and(|m| !m.is_empty());
            if has_props {
                decl.insert(
                    "parameters".to_string(),
                    gemini_schema_from_json_schema(params),
                );
            }
        }
        function_declarations.push(Value::Object(decl));
    }

    if !dropped.is_empty() {
        let downgrade = native_tool::Downgrade {
            tools: dropped,
            choice: None,
        };
        logging::log(
            "[Gemini]",
            &downgrade.describe(None, Some("目标上游为 gemini 协议")),
        );
    }

    let mut out: Vec<Value> = Vec::new();
    if !function_declarations.is_empty() {
        out.push(json!({ "functionDeclarations": function_declarations }));
    }
    out.extend(native_restored);
    out
}

fn convert_outbound_tool_choice(choice: &Value) -> Option<Value> {
    if let Some(mode) = choice.as_str() {
        return match mode.trim().to_ascii_lowercase().as_str() {
            "none" => Some(json!({ "functionCallingConfig": { "mode": "NONE" } })),
            "auto" => Some(json!({ "functionCallingConfig": { "mode": "AUTO" } })),
            "required" => Some(json!({ "functionCallingConfig": { "mode": "ANY" } })),
            _ => None,
        };
    }
    let name = choice
        .pointer("/function/name")
        .or_else(|| choice.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(json!({
        "functionCallingConfig": {
            "mode": "ANY",
            "allowedFunctionNames": [name],
        }
    }))
}

fn build_generation_config(chat: &Value) -> Map<String, Value> {
    let mut cfg = Map::new();
    let max_tokens = chat
        .get("max_completion_tokens")
        .or_else(|| chat.get("max_tokens"))
        .and_then(Value::as_i64)
        .filter(|v| *v > 0);
    if let Some(max) = max_tokens {
        cfg.insert("maxOutputTokens".to_string(), Value::from(max));
    }
    for (chat_key, gemini_key) in [
        ("temperature", "temperature"),
        ("top_p", "topP"),
        ("n", "candidateCount"),
        ("presence_penalty", "presencePenalty"),
        ("frequency_penalty", "frequencyPenalty"),
        ("seed", "seed"),
    ] {
        if let Some(value) = chat.get(chat_key).filter(|v| !v.is_null()) {
            cfg.insert(gemini_key.to_string(), value.clone());
        }
    }
    match chat.get("stop") {
        Some(Value::String(s)) if !s.is_empty() => {
            cfg.insert("stopSequences".to_string(), json!([s]));
        }
        Some(Value::Array(items)) if !items.is_empty() => {
            let list: Vec<Value> = items
                .iter()
                .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(|s| json!(s)))
                .collect();
            if !list.is_empty() {
                cfg.insert("stopSequences".to_string(), Value::Array(list));
            }
        }
        _ => {}
    }
    if let Some(fmt) = chat.get("response_format").and_then(Value::as_object) {
        match fmt.get("type").and_then(Value::as_str).unwrap_or("") {
            "json_object" => {
                cfg.insert(
                    "responseMimeType".to_string(),
                    Value::String("application/json".to_string()),
                );
            }
            "json_schema" => {
                cfg.insert(
                    "responseMimeType".to_string(),
                    Value::String("application/json".to_string()),
                );
                if let Some(schema) = fmt
                    .get("json_schema")
                    .and_then(|v| v.get("schema"))
                    .filter(|v| v.is_object())
                {
                    cfg.insert(
                        "responseSchema".to_string(),
                        gemini_schema_from_json_schema(schema),
                    );
                }
            }
            _ => {}
        }
    }
    cfg
}

/// 上游 Gemini SSE 字节流 → 标准 Chat SSE 字节流（复用 `ChatFromAntigravityStream` 实现）。
pub struct ChatFromGeminiStream {
    inner: ChatFromAntigravityStream,
}

impl ChatFromGeminiStream {
    pub fn new(model: &str, session: &str) -> Self {
        Self {
            inner: ChatFromAntigravityStream::new(model, session),
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        self.inner.push(chunk)
    }

    pub fn finish(&mut self) -> Vec<Bytes> {
        self.inner.finish()
    }

    pub fn is_finished(&self) -> bool {
        self.inner.is_finished()
    }

    pub fn saw_finish(&self) -> bool {
        self.inner.saw_finish()
    }
}
