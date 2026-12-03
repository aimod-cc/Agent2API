use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use agent2api_provider_protocol as proto;
use base64::Engine;
use serde_json::{json, Value};

use crate::server::core::protocol::{
    anthropic_outbound::ChatFromAnthropicStream, responses_outbound::ChatFromResponsesStream,
    antigravity_stream::ChatFromAntigravityStream,
    SseLineBuffer, LINE_TOO_LONG_MESSAGE,
};

enum Machine {
    Anthropic(ChatFromAnthropicStream),
    Responses(ChatFromResponsesStream),
    Gemini(ChatFromAntigravityStream),
    Chat,
}

struct Conversion {
    machine: Machine,
    lines: SseLineBuffer,
    terminal: bool,
    strict: bool,
    chat_choices: HashMap<u64, bool>,
}

impl Conversion {
    fn observe_chat(&mut self, value: &Value) {
        let Some(choices) = value["choices"].as_array() else { return; };
        for (position, choice) in choices.iter().enumerate() {
            let index = match choice.get("index") {
                None | Some(Value::Null) => position as u64,
                Some(index) => match index.as_u64() {
                    Some(index) => index,
                    None => continue,
                },
            };
            let finished = choice["finish_reason"]
                .as_str()
                .is_some_and(|reason| !reason.trim().is_empty());
            let previous = self.chat_choices.entry(index).or_insert(false);
            *previous |= finished;
        }
    }

    fn chat_finished(&self) -> bool {
        !self.chat_choices.is_empty() && self.chat_choices.values().all(|finished| *finished)
    }
}

fn conversions() -> &'static Mutex<HashMap<String, Conversion>> {
    static ITEMS: OnceLock<Mutex<HashMap<String, Conversion>>> = OnceLock::new();
    ITEMS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn error(message: &str) -> proto::WireError {
    proto::WireError::with_code(message, proto::WireError::INTERNAL)
}

pub fn open(params: &Value) -> Result<Value, proto::WireError> {
    let model = params["model"].as_str().unwrap_or("");
    let machine = match params["protocol"].as_str() {
        Some("anthropic") => Machine::Anthropic(ChatFromAnthropicStream::new(model)),
        Some("responses") => Machine::Responses(ChatFromResponsesStream::new(model)),
        Some("gemini") => Machine::Gemini(ChatFromAntigravityStream::new(model, params["session"].as_str().unwrap_or(""))),
        Some("chat") => Machine::Chat,
        _ => return Err(error("脚本插件使用了尚未支持的响应协议")),
    };
    let id = match params.get("id") {
        None => crate::server::core::protocol::random_id("convert"),
        Some(value) => value.as_str().filter(|id| id.starts_with("wasm-") && id.len() <= 80
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
            .ok_or_else(|| error("响应转换标识无效"))?.to_string(),
    };
    let mut items = conversions()
        .lock()
        .map_err(|_| error("脚本响应转换不可用"))?;
    if items.len() >= 128 || items.contains_key(&id) {
        return Err(error("响应转换数量已达上限或标识重复"));
    }
    items.insert(
        id.clone(),
        Conversion {
            machine,
            lines: SseLineBuffer::new(),
            terminal: false,
            strict: id.starts_with("wasm-"),
            chat_choices: HashMap::new(),
        },
    );
    Ok(json!({ "id": id }))
}

pub fn push(params: &Value) -> Result<Value, proto::WireError> {
    let id = params["id"]
        .as_str()
        .ok_or_else(|| error("缺少脚本响应转换会话"))?;
    let mut items = conversions()
        .lock()
        .map_err(|_| error("脚本响应转换不可用"))?;
    let item = items
        .get_mut(id)
        .ok_or_else(|| error("脚本响应转换会话已结束"))?;
    let encoded = params["data"].as_str().unwrap_or("");
    if encoded.len() > 96 * 1024 {
        return Err(error("脚本响应分片过大"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| error("脚本响应编码无效"))?;
    let finish = params["finish"].as_bool().unwrap_or(false);
    let mut events = item.lines.push(&bytes);
    // 单行超过上限（见 `protocol::MAX_LINE_BYTES`）：行缓冲已丢弃滞留的半行，这条流
    // 不可能再完整。分片编码后最大 96 KiB（解码后 72 KiB），超限的那一片里不可能还
    // 夹着完整的行（夹着的话剩下的半行远到不了上限），所以先于 events 判定不丢东西。
    // 按资源上限终止并移除会话（与下面 4 MiB 的输出上限同一处置），不截断后继续解析。
    if item.lines.overflowed() {
        items.remove(id);
        return Err(proto::WireError::with_code(LINE_TOO_LONG_MESSAGE, "plugin_resource_limit"));
    }
    if finish {
        events.extend(item.lines.finish());
    }
    for event in events {
        if event.is_none() && !matches!(item.machine, Machine::Chat) && !item.terminal {
            items.remove(id);
            return Err(error("上游在协议结束事件前返回 DONE，未将截断内容视为成功"));
        }
        let terminal = match event {
            None => matches!(item.machine, Machine::Chat),
            Some(text) => serde_json::from_str::<Value>(&text).ok().is_some_and(|value| {
                if matches!(item.machine, Machine::Chat) {
                    item.observe_chat(&value);
                }
                match &item.machine {
                    Machine::Anthropic(_) => {
                        matches!(value["type"].as_str(), Some("message_stop" | "error"))
                    }
                    Machine::Responses(_) => matches!(
                        value["type"].as_str(),
                        Some("response.completed" | "response.failed" | "response.incomplete" | "error")
                    ),
                    Machine::Gemini(_) => {
                        let inner = value.get("response").filter(|value| value.is_object()).unwrap_or(&value);
                        inner.get("error").is_some_and(|error| !error.is_null())
                            || inner.get("candidates").and_then(Value::as_array).is_some_and(|items| items.iter()
                                .any(|item| item["finishReason"].as_str().is_some_and(|reason| !reason.is_empty())))
                    }
                    Machine::Chat => value.get("error").is_some_and(|error| !error.is_null()),
                }
            }),
        };
        item.terminal |= terminal;
    }
    // 脚本兼容既有 finish_reason 收尾；Wasm 必须提供真实终止事件，不补成功 DONE。
    let close_chat = finish && !item.strict && !item.terminal && matches!(item.machine, Machine::Chat) && item.chat_finished();
    if finish && !item.terminal && !close_chat {
        items.remove(id);
        return Err(error("上游流未返回完整结束事件，未将截断内容视为成功"));
    }
    let frames = match &mut item.machine {
        Machine::Anthropic(machine) => {
            let mut frames = machine.push(&bytes);
            if finish { frames.extend(machine.finish()); }
            frames
        }
        Machine::Responses(machine) => {
            let mut frames = machine.push(&bytes);
            if finish { frames.extend(machine.finish()); }
            frames
        }
        Machine::Gemini(machine) => {
            let mut frames = machine.push(&bytes);
            if finish { frames.extend(machine.finish()); }
            frames
        }
        Machine::Chat => {
            let mut frames = vec![bytes::Bytes::from(bytes)];
            if close_chat {
                frames.push(bytes::Bytes::from_static(b"\n\ndata: [DONE]\n\n"));
            }
            frames
        }
    };
    // Wasm 的单次原始输出不超过 4 MiB，编码后仍远小于 16 MiB ABI；拒绝而不是截断。
    let output_bytes = frames.iter().fold(0usize, |total, frame| total.saturating_add(frame.len()));
    if item.strict && output_bytes > 4 * 1024 * 1024 {
        items.remove(id);
        return Err(proto::WireError::with_code("协议转换结果超过 4 MiB 限制", "plugin_resource_limit"));
    }
    let data: Vec<u8> = frames
        .into_iter()
        .flat_map(|frame| frame.to_vec())
        .collect();
    if finish {
        items.remove(id);
    }
    Ok(json!({ "data": base64::engine::general_purpose::STANDARD.encode(data) }))
}

pub fn close(params: &Value) {
    if let Some(id) = params["id"].as_str() {
        if let Ok(mut items) = conversions().lock() {
            items.remove(id);
        }
    }
}

pub fn clear() {
    if let Ok(mut items) = conversions().lock() {
        // Wasm 转换器归各自 Context 持有，不随独立脚本宿主重载而释放。
        items.retain(|id, _| id.starts_with("wasm-"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::protocol::MAX_LINE_BYTES;

    /// 单片大小：远低于 `push` 的 96 KiB 分片上限，所以每一片单独看都合法。
    const PIECE_BYTES: usize = 64 * 1024;

    /// 一次 `script.stream.push` 的参数：`data` 是 base64 后的原始分片
    fn chunk(id: &str, bytes: &[u8]) -> Value {
        json!({ "id": id, "data": base64::engine::general_purpose::STANDARD.encode(bytes) })
    }

    fn open_anthropic_conversion() -> String {
        open(&json!({ "protocol": "anthropic" }))
            .expect("开一个 Anthropic 协议的响应转换")["id"]
            .as_str()
            .expect("open 必须回会话 id")
            .to_string()
    }

    /// 单行上限的边界：分片累计到**恰好**等于上限、全程不带换行，转换照常接受 ——
    /// 上限只拦「超了」，不能把贴着上限的合法流一并拦掉。
    #[test]
    fn script_conversion_accepts_a_half_line_at_exactly_the_line_buffer_limit() {
        let id = open_anthropic_conversion();
        let piece = vec![b'a'; PIECE_BYTES];
        for _ in 0..(MAX_LINE_BYTES / PIECE_BYTES) {
            assert!(push(&chunk(&id, &piece)).is_ok(), "半行恰好等于上限：每一片都该被接受");
        }
        close(&json!({ "id": id }));
    }

    /// 半行超过上限：转换以资源上限错误终止、会话随之移除 —— 不截断后继续解析。
    #[test]
    fn script_conversion_fails_with_a_resource_limit_at_the_line_buffer_limit() {
        let id = open_anthropic_conversion();
        let piece = vec![b'a'; PIECE_BYTES];
        let mut sent = 0usize;
        let mut outcome = Ok(json!({}));
        while sent <= MAX_LINE_BYTES {
            outcome = push(&chunk(&id, &piece));
            sent += PIECE_BYTES;
        }
        let error = outcome.expect_err("半行超过上限：这一次 push 必须被拒绝");
        assert_eq!(error.code.as_deref(), Some("plugin_resource_limit"));
        assert_eq!(error.message, "上游返回的单行数据过大，已中断");
        // 会话已移除：之后再推，报的是「会话已结束」，而不是同一条超限错误
        let after = push(&chunk(&id, b"x")).expect_err("转换已终止：会话不该还留着");
        assert_eq!(after.message, "脚本响应转换会话已结束");
    }
}
