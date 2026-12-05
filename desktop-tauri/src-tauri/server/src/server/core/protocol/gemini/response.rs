//! Gemini 响应方向转换与聚合：
//!   - `gemini_from_chat`：非流式 Chat completion → Gemini `GenerateContentResponse`
//!   - `GeminiStream`：Chat SSE → Gemini SSE（无 `event:` 行，末尾统一汇总工具调用 / finishReason / usage）
//!   - `GeminiChatCollector`：Chat SSE → 单个 Gemini JSON（用于非流式 `:generateContent` 跨协议回程）
//!   - `GeminiNativeCollector`：原生 Gemini SSE → 单个 Gemini JSON（用于 `upstream/native/collect.rs`）
//!   - `json_array_stream`：将 Gemini SSE 帧流包装为非 SSE 的流式 JSON 数组 `[\n{...},\n{...}\n]\n`
//!   - `count_tokens_estimate`：本地 `:countTokens` 估算（兼容 `contents` 与 `generateContentRequest`）

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Map, Value};

use super::super::anthropic::{estimate_tokens_for_text, parse_json_object};
use super::super::usage::TokenUsage;
use super::super::{chat_frame, content_parts, content_text, random_id, string_field, string_value, SseLineBuffer};
use super::{
    chat_from_gemini, data_uri_to_inline_data, error_body, extract_thought_signature, get_val,
};

/// Chat `finish_reason` → Gemini `finishReason`。
pub fn finish_reason_from_chat(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "length" => "MAX_TOKENS",
        "content_filter" => "SAFETY",
        _ => "STOP",
    }
}

/// Chat usage → Gemini `usageMetadata`。
pub fn usage_to_gemini(usage: Option<&Value>) -> Value {
    usage
        .and_then(TokenUsage::from_chat)
        .unwrap_or_default()
        .gemini()
}

/// 非流式 Chat `chat.completion` → Gemini `GenerateContentResponse`。
pub fn gemini_from_chat(chat: &Value, model: &str) -> Value {
    let choice = chat.pointer("/choices/0");
    let message = choice
        .and_then(|c| c.get("message"))
        .cloned()
        .unwrap_or(Value::Null);
    let finish = choice
        .and_then(|c| c.get("finish_reason"))
        .map(string_value)
        .unwrap_or_default();

    let mut parts: Vec<Value> = Vec::new();
    let reasoning = {
        let primary = string_field(&message, "reasoning_content");
        if primary.is_empty() {
            string_field(&message, "reasoning")
        } else {
            primary
        }
    };
    if !reasoning.is_empty() {
        parts.push(json!({ "text": reasoning, "thought": true }));
    }

    match message.get("content") {
        Some(Value::String(text)) if !text.is_empty() => {
            parts.push(json!({ "text": text }));
        }
        Some(content @ Value::Array(_)) => {
            for item in content_parts(content) {
                let kind = string_field(item, "type").to_ascii_lowercase();
                if matches!(kind.as_str(), "image_url" | "input_image") {
                    let uri = item
                        .pointer("/image_url/url")
                        .or_else(|| item.get("image_url"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(inline) = data_uri_to_inline_data(uri) {
                        parts.push(json!({ "inlineData": inline }));
                    }
                } else {
                    let text = string_field(item, "text");
                    if !text.is_empty() {
                        parts.push(json!({ "text": text }));
                    }
                }
            }
        }
        _ => {
            let text = content_text(message.get("content").unwrap_or(&Value::Null));
            if !text.is_empty() {
                parts.push(json!({ "text": text }));
            }
        }
    }

    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let name = call
                .pointer("/function/name")
                .map(string_value)
                .unwrap_or_default();
            let args = parse_json_object(
                call.pointer("/function/arguments").unwrap_or(&Value::Null),
            );
            let id = string_field(call, "id");
            let mut fc = Map::new();
            fc.insert("name".to_string(), Value::String(name));
            fc.insert("args".to_string(), args);
            if !id.is_empty() {
                fc.insert("id".to_string(), Value::String(id));
            }
            let mut part = Map::new();
            part.insert("functionCall".to_string(), Value::Object(fc));
            if let Some(sig) = call
                .pointer("/extra_content/google/thought_signature")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                part.insert("thoughtSignature".to_string(), Value::String(sig.to_string()));
            }
            parts.push(Value::Object(part));
        }
    }

    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }

    let id = {
        let raw = string_field(chat, "id");
        if raw.is_empty() {
            random_id("resp")
        } else {
            raw
        }
    };
    json!({
        "candidates": [{
            "content": { "role": "model", "parts": parts },
            "finishReason": finish_reason_from_chat(&finish),
            "index": 0,
        }],
        "usageMetadata": usage_to_gemini(chat.get("usage")),
        "modelVersion": model,
        "responseId": id,
    })
}

#[derive(Default)]
struct ToolBuf {
    id: String,
    name: String,
    arguments: String,
    signature: Option<String>,
}

impl ToolBuf {
    fn absorb(&mut self, call: &Value) {
        if let Some(id) = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            self.id = id.to_string();
        }
        if let Some(name) = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.name = name.to_string();
        }
        if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str) {
            self.arguments.push_str(args);
        }
        if let Some(sig) = call
            .pointer("/extra_content/google/thought_signature")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.signature = Some(sig.to_string());
        }
    }

    fn into_part(self) -> Value {
        let args = if self.arguments.is_empty() {
            json!({})
        } else {
            parse_json_object(&Value::String(self.arguments))
        };
        let mut fc = Map::new();
        fc.insert(
            "name".to_string(),
            Value::String(if self.name.is_empty() {
                "unknown".to_string()
            } else {
                self.name
            }),
        );
        fc.insert("args".to_string(), args);
        if !self.id.is_empty() {
            fc.insert("id".to_string(), Value::String(self.id));
        }
        let mut part = Map::new();
        part.insert("functionCall".to_string(), Value::Object(fc));
        if let Some(sig) = self.signature {
            part.insert("thoughtSignature".to_string(), Value::String(sig));
        }
        Value::Object(part)
    }
}

/// Chat SSE 字节流 → Gemini SSE 字节流（无 `event:` 行，只有 `data: <json>\n\n`）。
pub struct GeminiStream {
    buffer: SseLineBuffer,
    model: String,
    response_id: String,
    tools: BTreeMap<i64, ToolBuf>,
    finish_reason: Option<String>,
    usage: Option<Value>,
    emitted_any: bool,
    finished: bool,
}

impl GeminiStream {
    pub fn new(model: &str) -> Self {
        Self {
            buffer: SseLineBuffer::new(),
            model: model.to_string(),
            response_id: random_id("resp"),
            tools: BTreeMap::new(),
            finish_reason: None,
            usage: None,
            emitted_any: false,
            finished: false,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        let mut out = Vec::new();
        for payload in self.buffer.push(chunk) {
            if self.finished {
                break;
            }
            match payload {
                None => out.extend(self.complete()),
                Some(data) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&data) {
                        out.extend(self.consume(&value));
                    }
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<Bytes> {
        if self.finished {
            return Vec::new();
        }
        let mut out = Vec::new();
        for payload in self.buffer.finish() {
            if self.finished {
                break;
            }
            match payload {
                None => out.extend(self.complete()),
                Some(data) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&data) {
                        out.extend(self.consume(&value));
                    }
                }
            }
        }
        if !self.finished {
            out.extend(self.complete());
        }
        out
    }

    fn consume(&mut self, chunk: &Value) -> Vec<Bytes> {
        if let Some(error) = chunk.get("error").filter(|v| !v.is_null()) {
            self.finished = true;
            let status = error
                .get("status")
                .or_else(|| error.get("code"))
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .filter(|s| (400..=599).contains(s))
                .unwrap_or(502);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("上游流式返回错误");
            return vec![chat_frame(&error_body(status, message))];
        }

        if let Some(id) = chunk
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.response_id = id.to_string();
        }
        if let Some(usage) = chunk.get("usage").filter(|v| v.is_object()) {
            self.usage = Some(usage.clone());
        }

        let Some(choice) = chunk.pointer("/choices/0") else {
            return Vec::new();
        };
        let mut parts: Vec<Value> = Vec::new();
        if let Some(delta) = choice.get("delta") {
            let reasoning = {
                let primary = string_field(delta, "reasoning_content");
                if primary.is_empty() {
                    string_field(delta, "reasoning")
                } else {
                    primary
                }
            };
            if !reasoning.is_empty() {
                parts.push(json!({ "text": reasoning, "thought": true }));
            }
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    parts.push(json!({ "text": text }));
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let index = call.get("index").and_then(Value::as_i64).unwrap_or(0);
                    self.tools.entry(index).or_default().absorb(call);
                }
            }
        }
        if let Some(finish) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.finish_reason = Some(finish_reason_from_chat(finish).to_string());
        }

        if parts.is_empty() {
            return Vec::new();
        }
        self.emitted_any = true;
        vec![chat_frame(&json!({
            "candidates": [{
                "content": { "role": "model", "parts": parts },
                "index": 0,
            }],
            "modelVersion": self.model,
            "responseId": self.response_id,
        }))]
    }

    fn complete(&mut self) -> Vec<Bytes> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut parts: Vec<Value> = std::mem::take(&mut self.tools)
            .into_values()
            .map(ToolBuf::into_part)
            .collect();
        if parts.is_empty() && !self.emitted_any {
            parts.push(json!({ "text": "" }));
        }
        let finish = self
            .finish_reason
            .take()
            .unwrap_or_else(|| "STOP".to_string());
        let mut candidate = Map::new();
        if !parts.is_empty() {
            candidate.insert(
                "content".to_string(),
                json!({ "role": "model", "parts": parts }),
            );
        } else {
            candidate.insert("content".to_string(), json!({ "role": "model", "parts": [] }));
        }
        candidate.insert("finishReason".to_string(), Value::String(finish));
        candidate.insert("index".to_string(), Value::from(0));
        let mut frame = Map::new();
        frame.insert(
            "candidates".to_string(),
            Value::Array(vec![Value::Object(candidate)]),
        );
        frame.insert("usageMetadata".to_string(), usage_to_gemini(self.usage.as_ref()));
        frame.insert("modelVersion".to_string(), Value::String(self.model.clone()));
        frame.insert(
            "responseId".to_string(),
            Value::String(self.response_id.clone()),
        );
        vec![chat_frame(&Value::Object(frame))]
    }
}

/// Chat SSE → 单个 Gemini JSON（供非流式 `:generateContent` 跨协议聚合）。
#[derive(Default)]
pub struct GeminiChatCollector {
    buffer: SseLineBuffer,
    id: String,
    reasoning: String,
    text: String,
    tools: BTreeMap<i64, ToolBuf>,
    finish_reason: Option<String>,
    usage: Option<Value>,
}

impl GeminiChatCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) {
        for payload in self.buffer.push(chunk) {
            if let Some(data) = payload {
                if let Ok(value) = serde_json::from_str::<Value>(&data) {
                    self.consume(&value);
                }
            }
        }
    }

    pub fn finish(&mut self) {
        for payload in self.buffer.finish() {
            if let Some(data) = payload {
                if let Ok(value) = serde_json::from_str::<Value>(&data) {
                    self.consume(&value);
                }
            }
        }
    }

    fn consume(&mut self, chunk: &Value) {
        if let Some(id) = chunk
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.id = id.to_string();
        }
        if let Some(usage) = chunk.get("usage").filter(|v| v.is_object()) {
            self.usage = Some(usage.clone());
        }
        let Some(choice) = chunk.pointer("/choices/0") else {
            return;
        };
        if let Some(finish) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.finish_reason = Some(finish.to_string());
        }
        if let Some(delta) = choice.get("delta") {
            let reasoning = {
                let primary = string_field(delta, "reasoning_content");
                if primary.is_empty() {
                    string_field(delta, "reasoning")
                } else {
                    primary
                }
            };
            if !reasoning.is_empty() {
                self.reasoning.push_str(&reasoning);
            }
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                self.text.push_str(text);
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let index = call.get("index").and_then(Value::as_i64).unwrap_or(0);
                    self.tools.entry(index).or_default().absorb(call);
                }
            }
        }
    }

    pub fn into_response(self, model: &str) -> Value {
        let mut parts: Vec<Value> = Vec::new();
        if !self.reasoning.is_empty() {
            parts.push(json!({ "text": self.reasoning, "thought": true }));
        }
        if !self.text.is_empty() {
            parts.push(json!({ "text": self.text }));
        }
        for tool in self.tools.into_values() {
            parts.push(tool.into_part());
        }
        if parts.is_empty() {
            parts.push(json!({ "text": "" }));
        }
        let finish = finish_reason_from_chat(self.finish_reason.as_deref().unwrap_or("stop"));
        let id = if self.id.is_empty() {
            random_id("resp")
        } else {
            self.id
        };
        json!({
            "candidates": [{
                "content": { "role": "model", "parts": parts },
                "finishReason": finish,
                "index": 0,
            }],
            "usageMetadata": usage_to_gemini(self.usage.as_ref()),
            "modelVersion": model,
            "responseId": id,
        })
    }
}

/// 原生 Gemini SSE 帧聚合器（用于 `upstream/native/collect.rs`）：
/// 逐帧合并候选 parts、保留 `thoughtSignature` / `functionCall` / `inlineData` 与尾随 `usageMetadata`。
#[derive(Default)]
pub struct GeminiNativeCollector {
    parts: Vec<Value>,
    role: String,
    finish_reason: Option<Value>,
    safety_ratings: Option<Value>,
    grounding_metadata: Option<Value>,
    usage_metadata: Option<Value>,
    model_version: Option<Value>,
    response_id: Option<Value>,
    saw_any: bool,
}

impl GeminiNativeCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, event: &Value) {
        self.saw_any = true;
        if let Some(usage) = get_val(event, "usageMetadata", "usage_metadata")
            .filter(|v| v.is_object())
        {
            self.usage_metadata = Some(usage.clone());
        }
        if let Some(mv) = get_val(event, "modelVersion", "model_version").filter(|v| v.is_string()) {
            self.model_version = Some(mv.clone());
        }
        if let Some(rid) = get_val(event, "responseId", "response_id").filter(|v| v.is_string()) {
            self.response_id = Some(rid.clone());
        }
        let Some(candidate) = event.pointer("/candidates/0") else {
            return;
        };
        if let Some(role) = candidate.pointer("/content/role").and_then(Value::as_str) {
            if !role.is_empty() {
                self.role = role.to_string();
            }
        }
        if let Some(parts) = candidate.pointer("/content/parts").and_then(Value::as_array) {
            for part in parts {
                self.append_part(part);
            }
        }
        if let Some(finish) = get_val(candidate, "finishReason", "finish_reason")
            .filter(|v| !v.is_null())
        {
            self.finish_reason = Some(finish.clone());
        }
        if let Some(safety) = get_val(candidate, "safetyRatings", "safety_ratings")
            .filter(|v| v.is_array())
        {
            self.safety_ratings = Some(safety.clone());
        }
        if let Some(grounding) = get_val(candidate, "groundingMetadata", "grounding_metadata")
            .filter(|v| v.is_object())
        {
            self.grounding_metadata = Some(grounding.clone());
        }
    }

    fn append_part(&mut self, part: &Value) {
        // 相邻无签名的纯文本 part（且 thought 标记一致）合并，其他结构化/签名 part 原样保留
        let is_plain_text = part.as_object().is_some_and(|obj| {
            obj.get("text").is_some_and(Value::is_string)
                && extract_thought_signature(part).is_none()
                && get_val(part, "functionCall", "function_call").is_none()
                && get_val(part, "inlineData", "inline_data").is_none()
        });
        if is_plain_text {
            let text = part.get("text").and_then(Value::as_str).unwrap_or("");
            let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
            if let Some(last) = self.parts.last_mut() {
                let last_is_plain = last.as_object().is_some_and(|obj| {
                    obj.get("text").is_some_and(Value::is_string)
                        && extract_thought_signature(last).is_none()
                        && (obj.get("thought").and_then(Value::as_bool) == Some(true)) == is_thought
                });
                if last_is_plain {
                    if let Some(Value::String(prev)) = last.get_mut("text") {
                        prev.push_str(text);
                        return;
                    }
                }
            }
        }
        self.parts.push(part.clone());
    }

    pub fn finish(self) -> Option<Value> {
        if !self.saw_any {
            return None;
        }
        let role = if self.role.is_empty() {
            "model".to_string()
        } else {
            self.role
        };
        let mut candidate = Map::new();
        candidate.insert(
            "content".to_string(),
            json!({ "role": role, "parts": self.parts }),
        );
        candidate.insert("index".to_string(), Value::from(0));
        if let Some(finish) = self.finish_reason {
            candidate.insert("finishReason".to_string(), finish);
        }
        if let Some(safety) = self.safety_ratings {
            candidate.insert("safetyRatings".to_string(), safety);
        }
        if let Some(grounding) = self.grounding_metadata {
            candidate.insert("groundingMetadata".to_string(), grounding);
        }
        let mut response = Map::new();
        response.insert(
            "candidates".to_string(),
            Value::Array(vec![Value::Object(candidate)]),
        );
        if let Some(usage) = self.usage_metadata {
            response.insert("usageMetadata".to_string(), usage);
        }
        if let Some(mv) = self.model_version {
            response.insert("modelVersion".to_string(), mv);
        }
        if let Some(rid) = self.response_id {
            response.insert("responseId".to_string(), rid);
        }
        Some(Value::Object(response))
    }
}

/// 将 Gemini SSE 字节流（`data: <json>\n\n`）转为非 SSE 流式 JSON 数组（`[\n{...},\n{...}\n]\n`）。
pub fn json_array_stream(
    source: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
) -> Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin> {
    Box::new(SseToJsonArrayStream {
        source,
        buffer: SseLineBuffer::new(),
        pending: VecDeque::new(),
        emitted: false,
        ended: false,
    })
}

struct SseToJsonArrayStream {
    source: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
    buffer: SseLineBuffer,
    pending: VecDeque<Result<Bytes, io::Error>>,
    emitted: bool,
    ended: bool,
}

impl SseToJsonArrayStream {
    fn emit_payload(&mut self, json: String) {
        if !self.emitted {
            self.emitted = true;
            self.pending.push_back(Ok(Bytes::from(format!("[\n{json}"))));
        } else {
            self.pending.push_back(Ok(Bytes::from(format!(",\n{json}"))));
        }
    }
}

impl Stream for SseToJsonArrayStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.as_mut().get_mut();
        loop {
            if let Some(item) = this.pending.pop_front() {
                return Poll::Ready(Some(item));
            }
            if this.ended {
                return Poll::Ready(None);
            }
            match this.source.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(bytes))) => {
                    for payload in this.buffer.push(&bytes) {
                        if let Some(json) = payload {
                            this.emit_payload(json);
                        }
                    }
                }
                Poll::Ready(Some(Err(err))) => {
                    this.ended = true;
                    if this.emitted {
                        this.pending.push_back(Ok(Bytes::from_static(b"\n]\n")));
                    }
                    this.pending.push_back(Err(err));
                }
                Poll::Ready(None) => {
                    this.ended = true;
                    for payload in this.buffer.finish() {
                        if let Some(json) = payload {
                            this.emit_payload(json);
                        }
                    }
                    if this.emitted {
                        this.pending.push_back(Ok(Bytes::from_static(b"\n]\n")));
                    } else {
                        this.pending.push_back(Ok(Bytes::from_static(b"[]\n")));
                    }
                }
            }
        }
    }
}

/// `:countTokens` 本地估算（兼容顶层 `contents` 与 `generateContentRequest` 嵌套写法）。
pub fn count_tokens_estimate(body: &Value) -> i64 {
    let target = get_val(body, "generateContentRequest", "generate_content_request")
        .filter(|v| v.is_object())
        .unwrap_or(body);
    let text = match chat_from_gemini(target, "") {
        Ok(chat) => serde_json::to_string(&chat).unwrap_or_default(),
        Err(_) => serde_json::to_string(target).unwrap_or_default(),
    };
    estimate_tokens_for_text(&text)
}
