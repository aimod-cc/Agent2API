//! 下游 Gemini `generateContent` / `streamGenerateContent` 请求体 → 内部 Chat 投影。
//!
//! 兼容 camelCase 与 snake_case proto JSON，支持：
//!   - `systemInstruction` / `system_instruction`
//!   - `contents[].parts[]`（文本、思考、`inlineData`/`fileData`、`functionCall`、`functionResponse` + 多模态 `parts`）
//!   - 无 `id` 的 `functionCall` 确定性顺序 ID 合成（`call_gemini_1`, ...）与 FIFO 名称配对
//!   - 误标为 `role: "model"` 的 `functionResponse` 回合自动按 `role: "tool"` 处理
//!   - `tools[].functionDeclarations`（`parametersJsonSchema` 与 OpenAPI `parameters` 双支持）
//!   - Google 服务端原生工具（`googleSearch` / `urlContext` / `codeExecution` 等）保真携带
//!   - `toolConfig` 与 `generationConfig`（含 `thinkingConfig` 与 `responseMimeType`）

use std::collections::VecDeque;

use serde_json::{json, Map, Value};

use super::super::responses::ConvertError;
use super::super::{
    is_truthy, json_text, native_tool, string_field, string_value, tool_plan,
    TOOL_IMAGE_PLACEHOLDER,
};
use super::{
    extract_thought_signature, get_str, get_val, inline_data_to_data_uri, json_schema_from_gemini,
    read_thinking_effort,
};
use crate::server::logging;

/// Gemini 请求体 → 内部 Chat Completions 请求体。
pub fn chat_from_gemini(body: &Value, model: &str) -> Result<Value, ConvertError> {
    let Some(object) = body.as_object() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    let mut messages: Vec<Value> = Vec::new();

    if let Some(sys) = get_val(body, "systemInstruction", "system_instruction") {
        let text = extract_system_text(sys);
        if !text.trim().is_empty() {
            messages.push(json!({ "role": "system", "content": text }));
        }
    }

    let Some(contents) = object.get("contents").and_then(Value::as_array) else {
        return Err("缺少 contents 数组".to_string());
    };

    let mut next_call_seq: u64 = 1;
    let mut pending_calls: VecDeque<(String, String)> = VecDeque::new();
    for content in contents {
        convert_content(content, &mut messages, &mut next_call_seq, &mut pending_calls);
    }

    let mut out = Map::new();
    out.insert(
        "model".to_string(),
        if model.is_empty() {
            body.get("model").cloned().unwrap_or(Value::Null)
        } else {
            Value::String(model.to_string())
        },
    );
    out.insert("messages".to_string(), Value::Array(messages));
    out.insert("stream".to_string(), Value::Bool(false));

    if let Some(tools) = object.get("tools").and_then(Value::as_array) {
        let converted = convert_tools(tools);
        if !converted.is_empty() {
            out.insert("tools".to_string(), Value::Array(converted));
        }
    }

    if let Some(choice) = get_val(body, "toolConfig", "tool_config").and_then(convert_tool_config) {
        out.insert("tool_choice".to_string(), choice);
    }

    if let Some(config) = get_val(body, "generationConfig", "generation_config") {
        apply_generation_config(config, &mut out);
    }

    if let Some(effort) = read_thinking_effort(body) {
        out.insert("reasoning_effort".to_string(), Value::String(effort));
    }

    Ok(Value::Object(out))
}

fn extract_system_text(system: &Value) -> String {
    if let Some(text) = system.as_str() {
        return text.to_string();
    }
    let Some(parts) = system.get("parts").and_then(Value::as_array) else {
        return string_field(system, "text");
    };
    parts
        .iter()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn convert_content(
    content: &Value,
    messages: &mut Vec<Value>,
    next_call_seq: &mut u64,
    pending_calls: &mut VecDeque<(String, String)>,
) {
    let raw_role = string_field(content, "role").trim().to_ascii_lowercase();
    let chat_role = match raw_role.as_str() {
        "model" | "assistant" => "assistant",
        "system" => "system",
        "developer" => "developer",
        _ => "user",
    };

    let Some(parts) = content.get("parts").and_then(Value::as_array) else {
        if let Some(text) = content.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                messages.push(json!({ "role": chat_role, "content": text }));
            }
        }
        return;
    };

    let mut function_calls: Vec<Value> = Vec::new();
    let mut function_responses: Vec<&Value> = Vec::new();
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut normal_parts: Vec<Value> = Vec::new();
    let mut pending_sig: Option<String> = None;

    for part in parts {
        let Some(part_obj) = part.as_object() else {
            if let Some(text) = part.as_str() {
                if !text.is_empty() {
                    normal_parts.push(json!({ "type": "text", "text": text }));
                }
            }
            continue;
        };

        let part_sig = extract_thought_signature(part);
        let is_thought = part_obj
            .get("thought")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if let Some(fc) = get_val(part, "functionCall", "function_call").filter(|v| v.is_object()) {
            let name = string_field(fc, "name");
            let explicit_id = string_field(fc, "id").trim().to_string();
            let id = if explicit_id.is_empty() {
                let synth = format!("call_gemini_{}", *next_call_seq);
                *next_call_seq += 1;
                synth
            } else {
                explicit_id
            };
            pending_calls.push_back((name.clone(), id.clone()));
            let args = match fc.get("args") {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Null) | None => "{}".to_string(),
                Some(other) => json_text(other),
            };
            let mut call = Map::new();
            call.insert("id".to_string(), Value::String(id));
            call.insert("type".to_string(), Value::String("function".to_string()));
            call.insert(
                "function".to_string(),
                json!({ "name": name, "arguments": args }),
            );
            if let Some(sig) = part_sig.or_else(|| pending_sig.take()) {
                call.insert(
                    "extra_content".to_string(),
                    json!({ "google": { "thought_signature": sig } }),
                );
            }
            function_calls.push(Value::Object(call));
            continue;
        }

        if let Some(fr) =
            get_val(part, "functionResponse", "function_response").filter(|v| v.is_object())
        {
            function_responses.push(fr);
            continue;
        }

        if let Some(text) = part_obj.get("text").and_then(Value::as_str) {
            if part_sig.is_some() {
                pending_sig = part_sig;
            }
            if is_thought {
                if !text.is_empty() {
                    reasoning_parts.push(text.to_string());
                }
            } else if !text.is_empty() {
                normal_parts.push(json!({ "type": "text", "text": text }));
            }
            continue;
        }

        if let Some(inline) = get_val(part, "inlineData", "inline_data").filter(|v| v.is_object()) {
            if let Some((mime, uri)) = inline_data_to_data_uri(inline) {
                if mime.to_ascii_lowercase().starts_with("image/") {
                    normal_parts.push(json!({ "type": "image_url", "image_url": { "url": uri } }));
                } else {
                    normal_parts.push(json!({
                        "type": "file",
                        "file": { "file_data": uri, "mime_type": mime },
                    }));
                }
            }
            continue;
        }

        if let Some(file_data) = get_val(part, "fileData", "file_data").filter(|v| v.is_object()) {
            if let Some(uri) = get_str(file_data, "fileUri", "file_uri") {
                let mime = get_str(file_data, "mimeType", "mime_type").unwrap_or("");
                if mime.is_empty() || mime.to_ascii_lowercase().starts_with("image/") {
                    normal_parts.push(json!({ "type": "image_url", "image_url": { "url": uri } }));
                } else {
                    normal_parts.push(json!({ "type": "text", "text": format!("[file: {uri}]") }));
                }
            }
            continue;
        }

        if part_sig.is_some() {
            pending_sig = part_sig;
        }
    }

    // 工具结果独立成 role:"tool"（即便客户端错标为 role:"model"，仍按工具返回处理，且排在本回合正文前）
    let mut tool_images: Vec<Value> = Vec::new();
    for fr in &function_responses {
        let name = string_field(fr, "name");
        let call_id = match_tool_response_id(fr, &name, pending_calls, next_call_seq);
        let mut text = match fr.get("response") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => json_text(other),
        };
        if let Some(subparts) = fr.get("parts").and_then(Value::as_array) {
            for sub in subparts {
                if let Some(inline) =
                    get_val(sub, "inlineData", "inline_data").filter(|v| v.is_object())
                {
                    if let Some((mime, uri)) = inline_data_to_data_uri(inline) {
                        if mime.to_ascii_lowercase().starts_with("image/") {
                            tool_images.push(json!({
                                "type": "image_url",
                                "image_url": { "url": uri },
                            }));
                        }
                    }
                } else if let Some(file_data) =
                    get_val(sub, "fileData", "file_data").filter(|v| v.is_object())
                {
                    if let Some(uri) = get_str(file_data, "fileUri", "file_uri") {
                        let mime = get_str(file_data, "mimeType", "mime_type").unwrap_or("");
                        if mime.is_empty() || mime.to_ascii_lowercase().starts_with("image/") {
                            tool_images.push(json!({
                                "type": "image_url",
                                "image_url": { "url": uri },
                            }));
                        }
                    }
                } else if let Some(sub_text) = sub.get("text").and_then(Value::as_str) {
                    if !sub_text.is_empty() {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(sub_text);
                    }
                }
            }
        }
        let content_str = if text.is_empty() && !tool_images.is_empty() {
            TOOL_IMAGE_PLACEHOLDER.to_string()
        } else {
            text
        };
        let mut entry = Map::new();
        entry.insert("role".to_string(), Value::String("tool".to_string()));
        entry.insert("tool_call_id".to_string(), Value::String(call_id));
        if !name.is_empty() {
            entry.insert("name".to_string(), Value::String(name));
        }
        entry.insert("content".to_string(), Value::String(content_str));
        messages.push(Value::Object(entry));
    }
    if !tool_images.is_empty() {
        messages.push(json!({ "role": "user", "content": Value::Array(tool_images) }));
    }

    let reasoning = reasoning_parts.join("\n");
    if !function_calls.is_empty() {
        let mut entry = Map::new();
        entry.insert("role".to_string(), Value::String("assistant".to_string()));
        let text = collapse_text_only(&normal_parts);
        entry.insert(
            "content".to_string(),
            if text.is_empty() {
                Value::Null
            } else {
                Value::String(text)
            },
        );
        if !reasoning.is_empty() {
            entry.insert("reasoning_content".to_string(), Value::String(reasoning));
        }
        entry.insert("tool_calls".to_string(), Value::Array(function_calls));
        messages.push(Value::Object(entry));
    } else if !normal_parts.is_empty() || !reasoning.is_empty() {
        let role = if !function_responses.is_empty() && chat_role == "assistant" {
            "user"
        } else {
            chat_role
        };
        let mut entry = Map::new();
        entry.insert("role".to_string(), Value::String(role.to_string()));
        entry.insert("content".to_string(), collapse_parts(normal_parts));
        if role == "assistant" && !reasoning.is_empty() {
            entry.insert("reasoning_content".to_string(), Value::String(reasoning));
        }
        messages.push(Value::Object(entry));
    }
}

fn match_tool_response_id(
    fr: &Value,
    name: &str,
    pending_calls: &mut VecDeque<(String, String)>,
    next_call_seq: &mut u64,
) -> String {
    let explicit = string_field(fr, "id").trim().to_string();
    if !explicit.is_empty() {
        if let Some(pos) = pending_calls.iter().position(|(_, id)| id == &explicit) {
            pending_calls.remove(pos);
        }
        return explicit;
    }
    if !name.is_empty() {
        if let Some(pos) = pending_calls.iter().position(|(n, _)| n == name) {
            if let Some((_, id)) = pending_calls.remove(pos) {
                return id;
            }
        }
    }
    if let Some((_, id)) = pending_calls.pop_front() {
        return id;
    }
    let synth = format!("call_gemini_{}", *next_call_seq);
    *next_call_seq += 1;
    synth
}

fn collapse_text_only(parts: &[Value]) -> String {
    parts
        .iter()
        .filter_map(|part| {
            if part.get("type").and_then(Value::as_str) == Some("text") {
                part.get("text").and_then(Value::as_str)
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

fn collapse_parts(parts: Vec<Value>) -> Value {
    let all_text = parts
        .iter()
        .all(|part| part.get("type").and_then(Value::as_str) == Some("text"));
    if all_text {
        Value::String(collapse_text_only(&parts))
    } else {
        Value::Array(parts)
    }
}

fn convert_tools(tools: &[Value]) -> Vec<Value> {
    let mut converted: Vec<Value> = Vec::new();
    let mut natives: Vec<Value> = Vec::new();
    for tool in tools {
        let Some(object) = tool.as_object() else {
            continue;
        };
        if let Some(decls) =
            get_val(tool, "functionDeclarations", "function_declarations").and_then(Value::as_array)
        {
            for decl in decls {
                let name = string_field(decl, "name").trim().to_string();
                if name.is_empty() {
                    continue;
                }
                let description = string_field(decl, "description");
                let parameters = if let Some(schema) =
                    get_val(decl, "parametersJsonSchema", "parameters_json_schema")
                        .filter(|v| v.is_object())
                {
                    schema.clone()
                } else if let Some(schema) = decl.get("parameters").filter(|v| v.is_object()) {
                    json_schema_from_gemini(schema)
                } else {
                    json!({ "type": "object", "properties": {} })
                };
                let mut function = Map::new();
                function.insert("name".to_string(), Value::String(name));
                if !description.is_empty() {
                    function.insert("description".to_string(), Value::String(description));
                }
                function.insert("parameters".to_string(), parameters);
                converted.push(json!({
                    "type": "function",
                    "function": Value::Object(function),
                }));
            }
        }
        // 非 functionDeclarations 的字段（如 googleSearch / urlContext / codeExecution）保真携带
        let mut native_map = Map::new();
        for (key, value) in object {
            if key != "functionDeclarations" && key != "function_declarations" {
                native_map.insert(key.clone(), value.clone());
            }
        }
        if !native_map.is_empty() {
            natives.push(native_tool::carry(
                &Value::Object(native_map),
                native_tool::ORIGIN_GEMINI,
            ));
        }
    }
    if !natives.is_empty() {
        logging::verbose(
            "[Gemini]",
            &format!(
                "原生（服务端执行）工具声明 {} 条随行：{}",
                natives.len(),
                natives
                    .iter()
                    .map(tool_plan::tool_kind_label)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        converted.extend(natives);
    }
    converted
}

fn convert_tool_config(tool_config: &Value) -> Option<Value> {
    let fcc = get_val(tool_config, "functionCallingConfig", "function_calling_config")?;
    let mode = fcc
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    match mode.as_str() {
        "NONE" => Some(Value::String("none".to_string())),
        "AUTO" => Some(Value::String("auto".to_string())),
        "ANY" => {
            if let Some(names) =
                get_val(fcc, "allowedFunctionNames", "allowed_function_names").and_then(Value::as_array)
            {
                if names.len() == 1 {
                    if let Some(name) = names[0].as_str().filter(|s| !s.is_empty()) {
                        return Some(json!({
                            "type": "function",
                            "function": { "name": name },
                        }));
                    }
                }
            }
            Some(Value::String("required".to_string()))
        }
        _ => None,
    }
}

fn apply_generation_config(config: &Value, out: &mut Map<String, Value>) {
    if let Some(max_tokens) = get_val(config, "maxOutputTokens", "max_output_tokens")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
    {
        out.insert("max_tokens".to_string(), Value::from(max_tokens));
    }
    for (camel, snake, chat_key) in [
        ("temperature", "temperature", "temperature"),
        ("topP", "top_p", "top_p"),
        ("candidateCount", "candidate_count", "n"),
        ("presencePenalty", "presence_penalty", "presence_penalty"),
        ("frequencyPenalty", "frequency_penalty", "frequency_penalty"),
        ("seed", "seed", "seed"),
    ] {
        if let Some(value) = get_val(config, camel, snake).filter(|v| !v.is_null()) {
            out.insert(chat_key.to_string(), value.clone());
        }
    }
    if let Some(stops) =
        get_val(config, "stopSequences", "stop_sequences").filter(|v| is_truthy(v))
    {
        out.insert("stop".to_string(), stops.clone());
    }
    if let Some(mime) = get_str(config, "responseMimeType", "response_mime_type") {
        if mime.eq_ignore_ascii_case("application/json") {
            let schema = get_val(config, "responseJsonSchema", "response_json_schema")
                .filter(|v| v.is_object())
                .cloned()
                .or_else(|| {
                    get_val(config, "responseSchema", "response_schema")
                        .filter(|v| v.is_object())
                        .map(json_schema_from_gemini)
                });
            if let Some(schema) = schema {
                out.insert(
                    "response_format".to_string(),
                    json!({
                        "type": "json_schema",
                        "json_schema": { "name": "response", "schema": schema },
                    }),
                );
            } else {
                out.insert(
                    "response_format".to_string(),
                    json!({ "type": "json_object" }),
                );
            }
        }
    }
    // 保留部分兼容字段（如字符串化后的 model 等无需再处理）
    let _ = string_value;
}
