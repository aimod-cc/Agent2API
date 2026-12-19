//! 安全检查 SSE 解析、分类器响应收集与 Anthropic `message_delta` 注入。

use std::collections::{BTreeMap, VecDeque};

use axum::body::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use super::{SafeguardPlan, ToolUseCall};

pub(super) fn extract_text_from_chat_json(body: &Value) -> String {
    let content = body
        .pointer("/choices/0/message/content")
        .or_else(|| body.pointer("/content"));
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

pub(super) async fn collect_chat_sse_text(
    mut stream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
) -> String {
    let mut raw_buf = Vec::new();
    let mut out = String::new();
    while let Some(item) = stream.next().await {
        let Ok(chunk) = item else {
            break;
        };
        raw_buf.extend_from_slice(&chunk);
        while let Some((frame, rest_start)) = split_next_sse_frame(&raw_buf) {
            let text = String::from_utf8_lossy(&frame);
            if let Some(data) = extract_sse_data(&text) {
                if data != "[DONE]" {
                    if let Ok(val) = serde_json::from_str::<Value>(&data) {
                        if let Some(delta) = val
                            .pointer("/choices/0/delta/content")
                            .and_then(Value::as_str)
                        {
                            out.push_str(delta);
                        }
                    }
                }
            }
            raw_buf.drain(..rest_start);
        }
    }
    out
}

pub(super) fn wrap_anthropic_sse_stream(
    plan: SafeguardPlan,
    upstream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
) -> Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin> {
    let state = SseWrapState {
        upstream: Some(upstream),
        plan,
        raw_buf: Vec::new(),
        out_queue: VecDeque::new(),
        tools: BTreeMap::new(),
        held_message_delta: None,
        held_tail_frames: Vec::new(),
        finished: false,
    };
    let stream = futures::stream::unfold(state, |mut st| async move {
        loop {
            if let Some(item) = st.out_queue.pop_front() {
                return Some((item, st));
            }
            if st.finished {
                return None;
            }
            let next_chunk = match st.upstream.as_mut() {
                Some(up) => up.next().await,
                None => None,
            };
            match next_chunk {
                Some(Ok(bytes)) => {
                    st.raw_buf.extend_from_slice(&bytes);
                    st.drain_complete_frames();
                }
                Some(Err(err)) => {
                    st.finished = true;
                    st.upstream = None;
                    return Some((Err(err), st));
                }
                None => {
                    // 先释放上游流，避免单槽位账号在调用分类器时死锁
                    st.upstream = None;
                    st.drain_complete_frames();
                    let tool_uses = st.finalize_tools();
                    let results = st.plan.evaluate(&tool_uses).await;
                    if let Some(delta_frame) = st.held_message_delta.take() {
                        let injected = inject_safeguard_into_message_delta(&delta_frame, &results);
                        st.out_queue.push_back(Ok(Bytes::from(injected)));
                    }
                    for tail in st.held_tail_frames.drain(..) {
                        st.out_queue.push_back(Ok(Bytes::from(tail)));
                    }
                    if !st.raw_buf.is_empty() {
                        let leftover = std::mem::take(&mut st.raw_buf);
                        st.out_queue.push_back(Ok(Bytes::from(leftover)));
                    }
                    st.finished = true;
                }
            }
        }
    });
    Box::new(Box::pin(stream))
}

struct PendingToolBlock {
    id: String,
    name: String,
    initial_input: Option<Value>,
    partial_json: String,
}

struct SseWrapState {
    upstream: Option<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>>,
    plan: SafeguardPlan,
    raw_buf: Vec<u8>,
    out_queue: VecDeque<Result<Bytes, std::io::Error>>,
    tools: BTreeMap<usize, PendingToolBlock>,
    held_message_delta: Option<Vec<u8>>,
    held_tail_frames: Vec<Vec<u8>>,
    finished: bool,
}

impl SseWrapState {
    fn drain_complete_frames(&mut self) {
        while let Some((frame, rest_start)) = split_next_sse_frame(&self.raw_buf) {
            self.raw_buf.drain(..rest_start);
            self.handle_frame(frame);
        }
    }

    fn handle_frame(&mut self, frame: Vec<u8>) {
        let text = String::from_utf8_lossy(&frame);
        let parsed = extract_sse_data(&text).and_then(|d| serde_json::from_str::<Value>(&d).ok());
        let event_type = parsed
            .as_ref()
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str);

        match event_type {
            Some("content_block_start") => {
                if let Some(val) = &parsed {
                    if val.pointer("/content_block/type").and_then(Value::as_str)
                        == Some("tool_use")
                    {
                        let index = val
                            .get("index")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize)
                            .unwrap_or(self.tools.len());
                        let id = val
                            .pointer("/content_block/id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = val
                            .pointer("/content_block/name")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_string();
                        let initial_input = val
                            .pointer("/content_block/input")
                            .cloned()
                            .filter(|v| v.as_object().is_some_and(|o| !o.is_empty()));
                        if !id.is_empty() {
                            self.tools.insert(
                                index,
                                PendingToolBlock {
                                    id,
                                    name,
                                    initial_input,
                                    partial_json: String::new(),
                                },
                            );
                        }
                    }
                }
                self.push_live_or_tail(frame);
            }
            Some("content_block_delta") => {
                if let Some(val) = &parsed {
                    if val.pointer("/delta/type").and_then(Value::as_str)
                        == Some("input_json_delta")
                    {
                        if let (Some(idx), Some(chunk)) = (
                            val.get("index").and_then(Value::as_u64).map(|n| n as usize),
                            val.pointer("/delta/partial_json").and_then(Value::as_str),
                        ) {
                            if let Some(tool) = self.tools.get_mut(&idx) {
                                tool.partial_json.push_str(chunk);
                            }
                        }
                    }
                }
                self.push_live_or_tail(frame);
            }
            Some("message_delta") => {
                if let Some(prev) = self.held_message_delta.replace(frame) {
                    self.out_queue.push_back(Ok(Bytes::from(prev)));
                }
            }
            Some("message_stop") => {
                self.held_tail_frames.push(frame);
            }
            _ => {
                self.push_live_or_tail(frame);
            }
        }
    }

    fn push_live_or_tail(&mut self, frame: Vec<u8>) {
        if self.held_message_delta.is_some() || !self.held_tail_frames.is_empty() {
            self.held_tail_frames.push(frame);
        } else {
            self.out_queue.push_back(Ok(Bytes::from(frame)));
        }
    }

    fn finalize_tools(&self) -> Vec<ToolUseCall> {
        let mut calls = Vec::with_capacity(self.tools.len());
        for block in self.tools.values() {
            let trimmed = block.partial_json.trim();
            let (input, malformed_input) = if !trimmed.is_empty() {
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(v) => (v, false),
                    Err(_) => (Value::String(trimmed.to_string()), true),
                }
            } else if let Some(init) = &block.initial_input {
                (init.clone(), false)
            } else {
                (json!({}), false)
            };
            calls.push(ToolUseCall {
                id: block.id.clone(),
                name: block.name.clone(),
                input,
                malformed_input,
            });
        }
        calls
    }
}

fn split_next_sse_frame(buf: &[u8]) -> Option<(Vec<u8>, usize)> {
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2));
    let crlf = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4));
    let (idx, delim_len) = match (lf, crlf) {
        (Some(a), Some(b)) => {
            if a.0 <= b.0 {
                a
            } else {
                b
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let end = idx + delim_len;
    Some((buf[..end].to_vec(), end))
}

pub(super) fn extract_sse_data(frame_text: &str) -> Option<String> {
    let mut data_lines = Vec::new();
    for line in frame_text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start_matches(' '));
        }
    }
    if data_lines.is_empty() {
        None
    } else {
        Some(data_lines.join("\n"))
    }
}

pub fn inject_safeguard_into_message_delta(frame: &[u8], safeguard_results: &Value) -> Vec<u8> {
    let text = String::from_utf8_lossy(frame);
    let Some(data) = extract_sse_data(&text) else {
        return frame.to_vec();
    };
    let Ok(mut payload) = serde_json::from_str::<Value>(&data) else {
        return frame.to_vec();
    };
    if let Some(delta) = payload.get_mut("delta").and_then(Value::as_object_mut) {
        delta.insert("safeguard_results".to_string(), safeguard_results.clone());
    } else if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "delta".to_string(),
            json!({ "safeguard_results": safeguard_results }),
        );
    }
    match serde_json::to_string(&payload) {
        Ok(serialized) => format!("event: message_delta\ndata: {serialized}\n\n").into_bytes(),
        Err(_) => frame.to_vec(),
    }
}
