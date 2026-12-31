//! HTTP/SSE 流式入口的延迟抢先响应状态机（Issue #1222）。
//!
//! 本地并发/RPM 排队发生在转发链内部，若等待超过下游空闲超时（如 Cloudflare 100~125s）
//! 仍未写出响应头，连接会被中间代理断开。启用心跳保活后，流式 HTTP 入口在心跳间隔内
//! 竞争转发准备 future：
//! - 快路径（先完成）：完整保留原有 HTTP 状态码、响应头与 JSON 错误体；
//! - 慢/排队路径（先到期）：立即返回 `200 text/event-stream`，首帧补 `: keepalive\n\n`，
//!   等待期间按间隔持续保活，完成后无缝衔接流式输出或协议错误帧；
//! - 客户端在等待阶段断开时，响应流被 Drop → 立即 Drop `prepare` future → 自动取消排队
//!   并触发 `DisconnectGuard::drop` 落账 408 与注销取消令牌。

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::Response;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use crate::server::core::protocol;
use crate::server::core::protocol::native::{self as native_protocol, WireProtocol};
use crate::server::core::stream_keepalive::KeepaliveStream;

use super::pipeline;

pub(in crate::server::api) const SSE_KEEPALIVE: &[u8] = b": keepalive\n\n";

pub(in crate::server::api) const CATPAW_UNCONFIRMED_MESSAGE: &str =
    "CatPaw 最终工具输出未完整核对，未把输出准备当作交付成功或开放续接";

pub(in crate::server::api) type FrameStream =
    Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>;

pub(in crate::server::api) enum LateSseResult {
    /// 正常流式响应（调用方已完成协议转换 / safeguard / `RecordingStream` 包装与 `guard.handoff()`）。
    Stream(FrameStream),
    /// 失败错误帧（调用方已完成 `record_entry` 记账与 `guard.complete()`）。
    ErrorFrames(Vec<Bytes>),
    /// 非流式成功结果转换得到的完整 SSE 帧序列（调用方已完成 `record_entry` 记账与 `guard.complete()`）。
    Frames(Vec<Bytes>),
}

/// 在心跳间隔内竞争 `prepare_fut`：先完成走快路径保留原状态码与头，先到期走延迟 SSE 保活流。
pub(in crate::server::api) async fn respond_or_queue<T, F, Fast, Late>(
    interval: Duration,
    prepare_fut: F,
    build_fast: Fast,
    build_late: Late,
) -> Response
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
    Fast: FnOnce(T) -> Response + Send + 'static,
    Late: FnOnce(T) -> LateSseResult + Send + 'static,
{
    let mut prepare = Box::pin(prepare_fut);
    let sleep = tokio::time::sleep(interval);
    tokio::pin!(sleep);
    tokio::select! {
        biased;
        ready = &mut prepare => build_fast(ready),
        _ = &mut sleep => {
            let queued = QueuedSseStream {
                interval,
                sleep: Box::pin(tokio::time::sleep(interval)),
                state: QueuedSseState::EmitFirstKeepalive {
                    prepare,
                    build_late: Some(Box::new(build_late)),
                    _marker: PhantomData,
                },
            };
            pipeline::sse_response_with_keepalive(StatusCode::OK, Box::new(queued), false)
        }
    }
}

type LateBuilder<T> = Box<dyn FnOnce(T) -> LateSseResult + Send>;

enum QueuedSseState<T, F> {
    EmitFirstKeepalive {
        prepare: Pin<Box<F>>,
        build_late: Option<LateBuilder<T>>,
        _marker: PhantomData<fn() -> T>,
    },
    Waiting {
        prepare: Pin<Box<F>>,
        build_late: Option<LateBuilder<T>>,
        _marker: PhantomData<fn() -> T>,
    },
    Streaming(KeepaliveStream<FrameStream>),
    Trailing(VecDeque<Bytes>),
    Done,
}

struct QueuedSseStream<T, F> {
    interval: Duration,
    sleep: Pin<Box<tokio::time::Sleep>>,
    state: QueuedSseState<T, F>,
}

impl<T, F> Stream for QueuedSseStream<T, F>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    type Item = Result<Bytes, io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            match &mut this.state {
                QueuedSseState::EmitFirstKeepalive { .. } => {
                    if let QueuedSseState::EmitFirstKeepalive {
                        prepare,
                        build_late,
                        _marker,
                    } = std::mem::replace(&mut this.state, QueuedSseState::Done)
                    {
                        this.sleep.as_mut().reset(tokio::time::Instant::now() + this.interval);
                        this.state = QueuedSseState::Waiting { prepare, build_late, _marker };
                    }
                    return Poll::Ready(Some(Ok(Bytes::from_static(SSE_KEEPALIVE))));
                }
                QueuedSseState::Waiting { prepare, .. } => match prepare.as_mut().poll(cx) {
                    Poll::Ready(ready) => {
                        let build_late = match std::mem::replace(&mut this.state, QueuedSseState::Done) {
                            QueuedSseState::Waiting { mut build_late, .. } => build_late.take(),
                            _ => None,
                        };
                        let Some(build_late) = build_late else {
                            return Poll::Ready(None);
                        };
                        this.state = match build_late(ready) {
                            LateSseResult::Stream(inner) => {
                                QueuedSseState::Streaming(KeepaliveStream::new(inner))
                            }
                            LateSseResult::ErrorFrames(frames) | LateSseResult::Frames(frames) => {
                                QueuedSseState::Trailing(VecDeque::from(frames))
                            }
                        };
                        continue;
                    }
                    Poll::Pending => {
                        if this.sleep.as_mut().poll(cx).is_ready() {
                            this.sleep.as_mut().reset(tokio::time::Instant::now() + this.interval);
                            return Poll::Ready(Some(Ok(Bytes::from_static(SSE_KEEPALIVE))));
                        }
                        return Poll::Pending;
                    }
                },
                QueuedSseState::Streaming(stream) => {
                    let polled = stream.poll_next_unpin(cx);
                    if matches!(polled, Poll::Ready(None)) {
                        this.state = QueuedSseState::Done;
                    }
                    return polled;
                }
                QueuedSseState::Trailing(frames) => {
                    if let Some(frame) = frames.pop_front() {
                        return Poll::Ready(Some(Ok(frame)));
                    }
                    this.state = QueuedSseState::Done;
                    return Poll::Ready(None);
                }
                QueuedSseState::Done => return Poll::Ready(None),
            }
        }
    }
}

/// 构造延迟 SSE 路径的标准协议错误帧；Chat 协议额外补发 `data: [DONE]\n\n`。
pub(in crate::server::api) fn error_frames(protocol: WireProtocol, message: &str) -> Vec<Bytes> {
    let mut frames = vec![native_protocol::error_frame(protocol, message, 0)];
    if protocol == WireProtocol::Chat {
        frames.push(Bytes::from_static(b"data: [DONE]\n\n"));
    }
    frames
}

/// 从上游非 2xx JSON 响应体中提取可读错误文案。
pub(in crate::server::api) fn json_error_message(body: &Value, status: StatusCode) -> String {
    fn non_empty(v: &Value) -> Option<&str> {
        v.as_str().map(str::trim).filter(|text| !text.is_empty())
    }
    body.pointer("/error/message")
        .and_then(non_empty)
        .or_else(|| body.get("message").and_then(non_empty))
        .or_else(|| body.get("error").and_then(non_empty))
        .map(str::to_string)
        .unwrap_or_else(|| format!("上游返回 HTTP {}", status.as_u16()))
}

/// 延迟路径接收 `catpaw_output::converted_outcome` 返回的 `Response`：
/// 2xx 流式结果原样接续，非 2xx 失败转为对应协议的 SSE 错误帧。
pub(in crate::server::api) fn catpaw_late_result(
    protocol: WireProtocol,
    response: Response,
) -> LateSseResult {
    if response.status().is_success() {
        let stream = response
            .into_body()
            .into_data_stream()
            .map(|item| item.map_err(io::Error::other));
        return LateSseResult::Stream(Box::new(Box::pin(stream)));
    }
    LateSseResult::ErrorFrames(error_frames(protocol, CATPAW_UNCONFIRMED_MESSAGE))
}

/// 将单包 Chat Completions JSON 转为合规 SSE 帧序列并补 `data: [DONE]\n\n`。
pub(in crate::server::api) fn chat_completion_events(body: &Value) -> Vec<Bytes> {
    let mut frames = Vec::new();
    let make_chunk = |choices: Value, usage: Option<&Value>| {
        let mut chunk = json!({
            "id": body.get("id").and_then(Value::as_str).unwrap_or(""),
            "object": "chat.completion.chunk",
            "model": body.get("model").and_then(Value::as_str).unwrap_or(""),
            "choices": choices,
        });
        if let Some(created) = body.get("created").filter(|v| !v.is_null()) {
            chunk["created"] = created.clone();
        }
        if let Some(usage) = usage {
            chunk["usage"] = usage.clone();
        }
        protocol::chat_frame(&chunk)
    };

    if let Some(choice) = body.pointer("/choices/0") {
        let message = choice.get("message").unwrap_or(&Value::Null);
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("assistant");
        frames.push(make_chunk(
            json!([{ "index": 0, "delta": { "role": role }, "finish_reason": Value::Null }]),
            None,
        ));

        let mut delta = serde_json::Map::new();
        for key in ["reasoning_content", "reasoning"] {
            if let Some(text) = message.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                delta.insert(key.to_string(), Value::String(text.to_string()));
                break;
            }
        }
        if let Some(content) = message.get("content") {
            let text = match content {
                Value::String(s) => s.clone(),
                other => protocol::content_text(other),
            };
            if !text.is_empty() {
                delta.insert("content".to_string(), Value::String(text));
            }
        }
        let mut has_tools = false;
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array).filter(|c| !c.is_empty()) {
            has_tools = true;
            let indexed: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(index, call)| {
                    let mut cloned = call.clone();
                    if let Some(obj) = cloned.as_object_mut() {
                        obj.entry("index".to_string()).or_insert_with(|| json!(index));
                    }
                    cloned
                })
                .collect();
            delta.insert("tool_calls".to_string(), Value::Array(indexed));
        }
        if !delta.is_empty() {
            frames.push(make_chunk(
                json!([{ "index": 0, "delta": Value::Object(delta), "finish_reason": Value::Null }]),
                None,
            ));
        }

        let finish = choice
            .get("finish_reason")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!(if has_tools { "tool_calls" } else { "stop" }));
        frames.push(make_chunk(json!([{ "index": 0, "delta": {}, "finish_reason": finish }]), None));
    }

    if let Some(usage) = body.get("usage").filter(|v| v.is_object()) {
        frames.push(make_chunk(json!([]), Some(usage)));
    }
    frames.push(Bytes::from_static(b"data: [DONE]\n\n"));
    frames
}

/// 将单包 Anthropic Message JSON 转为合规 Messages SSE 帧序列（保留 `safeguard_results`）。
pub(in crate::server::api) fn anthropic_completion_events(body: &Value) -> Vec<Bytes> {
    let mut frames = Vec::new();
    let mut start_msg = body.as_object().cloned().unwrap_or_default();
    start_msg.remove("safeguard_results");
    start_msg.insert("content".to_string(), Value::Array(Vec::new()));
    start_msg.insert("stop_reason".to_string(), Value::Null);
    start_msg.insert("stop_sequence".to_string(), Value::Null);
    frames.push(protocol::event_frame(
        "message_start",
        &json!({ "type": "message_start", "message": Value::Object(start_msg) }),
    ));

    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for (index, block) in blocks.iter().enumerate() {
            push_anthropic_block_events(&mut frames, index, block);
        }
    }

    let mut delta = json!({
        "stop_reason": body.get("stop_reason").cloned().unwrap_or_else(|| json!("end_turn")),
        "stop_sequence": body.get("stop_sequence").cloned().unwrap_or(Value::Null),
    });
    if let Some(safeguard) = body.get("safeguard_results") {
        delta["safeguard_results"] = safeguard.clone();
    }
    let mut msg_delta = json!({ "type": "message_delta", "delta": delta });
    if let Some(usage) = body.get("usage").filter(|v| !v.is_null()) {
        msg_delta["usage"] = usage.clone();
    }
    frames.push(protocol::event_frame("message_delta", &msg_delta));
    frames.push(protocol::event_frame("message_stop", &json!({ "type": "message_stop" })));
    frames
}

fn push_anthropic_block_events(frames: &mut Vec<Bytes>, index: usize, block: &Value) {
    let emit_delta = |frames: &mut Vec<Bytes>, delta: Value| {
        frames.push(protocol::event_frame(
            "content_block_delta",
            &json!({ "type": "content_block_delta", "index": index, "delta": delta }),
        ));
    };
    let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
    let start_block = match kind {
        "thinking" => json!({ "type": "thinking", "thinking": "" }),
        "text" => json!({ "type": "text", "text": "" }),
        "tool_use" => {
            let mut obj = block.as_object().cloned().unwrap_or_default();
            obj.insert("input".to_string(), json!({}));
            Value::Object(obj)
        }
        _ => block.clone(),
    };
    frames.push(protocol::event_frame(
        "content_block_start",
        &json!({ "type": "content_block_start", "index": index, "content_block": start_block }),
    ));
    match kind {
        "thinking" => {
            if let Some(t) = block.get("thinking").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                emit_delta(frames, json!({ "type": "thinking_delta", "thinking": t }));
            }
            if let Some(sig) = block.get("signature").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                emit_delta(frames, json!({ "type": "signature_delta", "signature": sig }));
            }
        }
        "text" => {
            if let Some(t) = block.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                emit_delta(frames, json!({ "type": "text_delta", "text": t }));
            }
        }
        "tool_use" => {
            let partial = block
                .get("input")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::to_string(v).ok())
                .unwrap_or_else(|| "{}".to_string());
            emit_delta(frames, json!({ "type": "input_json_delta", "partial_json": partial }));
        }
        _ => {}
    }
    frames.push(protocol::event_frame(
        "content_block_stop",
        &json!({ "type": "content_block_stop", "index": index }),
    ));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use axum::http::{header, HeaderValue};

    use super::*;

    async fn collect_all(response: Response) -> Vec<u8> {
        let mut stream = response.into_body().into_data_stream();
        let mut out = Vec::new();
        while let Some(item) = stream.next().await {
            out.extend_from_slice(&item.expect("响应流不应报错"));
        }
        out
    }

    async fn next_chunk(
        stream: &mut (impl Stream<Item = Result<Bytes, axum::Error>> + Unpin),
    ) -> Bytes {
        tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("frame timeout")
            .expect("stream ended early")
            .expect("frame error")
    }

    fn json_test_response(status: StatusCode, body: Value, extra: (&'static str, &'static str)) -> Response {
        let mut response = pipeline::json_response(body);
        *response.status_mut() = status;
        response.headers_mut().insert(extra.0, HeaderValue::from_static(extra.1));
        response
    }

    #[tokio::test]
    async fn fast_path_preserves_ok_and_429_without_keepalive() {
        let ok = respond_or_queue(
            Duration::from_secs(5),
            async { json!({ "ok": true }) },
            |body| json_test_response(StatusCode::OK, body, ("x-upstream-id", "req-ok")),
            |_| LateSseResult::ErrorFrames(Vec::new()),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers().get("x-upstream-id").and_then(|v| v.to_str().ok()), Some("req-ok"));
        let ok_body = collect_all(ok).await;
        assert_eq!(serde_json::from_slice::<Value>(&ok_body).unwrap(), json!({ "ok": true }));

        let limited = respond_or_queue(
            Duration::from_secs(5),
            async { json!({ "error": { "message": "rate limited" } }) },
            |body| json_test_response(StatusCode::TOO_MANY_REQUESTS, body, ("retry-after", "12")),
            |_| LateSseResult::ErrorFrames(Vec::new()),
        )
        .await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()), Some("12"));
        let limited_body = collect_all(limited).await;
        assert!(!limited_body.windows(SSE_KEEPALIVE.len()).any(|w| w == SSE_KEEPALIVE));
        assert_eq!(
            serde_json::from_slice::<Value>(&limited_body).unwrap(),
            json!({ "error": { "message": "rate limited" } })
        );
    }

    #[tokio::test]
    async fn slow_path_emits_keepalives_then_streams_data() {
        let (tx, rx) = tokio::sync::oneshot::channel::<&'static str>();
        let response = respond_or_queue(
            Duration::from_millis(25),
            async move { rx.await.expect("sender dropped") },
            |_| panic!("slow path must not hit build_fast"),
            |payload| {
                let data = format!("data: {payload}\n\ndata: [DONE]\n\n");
                LateSseResult::Stream(Box::new(futures::stream::iter([Ok(Bytes::from(data))])))
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("text/event-stream")));
        assert_eq!(response.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()), Some("no-cache"));

        let mut stream = response.into_body().into_data_stream();
        assert_eq!(next_chunk(&mut stream).await, Bytes::from_static(SSE_KEEPALIVE));
        assert_eq!(next_chunk(&mut stream).await, Bytes::from_static(SSE_KEEPALIVE));

        tx.send("hello").expect("receiver dropped");
        let data = next_chunk(&mut stream).await;
        let text = std::str::from_utf8(&data).expect("utf8");
        assert!(text.contains("data: hello\n\n"));
        assert!(text.contains("data: [DONE]\n\n"));
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn slow_path_failure_emits_protocol_error_frames() {
        for (protocol, expect_event, expect_done) in [
            (WireProtocol::Chat, false, true),
            (WireProtocol::Responses, true, false),
            (WireProtocol::Anthropic, true, false),
        ] {
            let (tx, rx) = tokio::sync::oneshot::channel::<&'static str>();
            let response = respond_or_queue(
                Duration::from_millis(20),
                async move { rx.await.expect("sender dropped") },
                |_| panic!("slow path must not hit build_fast"),
                move |msg| LateSseResult::ErrorFrames(error_frames(protocol, msg)),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let mut stream = response.into_body().into_data_stream();
            assert_eq!(next_chunk(&mut stream).await, Bytes::from_static(SSE_KEEPALIVE));

            tx.send("排队超时").expect("receiver dropped");
            let mut tail = Vec::new();
            while let Some(item) = tokio::time::timeout(Duration::from_secs(1), stream.next())
                .await
                .expect("error frame timeout")
            {
                tail.extend_from_slice(&item.expect("error frame must be Ok bytes"));
            }
            let joined = String::from_utf8(tail).expect("utf8");
            assert!(joined.contains("排队超时"), "{protocol:?}: {joined}");
            assert_eq!(joined.contains("event: error\n"), expect_event, "{protocol:?}: {joined}");
            assert_eq!(joined.contains("data: [DONE]\n\n"), expect_done, "{protocol:?}: {joined}");
        }
    }

    #[tokio::test]
    async fn dropping_stream_while_waiting_drops_prepare_future_immediately() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let flag = DropFlag(dropped.clone());
        let response = respond_or_queue(
            Duration::from_millis(20),
            async move {
                let _guard = flag;
                std::future::pending::<()>().await;
            },
            |_| panic!("must enter slow path"),
            |_| LateSseResult::ErrorFrames(Vec::new()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        assert_eq!(next_chunk(&mut stream).await, Bytes::from_static(SSE_KEEPALIVE));
        assert!(!dropped.load(Ordering::SeqCst));
        drop(stream);
        assert!(dropped.load(Ordering::SeqCst), "等待阶段断开必须立即 Drop prepare future");
    }

    #[test]
    fn completion_events_emit_valid_chat_and_anthropic_sse() {
        let chat = json!({
            "id": "chatcmpl-1", "created": 1700000000, "model": "gpt-4",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": "hi" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3 }
        });
        let chat_out = String::from_utf8(
            chat_completion_events(&chat).iter().flat_map(|b| b.as_ref()).copied().collect(),
        )
        .expect("utf8");
        assert!(chat_out.contains("\"content\":\"hi\""));
        assert!(chat_out.contains("\"finish_reason\":\"stop\""));
        assert!(chat_out.contains("\"total_tokens\":3"));
        assert!(chat_out.ends_with("data: [DONE]\n\n"));

        let message = json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-3-7-sonnet",
            "content": [
                { "type": "thinking", "thinking": "hmm", "signature": "sig_1" },
                { "type": "text", "text": "done" },
                { "type": "tool_use", "id": "toolu_1", "name": "bash", "input": { "cmd": "ls" } }
            ],
            "stop_reason": "tool_use", "stop_sequence": null,
            "usage": { "input_tokens": 5, "output_tokens": 7 },
            "safeguard_results": { "status": "available" }
        });
        let anthropic_out = String::from_utf8(
            anthropic_completion_events(&message).iter().flat_map(|b| b.as_ref()).copied().collect(),
        )
        .expect("utf8");
        assert!(anthropic_out.contains("event: message_start\n"));
        assert!(anthropic_out.contains("\"thinking_delta\""));
        assert!(anthropic_out.contains("\"signature_delta\""));
        assert!(anthropic_out.contains("\"text_delta\""));
        assert!(anthropic_out.contains("\"input_json_delta\""));
        assert!(anthropic_out.contains("\"safeguard_results\":{\"status\":\"available\"}"));
        assert!(anthropic_out.contains("event: message_stop\n"));
    }
}
