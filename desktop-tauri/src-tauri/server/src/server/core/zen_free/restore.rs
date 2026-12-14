//! 响应侧的**工具名还原**：把 `wire::shape_body` 改成 `t0/t1…` 的客户端工具名
//! 换回原名，让客户端在自己的 `tool_calls` 名字上继续调度。
//!
//! 不改写时**逐字节透传**（`[DONE]`、注释行、未知事件都不动）；只有命中改名表
//! 的那一帧才重新序列化。SSE 帧按空行切分，跨 chunk 的事件在缓冲里拼齐后再处理
//! —— 上游一个 JSON 事件被网络拆成两片是常态。
//!
//! 非流式（聚合后）走 [`restore_body`]：整份 completion JSON 里的
//! `choices[].message.tool_calls[].function.name` 同样需要还原。

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::Stream;
use serde_json::Value;

use super::wire::ToolRenames;

/// 单个 SSE 事件缓冲上限：超过仍未见空行就原样放行（不让恶意的超长行吃内存）。
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// 在字节串里找「空行」边界，返回 `(事件结束位置, 边界长度)`。
fn frame_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let mut index = 0;
    while index < buffer.len() {
        if buffer[index..].starts_with(b"\r\n\r\n") {
            best = Some((index, 4));
            break;
        }
        if buffer[index..].starts_with(b"\n\n") {
            best = Some((index, 2));
            break;
        }
        index += 1;
    }
    best
}

/// 改写一个完整 SSE 事件（含结尾空行）里的工具名；无命中返回 `None`。
fn rewrite_event(event: &[u8], renames: &ToolRenames) -> Option<Bytes> {
    let text = std::str::from_utf8(event).ok()?;
    let mut changed = false;
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let (prefix, body) = match line.strip_prefix("data:") {
            Some(rest) => ("data:", rest.trim_start()),
            None => {
                lines.push(line.to_string());
                continue;
            }
        };
        let Some(mut value) = serde_json::from_str::<Value>(body).ok() else {
            lines.push(line.to_string());
            continue;
        };
        if !restore_names(&mut value, renames) {
            lines.push(line.to_string());
            continue;
        }
        let Ok(serialized) = serde_json::to_string(&value) else {
            lines.push(line.to_string());
            continue;
        };
        changed = true;
        lines.push(format!("{prefix} {serialized}"));
    }
    if !changed {
        return None;
    }
    Some(Bytes::from(lines.join("\n")))
}

/// 把一份 chat 响应体（流式帧或聚合结果）里的工具名换回原名。
pub fn restore_names(value: &mut Value, renames: &ToolRenames) -> bool {
    if renames.is_empty() {
        return false;
    }
    let mut changed = false;
    let Some(choices) = value.get_mut("choices").and_then(Value::as_array_mut) else {
        return false;
    };
    for choice in choices.iter_mut() {
        for container in ["delta", "message"] {
            let Some(calls) = choice
                .get_mut(container)
                .and_then(|item| item.get_mut("tool_calls"))
                .and_then(Value::as_array_mut)
            else {
                continue;
            };
            for call in calls.iter_mut() {
                let Some(function) = call.get_mut("function").and_then(Value::as_object_mut) else {
                    continue;
                };
                let Some(name) = function.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(original) = renames.restore(name) {
                    function.insert("name".to_string(), Value::String(original.to_string()));
                    changed = true;
                }
            }
        }
        // 旧式 function_call（单工具形态）同样处理
        if let Some(function) = choice
            .get_mut("delta")
            .and_then(|item| item.get_mut("function_call"))
            .and_then(Value::as_object_mut)
        {
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                if let Some(original) = renames.restore(name) {
                    function.insert("name".to_string(), Value::String(original.to_string()));
                    changed = true;
                }
            }
        }
    }
    changed
}

/// 聚合后的整份响应体还原（非流式）。
pub fn restore_body(body: &mut Value, renames: &ToolRenames) {
    restore_names(body, renames);
}

/// 包装原始字节流：逐事件还原工具名，其余原样透传。
pub struct RestoreStream {
    inner: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    renames: Arc<ToolRenames>,
    buffer: Vec<u8>,
    finished: bool,
}

impl RestoreStream {
    pub fn new(
        inner: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
        renames: Arc<ToolRenames>,
    ) -> Self {
        Self {
            inner,
            renames,
            buffer: Vec::new(),
            finished: false,
        }
    }

    /// 从缓冲里取一个完整事件；无完整事件返回 None。
    fn take_event(&mut self) -> Option<Bytes> {
        let (end, delimiter) = frame_end(&self.buffer)?;
        let event: Vec<u8> = self.buffer.drain(..end + delimiter).collect();
        if let Some(rewritten) = rewrite_event(&event[..event.len() - delimiter], &self.renames) {
            let mut out = rewritten.to_vec();
            out.extend_from_slice(&event[event.len() - delimiter..]);
            return Some(Bytes::from(out));
        }
        Some(Bytes::from(event))
    }
}

impl Stream for RestoreStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(event) = self.take_event() {
                return Poll::Ready(Some(Ok(event)));
            }
            if self.finished {
                if self.buffer.is_empty() {
                    return Poll::Ready(None);
                }
                let tail = std::mem::take(&mut self.buffer);
                let bytes = match rewrite_event(&tail, &self.renames) {
                    Some(rewritten) => rewritten,
                    None => Bytes::from(tail),
                };
                return Poll::Ready(Some(Ok(bytes)));
            }
            // 超长未闭合事件：原样放行，避免无界缓冲
            if self.buffer.len() > MAX_FRAME_BYTES {
                let flush = std::mem::take(&mut self.buffer);
                return Poll::Ready(Some(Ok(Bytes::from(flush))));
            }
            match Pin::new(&mut self.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    self.buffer.extend_from_slice(&chunk);
                }
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
                Poll::Ready(None) => {
                    self.finished = true;
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use serde_json::json;

    fn renames() -> Arc<ToolRenames> {
        let mut body = json!({
            "tools": [
                {"type": "function", "function": {"name": "get_weather", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "run_shell", "parameters": {"type": "object"}}}
            ]
        });
        Arc::new(super::super::wire::shape_body(&mut body))
    }

    #[test]
    fn rewrite_event_restores_delta_tool_name() {
        let renames = renames();
        let event = br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"t0","arguments":"{}"}}]}}]}"#;
        let rewritten = rewrite_event(event, &renames).unwrap();
        let text = String::from_utf8(rewritten.to_vec()).unwrap();
        assert!(text.contains("get_weather"), "got {text}");
        assert!(!text.contains("\"t0\""), "got {text}");
        assert!(text.starts_with("data: "));
    }

    #[test]
    fn rewrite_event_leaves_non_tool_frames_untouched() {
        let renames = renames();
        let event = br#"data: {"choices":[{"delta":{"content":"hello"}}]}"#;
        assert!(rewrite_event(event, &renames).is_none());
        assert!(rewrite_event(b"data: [DONE]", &renames).is_none());
        assert!(rewrite_event(b": keepalive", &renames).is_none());
    }

    #[test]
    fn restore_body_restores_message_tool_calls() {
        let renames = renames();
        let mut body = json!({
            "choices": [{
                "message": {
                    "tool_calls": [
                        {"id": "call_1", "type": "function", "function": {"name": "t1", "arguments": "{}"}}
                    ]
                }
            }]
        });
        restore_body(&mut body, &renames);
        assert_eq!(
            body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            json!("run_shell")
        );
    }

    #[tokio::test]
    async fn stream_restores_across_chunk_boundaries() {
        let renames = renames();
        let first = Bytes::from_static(br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"t0","#);
        let second = Bytes::from_static(br#""arguments":"{}"}}]}}]}"#);
        let done = Bytes::from_static(b"\n\ndata: [DONE]\n\n");
        let stream = RestoreStream::new(
            Box::new(futures::stream::iter(vec![
                Ok(first),
                Ok(second),
                Ok(done),
            ])),
            renames,
        );
        let mut stream = stream;
        let mut collected = Vec::new();
        while let Some(chunk) = stream.next().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        let text = String::from_utf8(collected).unwrap();
        assert!(text.contains("get_weather"), "got {text}");
        assert!(text.contains("[DONE]"), "got {text}");
    }

    #[tokio::test]
    async fn stream_passes_through_partial_tail_on_eof() {
        let renames = renames();
        let partial = Bytes::from_static(br#"data: {"choices":[{"delta":{"content":"x"}"#);
        let mut stream = RestoreStream::new(
            Box::new(futures::stream::iter(vec![Ok(partial)])),
            renames,
        );
        let chunk = stream.next().await.unwrap().unwrap();
        assert_eq!(&chunk[..], br#"data: {"choices":[{"delta":{"content":"x"}"#);
        assert!(stream.next().await.is_none());
    }
}
