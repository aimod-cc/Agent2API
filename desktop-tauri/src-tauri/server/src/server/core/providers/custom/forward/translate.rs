use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::server::core::protocol::{anthropic_outbound, gemini, responses_outbound};
use crate::server::core::upstream::usage::RequestTelemetry;

use super::OutboundKind;

/// 非 `[DONE]` 协议（Gemini）收到 `finishReason` 后等待晚到 `usageMetadata` 与 EOF 的短宽限期。
const TERMINAL_GRACE_DEFAULT: Duration = Duration::from_secs(2);
const MAX_TERMINAL_GRACE_DRAIN: usize = 16;

pub(super) struct ProtocolTranslateStream {
    inner: futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
    machine: TranslateMachine,
    pending: std::collections::VecDeque<bytes::Bytes>,
    upstream_done: bool,
    terminal_grace: Duration,
    terminal_grace_sleep: Option<Pin<Box<tokio::time::Sleep>>>,
    terminal_grace_expired: bool,
    terminal_grace_drained: usize,
    telemetry: Option<Arc<RequestTelemetry>>,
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

    fn take_service_tier(&mut self) -> Option<String> {
        match self {
            Self::Responses(machine) => machine.take_service_tier(),
            Self::Anthropic(_) | Self::Gemini(_) => None,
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

    /// 非 `[DONE]` 协议（Gemini）是否已见到 `finishReason`（仍在等待可能的晚到 `usageMetadata`）。
    fn saw_finish(&self) -> bool {
        match self {
            Self::Gemini(machine) => machine.saw_finish(),
            Self::Responses(_) | Self::Anthropic(_) => false,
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
            Duration::from_millis(crate::server::config::timeout_settings().stream_idle_ms()),
        );
        Self::from_stream(kind, model, session, guarded, Some(telemetry.clone()), capture)
    }

    fn from_stream(
        kind: OutboundKind,
        model: &str,
        session: &str,
        inner: futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
        telemetry: Option<Arc<RequestTelemetry>>,
        capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
    ) -> Self {
        Self {
            inner,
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
            terminal_grace: TERMINAL_GRACE_DEFAULT,
            terminal_grace_sleep: None,
            terminal_grace_expired: false,
            terminal_grace_drained: 0,
            telemetry,
            capture,
        }
    }

    fn record_service_tier(&mut self) {
        if let (Some(telemetry), Some(tier)) = (&self.telemetry, self.machine.take_service_tier()) {
            telemetry.record_response_service_tier(&tier);
        }
    }

    #[cfg(test)]
    fn with_terminal_grace(mut self, grace: Duration) -> Self {
        self.terminal_grace = grace;
        self
    }

    fn arm_terminal_grace(&mut self) {
        if self.machine.saw_finish()
            && !self.machine.is_finished()
            && !self.terminal_grace_expired
            && self.terminal_grace_sleep.is_none()
        {
            self.terminal_grace_sleep = Some(Box::pin(tokio::time::sleep(self.terminal_grace)));
        }
    }

    fn finish_from_terminal(&mut self) {
        use futures::StreamExt;
        self.terminal_grace_sleep = None;
        self.upstream_done = true;
        self.inner = futures::stream::empty::<Result<bytes::Bytes, std::io::Error>>().boxed();
        for frame in self.machine.finish() {
            self.pending.push_back(frame);
        }
        self.record_service_tier();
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
            if !self.terminal_grace_expired {
                if let Some(timer) = self.terminal_grace_sleep.as_mut() {
                    if timer.as_mut().poll(cx).is_ready() {
                        self.terminal_grace_sleep = None;
                        self.terminal_grace_expired = true;
                    }
                }
            }
            if self.terminal_grace_expired {
                if self.terminal_grace_drained >= MAX_TERMINAL_GRACE_DRAIN {
                    self.finish_from_terminal();
                    continue;
                }
                self.terminal_grace_drained += 1;
            }
            match self.inner.poll_next_unpin(cx) {
                std::task::Poll::Pending => {
                    if self.terminal_grace_expired {
                        self.finish_from_terminal();
                        continue;
                    }
                    return std::task::Poll::Pending;
                }
                std::task::Poll::Ready(None) => {
                    self.finish_from_terminal();
                }
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    // 采集上游原始字节，不把生成的 Chat 帧混入调试报文。
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    for frame in self.machine.push(&bytes) {
                        self.pending.push_back(frame);
                    }
                    self.record_service_tier();
                    // 翻译器到了终态：错误帧与 [DONE] 已经在 pending 里，不必再等上游
                    // 自己结束 —— 继续读只会让上游连接与请求槽位被占着，上游持续发送时
                    // 空闲守卫也不会触发。上游当场放掉，不等包装层被下游放掉（下游停读时
                    // 它会一直活着）；之后把 pending 吐完即返回 None。
                    if self.machine.is_finished() {
                        self.terminal_grace_sleep = None;
                        self.upstream_done = true;
                        self.inner =
                            futures::stream::empty::<Result<bytes::Bytes, std::io::Error>>()
                                .boxed();
                    } else {
                        self.arm_terminal_grace();
                    }
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    if self.machine.saw_finish()
                        && error
                            .to_string()
                            .starts_with(crate::server::core::upstream::stall::IDLE_TIMEOUT_PREFIX)
                    {
                        self.finish_from_terminal();
                        continue;
                    }
                    self.terminal_grace_sleep = None;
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

    /// 自定义提供商 Gemini 模式：收到 `finishReason` 后保留晚到的 `usageMetadata`，
    /// 即使上游持续发 `: keepalive` 永不关流，短宽限期到期即正常收口并放掉上游。
    #[tokio::test]
    async fn gemini_translate_stream_finishes_cleanly_after_terminal_grace_with_trailing_usage() {
        let dropped = Arc::new(AtomicBool::new(false));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<bytes::Bytes, std::io::Error>>();
        struct DropWatchRx {
            rx: tokio::sync::mpsc::UnboundedReceiver<Result<bytes::Bytes, std::io::Error>>,
            dropped: Arc<AtomicBool>,
        }
        impl futures::Stream for DropWatchRx {
            type Item = Result<bytes::Bytes, std::io::Error>;
            fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
                self.rx.poll_recv(cx)
            }
        }
        impl Drop for DropWatchRx {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let sender = tokio::spawn(async move {
            let _ = tx.send(Ok(bytes::Bytes::from_static(
                b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\",\"index\":0}]}\n\n",
            )));
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = tx.send(Ok(bytes::Bytes::from_static(
                b"data: {\"usageMetadata\":{\"promptTokenCount\":18,\"candidatesTokenCount\":7,\"totalTokenCount\":25}}\n\n",
            )));
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(12)).await;
                if tx.send(Ok(bytes::Bytes::from_static(b": keepalive\n\n"))).is_err() {
                    break;
                }
            }
        });

        let guarded = crate::server::core::upstream::stall::idle_guard(
            Box::pin(DropWatchRx { rx, dropped: dropped.clone() }),
            Duration::from_secs(60),
        );
        let mut stream = ProtocolTranslateStream::from_stream(
            OutboundKind::Gemini,
            "gemini-2.5-pro",
            "",
            guarded,
            None,
            None,
        )
        .with_terminal_grace(Duration::from_millis(100));

        let output = drain(&mut stream).await;
        sender.abort();
        assert!(output.contains("\"content\":\"hi\""), "正文应完整下发: {output}");
        assert!(output.contains("\"finish_reason\":\"stop\""), "应补齐 finish_reason: {output}");
        assert!(output.contains("\"prompt_tokens\":18") && output.contains("\"total_tokens\":25"), "应保留晚到的 usageMetadata: {output}");
        assert!(output.ends_with("data: [DONE]\n\n"), "应以 [DONE] 收尾: {output}");
        assert!(dropped.load(Ordering::SeqCst), "宽限期到期后应立即放掉上游连接");
    }

    /// 自定义提供商 Gemini 模式：当 `stream_idle` 短于 `terminal_grace` 且已收到 `finishReason` 时，
    /// 豁免空闲超时并按正常终态补齐 finish + usage + `[DONE]`。
    #[tokio::test]
    async fn gemini_translate_stream_exempts_post_finish_reason_idle_timeout() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<bytes::Bytes, std::io::Error>>();
        let _keep_open = tx.clone();
        let _ = tx.send(Ok(bytes::Bytes::from_static(
            b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":11,\"candidatesTokenCount\":9,\"totalTokenCount\":20}}\n\n",
        )));
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let guarded = crate::server::core::upstream::stall::idle_guard(
            Box::pin(upstream),
            Duration::from_millis(30),
        );
        let mut stream = ProtocolTranslateStream::from_stream(
            OutboundKind::Gemini,
            "gemini-2.5-pro",
            "",
            guarded,
            None,
            None,
        )
        .with_terminal_grace(Duration::from_secs(5));

        let output = drain(&mut stream).await;
        assert!(output.contains("\"content\":\"ok\""), "正文应保留: {output}");
        assert!(output.contains("\"finish_reason\":\"stop\""), "应补齐 finish_reason: {output}");
        assert!(output.contains("\"total_tokens\":20"), "应保留完整 Token: {output}");
        assert!(output.ends_with("data: [DONE]\n\n"), "应正常以 [DONE] 收尾: {output}");
    }

    #[tokio::test]
    async fn responses_translate_stream_records_response_service_tier_on_telemetry() {
        let chunks = vec![
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(
                b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"service_tier\":\"priority\"}}\n\n",
            )),
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(
                b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"service_tier\":\"default\",\"usage\":{\"input_tokens\":10,\"output_tokens\":4}}}\n\n",
            )),
        ];
        let telemetry = Arc::new(RequestTelemetry::new());
        let mut stream = ProtocolTranslateStream::from_stream(
            OutboundKind::Responses,
            "gpt-6",
            "",
            Box::pin(futures::stream::iter(chunks)),
            Some(telemetry.clone()),
            None,
        );
        let _ = drain(&mut stream).await;
        let snapshot = telemetry.snapshot();
        assert_eq!(
            snapshot.route.as_ref().and_then(|route| route.pointer("/serviceTier/response")),
            Some(&serde_json::json!("default"))
        );
    }
}
