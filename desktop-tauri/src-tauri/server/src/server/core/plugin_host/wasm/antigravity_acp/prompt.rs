//! OpenAI Chat Completions 消息数组 <-> ACP Prompt 转换、历史哈希与 180KB 输入预算裁剪。

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MAX_ACP_USER_TEXT_BYTES: usize = 180_000;
const IMAGE_BUDGET_BYTES: usize = 1024;
const MAX_INLINE_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct PreparedRequest {
    pub instructions: String,
    pub instructions_hash: String,
    pub messages: Vec<Value>,
    pub message_hashes: Vec<String>,
    pub trailing_tool_results: Vec<(String, String)>,
}

pub(super) fn prepare_request(body: &Value) -> Result<PreparedRequest, String> {
    let raw_messages = body["messages"]
        .as_array()
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| "对话请求缺少有效的 messages 数组".to_string())?;

    let mut sys_parts: Vec<String> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();

    for msg in raw_messages {
        let role = msg["role"].as_str().unwrap_or("").trim();
        match role {
            "system" | "developer" => {
                let text = extract_plain_text(&msg["content"]);
                if !text.trim().is_empty() {
                    sys_parts.push(text);
                }
            }
            "user" | "assistant" | "tool" => {
                messages.push(msg.clone());
            }
            _ => {}
        }
    }

    if messages.is_empty() {
        return Err("对话请求没有可发送的用户或历史消息".into());
    }

    let instructions = sys_parts.join("\n\n");
    let instructions_hash = sha256_hex(instructions.as_bytes());
    let message_hashes: Vec<String> = messages.iter().map(hash_message).collect();

    let mut trailing_tool_results = Vec::new();
    for msg in messages.iter().rev() {
        if msg["role"].as_str() != Some("tool") {
            break;
        }
        let call_id = msg["tool_call_id"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        if !call_id.is_empty() {
            trailing_tool_results.push((call_id, extract_plain_text(&msg["content"])));
        }
    }
    trailing_tool_results.reverse();

    Ok(PreparedRequest {
        instructions,
        instructions_hash,
        messages,
        message_hashes,
        trailing_tool_results,
    })
}

pub(super) fn hash_message(msg: &Value) -> String {
    let role = msg["role"].as_str().unwrap_or("");
    let text = extract_plain_text(&msg["content"]);
    let tool_call_id = msg["tool_call_id"].as_str().unwrap_or("");
    let tool_names: Vec<String> = msg["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|call| {
            format!(
                "{}:{}",
                call["id"].as_str().unwrap_or(""),
                call.pointer("/function/name").and_then(Value::as_str).unwrap_or("")
            )
        })
        .collect();
    let canonical = json!({
        "role": role,
        "text": text,
        "tool_call_id": tool_call_id,
        "tool_calls": tool_names,
    });
    sha256_hex(canonical.to_string().as_bytes())
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn extract_plain_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut buf = Vec::new();
            for part in parts {
                match part["type"].as_str() {
                    Some("text" | "input_text" | "output_text") => {
                        if let Some(t) = part["text"].as_str() {
                            buf.push(t.to_string());
                        }
                    }
                    _ => {
                        if let Some(t) = part["text"].as_str() {
                            buf.push(t.to_string());
                        }
                    }
                }
            }
            buf.join("\n")
        }
        _ => String::new(),
    }
}

/// 将单条最新用户消息转为 ACP `prompt` 内容块（文本 + 内联 base64 图片）。
pub(super) fn build_delta_user_prompt(
    msg: &Value,
    supports_images: bool,
) -> Result<Vec<Value>, String> {
    let mut parts = Vec::new();
    let mut text_bytes = 0usize;
    append_message_parts(msg, supports_images, &mut parts, &mut text_bytes)?;
    if parts.is_empty() {
        parts.push(json!({ "type": "text", "text": "" }));
    }
    if text_bytes > MAX_ACP_USER_TEXT_BYTES {
        return Err("单轮输入文本超出官方 Antigravity CLI 上限（约 180 KB），请精简或压缩上下文后重试".into());
    }
    Ok(parts)
}

/// 将完整历史（含可选 `<external_system_instructions>` 与 `<tool_record>`）格式化为首次/重放 ACP `prompt`。
pub(super) fn build_replay_prompt(
    prep: &PreparedRequest,
    include_instructions_inline: bool,
    supports_images: bool,
) -> Result<Vec<Value>, String> {
    let mut parts: Vec<Value> = Vec::new();
    let mut header = String::new();
    if include_instructions_inline && !prep.instructions.trim().is_empty() {
        header.push_str("<external_system_instructions>\n");
        header.push_str(prep.instructions.trim());
        header.push_str("\n</external_system_instructions>\n\n");
    }

    // 单轮纯 user 消息直接走精简形态，不包额外历史壳。
    if prep.messages.len() == 1 && prep.messages[0]["role"].as_str() == Some("user") {
        let mut text_bytes = header.len();
        if !header.is_empty() {
            parts.push(json!({ "type": "text", "text": header }));
        }
        append_message_parts(&prep.messages[0], supports_images, &mut parts, &mut text_bytes)?;
        if text_bytes > MAX_ACP_USER_TEXT_BYTES {
            return Err("输入文本超出官方 Antigravity CLI 单次上限（约 180 KB），请缩短输入后重试".into());
        }
        if parts.is_empty() {
            parts.push(json!({ "type": "text", "text": "" }));
        }
        return Ok(parts);
    }

    // 多轮历史重放：渲染前 N-1 条为结构化历史段 + 最后一条为当前输入；超预算时自动从最早历史裁剪。
    let last_idx = prep.messages.len() - 1;
    let mut tail_parts = Vec::new();
    let mut tail_bytes = 0usize;
    let last_msg = &prep.messages[last_idx];
    if last_msg["role"].as_str() == Some("user") {
        append_message_parts(last_msg, supports_images, &mut tail_parts, &mut tail_bytes)?;
    } else {
        let rendered = render_history_item(last_msg, false);
        tail_bytes += rendered.len();
        tail_parts.push(json!({ "type": "text", "text": rendered }));
    }

    let overhead = header.len() + tail_bytes + 512;
    if overhead > MAX_ACP_USER_TEXT_BYTES {
        return Err("当前输入或系统指令超出官方 Antigravity CLI 单次上限（约 180 KB），请精简后重试".into());
    }
    let history_budget = MAX_ACP_USER_TEXT_BYTES - overhead;

    let mut rendered_history: Vec<String> = prep.messages[..last_idx]
        .iter()
        .map(|m| render_history_item(m, false))
        .collect();
    let total_hist: usize = rendered_history.iter().map(|s| s.len() + 2).sum();
    if total_hist > history_budget {
        // 先改用紧凑工具记录再尝试
        rendered_history = prep.messages[..last_idx]
            .iter()
            .map(|m| render_history_item(m, true))
            .collect();
    }

    // 从最新历史向前保留，确保最近几轮与当前轮完整无缺
    let mut kept_rev: Vec<String> = Vec::new();
    let mut used = 0usize;
    let mut omitted = 0usize;
    for entry in rendered_history.into_iter().rev() {
        if used + entry.len() + 2 <= history_budget {
            used += entry.len() + 2;
            kept_rev.push(entry);
        } else {
            omitted += 1;
        }
    }
    kept_rev.reverse();

    let mut prefix = header;
    if !kept_rev.is_empty() || omitted > 0 {
        prefix.push_str("<conversation_history>\n");
        if omitted > 0 {
            prefix.push_str(&format!(
                "[Note: {omitted} earlier message(s) were omitted to stay within the CLI input limit.]\n"
            ));
        }
        prefix.push_str(&kept_rev.join("\n\n"));
        prefix.push_str("\n</conversation_history>\n\n");
    }
    if !prefix.is_empty() {
        parts.push(json!({ "type": "text", "text": prefix }));
    }
    parts.extend(tail_parts);
    if parts.is_empty() {
        parts.push(json!({ "type": "text", "text": "" }));
    }
    Ok(parts)
}

fn render_history_item(msg: &Value, compact_tools: bool) -> String {
    let role = msg["role"].as_str().unwrap_or("user");
    match role {
        "user" => format!("User:\n{}", extract_plain_text(&msg["content"])),
        "assistant" => {
            let mut out = String::from("Assistant:\n");
            let text = extract_plain_text(&msg["content"]);
            if !text.is_empty() {
                out.push_str(&text);
            }
            if let Some(calls) = msg["tool_calls"].as_array() {
                for call in calls {
                    let id = xml_escape(call["id"].as_str().unwrap_or(""));
                    let name = xml_escape(
                        call.pointer("/function/name")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    );
                    let args = call
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    out.push_str(&format!(
                        "\n<tool_record type=\"call\" id=\"{id}\" name=\"{name}\">{}</tool_record>",
                        xml_escape(args)
                    ));
                }
            }
            out
        }
        "tool" => {
            let id = xml_escape(msg["tool_call_id"].as_str().unwrap_or(""));
            if compact_tools {
                format!("<tool_record type=\"result\" id=\"{id}\" omitted=\"true\"/>")
            } else {
                let content = extract_plain_text(&msg["content"]);
                format!(
                    "<tool_record type=\"result\" id=\"{id}\">{}</tool_record>",
                    xml_escape(&content)
                )
            }
        }
        _ => extract_plain_text(&msg["content"]),
    }
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn append_message_parts(
    msg: &Value,
    supports_images: bool,
    out: &mut Vec<Value>,
    text_bytes: &mut usize,
) -> Result<(), String> {
    match &msg["content"] {
        Value::String(s) => {
            if !s.is_empty() {
                *text_bytes += s.len();
                out.push(json!({ "type": "text", "text": s }));
            }
        }
        Value::Array(items) => {
            for item in items {
                match item["type"].as_str() {
                    Some("text" | "input_text") => {
                        if let Some(t) = item["text"].as_str().filter(|s| !s.is_empty()) {
                            *text_bytes += t.len();
                            out.push(json!({ "type": "text", "text": t }));
                        }
                    }
                    Some("image_url") => {
                        let url = item
                            .pointer("/image_url/url")
                            .and_then(Value::as_str)
                            .or_else(|| item["image_url"].as_str())
                            .unwrap_or("");
                        if url.is_empty() {
                            continue;
                        }
                        if !supports_images {
                            return Err("当前 Antigravity CLI 版本未声明图片输入能力，请升级 agy 后重试".into());
                        }
                        let (mime, b64) = parse_data_url_image(url)?;
                        *text_bytes += IMAGE_BUDGET_BYTES;
                        out.push(json!({
                            "type": "image",
                            "mimeType": mime,
                            "data": b64,
                        }));
                    }
                    _ => {
                        if let Some(t) = item["text"].as_str().filter(|s| !s.is_empty()) {
                            *text_bytes += t.len();
                            out.push(json!({ "type": "text", "text": t }));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_data_url_image(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("data:")
        .ok_or_else(|| "Antigravity ACP 图片输入仅支持内联 base64 图片（data:image/...）".to_string())?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| "图片 data URL 格式无效".to_string())?;
    if !meta.to_ascii_lowercase().contains(";base64") {
        return Err("图片 data URL 必须是 base64 编码".into());
    }
    let mime = meta
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
    ) {
        return Err(format!("Antigravity ACP 不支持该图片格式：{mime}"));
    }
    let cleaned: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() || cleaned.len() > MAX_INLINE_IMAGE_BYTES * 4 / 3 + 16 {
        return Err("内联图片体积超出允许范围".into());
    }
    let normalized_mime = if mime == "image/jpg" {
        "image/jpeg".to_string()
    } else {
        mime
    };
    Ok((normalized_mime, cleaned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_replay_and_extracts_trailing_tool_results() {
        let body = json!({
            "messages": [
                { "role": "system", "content": "Be concise." },
                { "role": "user", "content": "Check file" },
                { "role": "assistant", "content": "", "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": "read", "arguments": "{\"p\":\"a\"}" } }] },
                { "role": "tool", "tool_call_id": "call_1", "content": "hello" }
            ]
        });
        let prep = prepare_request(&body).expect("prepare");
        assert_eq!(prep.instructions, "Be concise.");
        assert_eq!(prep.trailing_tool_results.len(), 1);
        assert_eq!(prep.trailing_tool_results[0], ("call_1".into(), "hello".into()));
        let parts = build_replay_prompt(&prep, true, true).expect("replay");
        let combined: String = parts.iter().filter_map(|p| p["text"].as_str()).collect();
        assert!(combined.contains("<external_system_instructions>"));
        assert!(combined.contains("<tool_record type=\"call\" id=\"call_1\""));
        assert!(combined.contains("<tool_record type=\"result\" id=\"call_1\">hello</tool_record>"));
    }
}
