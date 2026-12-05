use std::sync::Arc;

use crate::server::core::protocol::{anthropic_outbound, gemini, responses_outbound};
use crate::server::core::upstream::usage::RequestTelemetry;

use super::OutboundKind;

pub(super) struct ProtocolTranslateStream {
    inner: futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
    machine: TranslateMachine,
    pending: std::collections::VecDeque<bytes::Bytes>,
    upstream_done: bool,
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
}

enum TranslateMachine {
    Responses(responses_outbound::ChatFromResponsesStream),
    Anthropic(anthropic_outbound::ChatFromAnthropicStream),
    Gemini(gemini::ChatFromGeminiStream),
}

impl TranslateMachine {
    fn push(&mut self, chunk: &[u8]) -> Vec<bytes::Bytes> {
        match self {
            Self::Responses(machine) => machine.push(chunk),
            Self::Anthropic(machine) => machine.push(chunk),
            Self::Gemini(machine) => machine.push(chunk),
        }
    }

    fn finish(&mut self) -> Vec<bytes::Bytes> {
        match self {
            Self::Responses(machine) => machine.finish(),
            Self::Anthropic(machine) => machine.finish(),
            Self::Gemini(machine) => machine.finish(),
        }
    }

    /// 翻译器到了终态（收到完成事件，或单行超限折出错误帧）：包装层据此停读上游
    fn is_finished(&self) -> bool {
        match self {
            Self::Responses(machine) => machine.is_finished(),
            Self::Anthropic(machine) => machine.is_finished(),
            Self::Gemini(machine) => machine.is_finished(),
        }
    }
}

impl ProtocolTranslateStream {
    pub(super) fn new(
        kind: OutboundKind,
        model: &str,
        session: &str,
        response: reqwest::Response,
        telemetry: &Arc<RequestTelemetry>,
    ) -> Self {
        use futures::StreamExt;
        let capture = telemetry.capture();
        if let Some(capture) = &capture {
            capture.attach_response(response.status().as_u16(), response.headers());
        }
        let described = response.bytes_stream().map(|item| {
            item.map_err(|error| {
                std::io::Error::other(crate::server::core::egress::describe_error_detail(&error))
            })
        });
        let guarded = crate::server::core::upstream::stall::idle_guard(
            Box::pin(described),
            std::time::Duration::from_millis(
                crate::server::config::timeout_settings().stream_idle_ms(),
            ),
        );
        Self {
            inner: guarded,
            machine: match kind {
                OutboundKind::Responses => TranslateMachine::Responses(
                    responses_outbound::ChatFromResponsesStream::new(model),
                ),
                OutboundKind::Anthropic => TranslateMachine::Anthropic(
                    anthropic_outbound::ChatFromAnthropicStream::new(model),
                ),
                OutboundKind::Gemini => TranslateMachine::Gemini(
                    gemini::ChatFromGeminiStream::new(model, session),
                ),
            },
            pending: std::collections::VecDeque::new(),
            upstream_done: false,
            capture,
        }
    }
}

impl futures::Stream for ProtocolTranslateStream {
    type Item = Result<bytes::Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use futures::StreamExt;
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return std::task::Poll::Ready(Some(Ok(frame)));
            }
            if self.upstream_done {
                return std::task::Poll::Ready(None);
            }
            match self.inner.poll_next_unpin(cx) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(None) => {
                    self.upstream_done = true;
                    for frame in self.machine.finish() {
                        self.pending.push_back(frame);
                    }
                }
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    // 采集上游原始字节，不把生成的 Chat 帧混入调试报文。
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    for frame in self.machine.push(&bytes) {
                        self.pending.push_back(frame);
                    }
                    // 翻译器到了终态：错误帧与 [DONE] 已经在 pending 里，不必再等上游
                    // 自己结束 —— 继续读只会让上游连接与请求槽位被占着，上游持续发送时
                    // 空闲守卫也不会触发。上游当场放掉，不等包装层被下游放掉（下游停读时
                    // 它会一直活着）；之后把 pending 吐完即返回 None。
                    self.upstream_done = self.machine.is_finished();
                    if self.upstream_done {
                        self.inner = futures::stream::empty::<Result<bytes::Bytes, std::io::Error>>().boxed();
                    }
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    self.upstream_done = true;
                    return std::task::Poll::Ready(Some(Err(error)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! 翻译器进入终态（这里是单行超限）之后，包装层要立刻停读上游并把它放掉：
    //! 错误帧和 `[DONE]` 已经发给客户端，上游连接和请求槽位不该再被占着等它自己结束，
    //! 也不该等到包装层被下游放掉——下游停读时包装层会一直活着。
    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::{Context, Poll};
    use std::time::Duration;

    /// 吐完 `items` 之后永远挂起的上游流，模拟一个不肯结束的上游；
    /// 记下自己被 poll 了几次、有没有被 drop。
    struct EndlessUpstream {
        items: std::vec::IntoIter<bytes::Bytes>,
        polls: Arc<AtomicUsize>,
        dropped: Arc<AtomicBool>,
    }

    impl futures::Stream for EndlessUpstream {
        type Item = Result<bytes::Bytes, std::io::Error>;
        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.polls.fetch_add(1, Ordering::SeqCst);
            match self.items.next() {
                Some(bytes) => Poll::Ready(Some(Ok(bytes))),
                None => Poll::Pending,
            }
        }
    }

    impl Drop for EndlessUpstream {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    /// 一条该协议的 `text_delta` 事件（`text` 为事件里的增量文字）
    fn delta_event(kind: OutboundKind, text: &str) -> bytes::Bytes {
        let line = match kind {
            OutboundKind::Responses => format!(
                "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"{text}\"}}\n\n"
            ),
            OutboundKind::Anthropic => format!(
                "data: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"{text}\"}}}}\n\n"
            ),
            OutboundKind::Gemini => format!(
                "data: {{\"candidates\":[{{\"content\":{{\"role\":\"model\",\"parts\":[{{\"text\":\"{text}\"}}]}},\"index\":0}}]}}\n\n"
            ),
        };
        bytes::Bytes::from(line)
    }

    /// 一个 `ProtocolTranslateStream`：第一个分片里是一条完整事件加一段不带换行的超长
    /// 数据，之后还有一条事件，最后永远挂起。连同上游的 poll 计数与 drop 标记一起返回。
    fn endless(kind: OutboundKind) -> (ProtocolTranslateStream, Arc<AtomicUsize>, Arc<AtomicBool>) {
        use crate::server::core::protocol::MAX_LINE_BYTES;
        let mut first = delta_event(kind, "before").to_vec();
        first.extend(vec![b'a'; MAX_LINE_BYTES + 1]);
        let polls = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let upstream = EndlessUpstream {
            items: vec![bytes::Bytes::from(first), delta_event(kind, "after")].into_iter(),
            polls: polls.clone(),
            dropped: dropped.clone(),
        };
        let response = reqwest::Response::from(
            axum::http::Response::builder()
                .status(200)
                .header("content-type", "text/event-stream")
                .body(reqwest::Body::wrap_stream(upstream))
                .expect("测试夹具的响应构造不应失败"),
        );
        let telemetry = Arc::new(RequestTelemetry::new());
        (ProtocolTranslateStream::new(kind, "m", "", response, &telemetry), polls, dropped)
    }

    /// 把包装层收干。翻译器到了终态它就该结束；上游永远挂起时若还在读，这里会超时。
    async fn drain(stream: &mut ProtocolTranslateStream) -> String {
        use futures::StreamExt;
        let output = tokio::time::timeout(Duration::from_secs(10), async {
            let mut output = Vec::new();
            while let Some(frame) = stream.next().await {
                output.extend_from_slice(&frame.expect("包装层应正常结束"));
            }
            output
        })
        .await
        .unwrap_or_else(|_| panic!("翻译器已进入终态，包装层不该还在等上游"));
        String::from_utf8(output).expect("下发的是 UTF-8")
    }

    /// Responses 兼容模式：单行超限、折出错误帧之后，包装层随即结束并放掉上游。
    #[tokio::test]
    async fn line_buffer_limit_ends_custom_translate_stream_once_translator_finishes_responses() {
        let (mut stream, polls, dropped) = endless(OutboundKind::Responses);
        let output = drain(&mut stream).await;
        assert!(output.contains("before"), "超限之前已完整的帧照常下发");
        assert!(output.contains(crate::server::core::protocol::LINE_TOO_LONG_MESSAGE), "超限要折出错误帧");
        assert!(output.ends_with("data: [DONE]\n\n"), "错误帧之后以 [DONE] 收尾");
        assert!(!output.contains("after"), "终态之后上游的内容不该再下发");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "翻译器到了终态，上游只该被读这一次");
        // 包装层还被持有（下游停读时它会一直活着）：上游也必须已经放掉
        assert!(dropped.load(Ordering::SeqCst), "翻译器到了终态就该放掉上游，不等包装层被下游放掉");
        assert!(stream.machine.is_finished(), "上游是在翻译器的终态被放掉的");
    }

    /// Anthropic 兼容模式：同上。
    #[tokio::test]
    async fn line_buffer_limit_ends_custom_translate_stream_once_translator_finishes_anthropic() {
        let (mut stream, polls, dropped) = endless(OutboundKind::Anthropic);
        let output = drain(&mut stream).await;
        assert!(output.contains("before"), "超限之前已完整的帧照常下发");
        assert!(output.contains(crate::server::core::protocol::LINE_TOO_LONG_MESSAGE), "超限要折出错误帧");
        assert!(output.ends_with("data: [DONE]\n\n"), "错误帧之后以 [DONE] 收尾");
        assert!(!output.contains("after"), "终态之后上游的内容不该再下发");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "翻译器到了终态，上游只该被读这一次");
        // 包装层还被持有（下游停读时它会一直活着）：上游也必须已经放掉
        assert!(dropped.load(Ordering::SeqCst), "翻译器到了终态就该放掉上游，不等包装层被下游放掉");
        assert!(stream.machine.is_finished(), "上游是在翻译器的终态被放掉的");
    }

    /// Gemini 兼容模式：单行超限、折出错误帧之后，包装层随即结束并放掉上游。
    #[tokio::test]
    async fn line_buffer_limit_ends_custom_translate_stream_once_translator_finishes_gemini() {
        let (mut stream, polls, dropped) = endless(OutboundKind::Gemini);
        let output = drain(&mut stream).await;
        assert!(output.contains("before"), "超限之前已完整的帧照常下发");
        assert!(output.contains(crate::server::core::protocol::LINE_TOO_LONG_MESSAGE), "超限要折出错误帧");
        assert!(output.ends_with("data: [DONE]\n\n"), "错误帧之后以 [DONE] 收尾");
        assert!(!output.contains("after"), "终态之后上游的内容不该再下发");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "翻译器到了终态，上游只该被读这一次");
        assert!(dropped.load(Ordering::SeqCst), "翻译器到了终态就该放掉上游，不等包装层被下游放掉");
        assert!(stream.machine.is_finished(), "上游是在翻译器的终态被放掉的");
    }
}
