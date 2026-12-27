//! 流式帧的网关侧消费者。
//!
//! ── 这个类型解决什么 ────────────────────────────────────────
//! `ForwardOutcome::Stream` 要求一个**活的** `Stream`，而插件的字节在另一个
//! 进程里。跨进程把它拉平之后，网关这侧拿到的是「一条无界通道 + 一个额度
//! 计数器」，本类型把那两样重新装成一条 `Stream` —— 上层（`chat.rs` 的
//! `RecordingStream`、协议翻译、续写）看到的形状与内置家完全一致。
//!
//! ── 背压在这里发生 ──────────────────────────────────────────
//! 插件侧的窗口是 [`proto::DEFAULT_WINDOW_BYTES`]，每发一个 chunk 就
//! `forget()` 掉等量额度（见 SDK 的 `StreamSink`）。额度只有网关发
//! `credit{n}` 才补回来。所以本类型**每消费一个 chunk 就归还等量额度**：
//! 客户端读得慢 → 上层不 poll 我们 → 我们不归还 → 插件停在 `send` 上。
//! 这条链断了的话症状是「插件把整段回答缓冲进自己的内存」，背压形同虚设。
//!
//! ── 为什么收尾要合成错误帧 ──────────────────────────────────
//! 客户端此时已经收到 HTTP 200 与部分内容，唯一能告诉它「这条流是失败的」
//! 的办法就是在流里写一条错误帧（内置家的 `ForwardStream` 是同一处置）。
//! 插件自己可能已经写过一条 —— 所以合成前先看尾巴：末尾已经有 `[DONE]`
//! 就不再补，避免客户端收到两个终止信号。

pub(super) mod workbuddy;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::Stream;
use serde_json::{json, Value};

use agent2api_provider_protocol as proto;

use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::errors::GatewayError;
use crate::server::logging;

pub(crate) type FailureSlot = Arc<Mutex<Option<GatewayError>>>;
pub(crate) type PrivateFailureSlot = Arc<Mutex<Option<Value>>>;

use super::errors::strict;
use super::wasm::conversation::ConversationOwner;
use super::{Host, StreamEvent};

/// 标准 Chat SSE 的只读用量旁路；跨分片缓冲有界，不改写下发字节。
#[derive(Default)]
struct UsageSniffer {
    strict_provider: Option<&'static str>,
    workbuddy: bool,
    workbuddy_failure: Option<GatewayError>,
    line: Vec<u8>,
    data: Vec<u8>,
    line_bytes: usize,
    event_bytes: usize,
    skipping_event: bool,
    skip_lf: bool,
    first_line_seen: bool,
    non_error_event_seen: bool,
    defer_telemetry_error: bool,
    deferred_error: Option<String>,
    done: bool,
    failure: Option<Value>,
}

impl UsageSniffer {
    const MAX_EVENT_BYTES: usize = 1024 * 1024;

    fn feed(&mut self, bytes: &[u8], telemetry: &RequestTelemetry) {
        for &byte in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' { continue; }
            }
            if byte == b'\r' || byte == b'\n' {
                self.consume_line(telemetry);
                self.skip_lf = byte == b'\r';
            } else {
                self.line_bytes = self.line_bytes.saturating_add(1);
                self.event_bytes = self.event_bytes.saturating_add(1);
                if self.event_bytes > Self::MAX_EVENT_BYTES {
                    self.line.clear();
                    self.data.clear();
                    // 超大事件只在下一个空行恢复，余段不能被误认成新事件。
                    self.skipping_event = true;
                }
                if !self.skipping_event { self.line.push(byte); }
            }
        }
    }

    fn finish(&mut self, telemetry: &RequestTelemetry) {
        if self.line_bytes > 0 { self.consume_line(telemetry); }
        // 流已到达 EOF，末尾缓冲事件即完整边界；避免上游 `[DONE]` 缺少尾部空行时被误判为未结束。
        if !self.skipping_event { self.consume_data(telemetry, true); }
        self.line.clear();
        self.data.clear();
        self.line_bytes = 0;
        self.event_bytes = 0;
        self.skipping_event = false;
        self.skip_lf = false;
    }

    fn consume_line(&mut self, telemetry: &RequestTelemetry) {
        if self.line_bytes > 0 {
            self.event_bytes = self.event_bytes.saturating_add(1);
            if self.event_bytes > Self::MAX_EVENT_BYTES {
                self.line.clear();
                self.data.clear();
                self.skipping_event = true;
            }
        }
        if self.line_bytes == 0 {
            if !self.skipping_event { self.consume_data(telemetry, true); }
            self.data.clear();
            self.event_bytes = 0;
            self.skipping_event = false;
        } else if !self.skipping_event {
            let line = if !self.first_line_seen {
                self.line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&self.line)
            } else { &self.line };
            let payload = line.strip_prefix(b"data:").or_else(|| (line == b"data").then_some(&[][..]));
            if let Some(payload) = payload {
                let payload = payload.strip_prefix(b" ").unwrap_or(payload);
                self.data.extend_from_slice(payload);
                self.data.push(b'\n');
                // 聚合器逐行识别错误；本家完整JSON行到达即可记住，不能等空行而漏过聚合早退。
                if self.workbuddy { self.consume_data(telemetry, false); }
            }
        }
        self.first_line_seen = true;
        self.line.clear();
        self.line_bytes = 0;
    }

    fn remember_workbuddy_error(&mut self, error: GatewayError) {
        match &mut self.workbuddy_failure {
            Some(previous) => super::errors::workbuddy_stream::merge(previous, error),
            None => self.workbuddy_failure = Some(error),
        }
    }

    fn consume_data(&mut self, telemetry: &RequestTelemetry, complete: bool) {
        let Ok(text) = std::str::from_utf8(&self.data) else { return };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "[DONE]" {
            self.done |= complete;
            return;
        }
        if ![b"usage".as_slice(), b"error".as_slice()]
            .iter().any(|field| self.data.windows(field.len()).any(|window| window == *field))
        {
            if complete {
                self.non_error_event_seen = true;
            }
            return;
        }
        let Ok(chunk) = serde_json::from_slice::<Value>(&self.data) else {
            if complete {
                self.non_error_event_seen = true;
            }
            return;
        };
        if let Some(usage) = chunk.get("usage").filter(|value| value.is_object()) {
            telemetry.report_usage(usage);
        }
        if let Some(provider) = self.strict_provider {
            if let Some((failure, private)) = strict::stream_failure(provider, &chunk) {
                let prior_interruption = self.failure.as_ref().is_some_and(|body| {
                    matches!(body.get("statusCode").and_then(Value::as_u64), Some(499 | 504))
                });
                if self.failure.is_none() || strict::stopped(&failure) && !prior_interruption {
                    self.failure = Some(private);
                }
                telemetry.note_error(&failure.message);
            }
            return;
        }
        if self.workbuddy {
            if let Some(error) = chunk.get("error").filter(|value| crate::server::core::protocol::is_truthy(value)) {
                self.remember_workbuddy_error(super::errors::workbuddy_stream::frame(error));
            }
            return;
        }
        if let Some(error) = chunk.get("error").filter(|value| crate::server::core::protocol::is_truthy(value)) {
            if self.failure.is_none() { self.failure = Some(error.clone()); }
            let message = error.get("message").and_then(Value::as_str)
                .or_else(|| error.as_str()).filter(|text| !text.trim().is_empty())
                .map(str::to_string).unwrap_or_else(|| "上游流式返回错误".to_string());
            if self.defer_telemetry_error {
                if self.deferred_error.is_none() {
                    self.deferred_error = Some(message);
                }
            } else {
                telemetry.note_error(&message);
            }
        } else if complete {
            self.non_error_event_seen = true;
        }
    }
}

/// 错误正文先暂停下发，最多等一秒/16条/256KiB补齐同一调用的控制终态。
struct WorkbuddyTail {
    until: Pin<Box<tokio::time::Sleep>>,
    events: usize,
    bytes: usize,
}

/// 一条插件流在网关侧的形态。
pub(crate) struct RpcStream {
    /// 宿主（Drop 时要发 abort / 清登记）。
    host: Arc<Host>,
    lease: Option<Arc<super::activity::UsageLease>>,
    conversation: Option<ConversationOwner>,
    /// 本次调用的 RPC id。
    id: i64,
    /// 插件的 chunk / 收尾事件。
    events: super::StreamEvents,
    /// 归还额度的发送端（见模块头）。通道关闭 = 本流结束，泵任务自行退出。
    credit: tokio::sync::mpsc::UnboundedSender<usize>,
    /// 待下发的合成帧（错误帧 / 补的 `[DONE]`）。
    pending: VecDeque<Bytes>,
    /// 已经排好收尾帧，下一次 poll 直接返回 `None`。
    ended: bool,
    /// usage / 首响旁路槽。
    telemetry: Arc<RequestTelemetry>,
    usage: UsageSniffer,
    failure: Option<FailureSlot>,
    private_failure: Option<PrivateFailureSlot>,
    raw: bool,
    workbuddy: bool,
    workbuddy_owner: Option<workbuddy::Owner>,
    workbuddy_tail: Option<WorkbuddyTail>,
    workbuddy_synthetic: bool,
    settling: Option<futures::future::BoxFuture<'static, ()>>,
    /// CatPaw 专用：首帧预读期间累积正文，识别「余额不足」假 200 账单提示。
    notice: Option<super::catpaw_notice::Scan>,
}

impl RpcStream {
    /// 建一条流，并起一个**额度泵**。
    ///
    /// ── 为什么额度要单独一个任务 ────────────────────────────────
    /// `poll_next` 是同步的，而归还额度要写 stdin（异步）。在 `poll_next`
    /// 里 `tokio::spawn` 一个写任务会让每个 chunk 起一个任务（高频流上是
    /// 每秒几十个），而泵任务是一条流一个：它阻塞在 `recv` 上，来一个还一个。
    ///
    /// `pending` 是「已经从通道里取出来、但还没下发」的正文（见
    /// [`Self::with_pending`] 的说明）。
    pub(super) fn with_pending(
        provider: &'static str,
        host: Arc<Host>,
        id: i64,
        events: super::StreamEvents,
        pending: Option<Vec<u8>>,
        telemetry: Arc<RequestTelemetry>,
        failure: Option<FailureSlot>,
        private_failure: Option<PrivateFailureSlot>,
        lease: Arc<super::activity::UsageLease>,
    ) -> Self {
        Self::with_pending_deferred(
            provider,
            host,
            id,
            events,
            pending,
            telemetry,
            failure,
            private_failure,
            lease,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn with_pending_deferred(
        provider: &'static str,
        host: Arc<Host>,
        id: i64,
        events: super::StreamEvents,
        pending: Option<Vec<u8>>,
        telemetry: Arc<RequestTelemetry>,
        failure: Option<FailureSlot>,
        private_failure: Option<PrivateFailureSlot>,
        lease: Arc<super::activity::UsageLease>,
        defer_initial_error: bool,
    ) -> Self {
        let (credit, mut credit_rx) = tokio::sync::mpsc::unbounded_channel::<usize>();
        let pump_host = host.clone();
        tokio::spawn(async move {
            while let Some(n) = credit_rx.recv().await {
                pump_host.credit(id, n).await;
            }
        });
        let mut queue = VecDeque::new();
        let mut notice = (provider == "catpaw" && !strict::applies(provider))
            .then(super::catpaw_notice::Scan::default);
        let mut usage = UsageSniffer {
            strict_provider: strict::applies(provider).then_some(provider),
            workbuddy: provider == "workbuddy" && host.options.wasm.is_some(),
            defer_telemetry_error: defer_initial_error,
            ..UsageSniffer::default()
        };
        if let Some(bytes) = pending {
            if usage.workbuddy { let _ = credit.send(bytes.len() + proto::FRAME_OVERHEAD_BYTES); }
            usage.feed(&bytes, &telemetry);
            if let Some(notice) = &mut notice { notice.push(&bytes); }
            queue.push_back(Bytes::from(bytes));
        }
        Self {
            host,
            lease: Some(lease),
            conversation: None,
            id,
            events,
            credit,
            pending: queue,
            ended: false,
            telemetry,
            usage,
            failure,
            private_failure,
            raw: false,
            workbuddy: false,
            workbuddy_owner: None,
            workbuddy_tail: None,
            workbuddy_synthetic: false,
            settling: None,
            notice,
        }
    }

    pub(super) fn with_workbuddy(mut self, owner: Option<workbuddy::Owner>) -> Self {
        self.workbuddy = owner.is_some();
        self.workbuddy_owner = owner;
        // constructor中已嗅探pending首块，此时补同一处理，不允许首块绕过记账。
        if self.workbuddy { self.capture_frame_failure(); self.wait_workbuddy_tail(); }
        self
    }

    fn start_settlement(&mut self) {
        if !self.workbuddy || self.settling.is_some() || self.workbuddy_owner.is_none() { return; }
        if self.telemetry.is_cancelled() {
            self.capture_failure(crate::server::core::upstream::cancellation::cancelled_error());
        }
        let error = self.failure.as_ref().and_then(|slot| slot.lock().ok().and_then(|value| value.clone()));
        if error.is_none() { return; }
        if let (Some(error), Some(owner), Some(slot)) = (error, self.workbuddy_owner.take(), self.failure.clone()) {
            self.settling = Some(owner.settle(error, slot));
        }
    }

    fn workbuddy_error(&self) -> Option<GatewayError> {
        self.failure.as_ref().and_then(|slot| slot.lock().ok().and_then(|error| error.clone()))
    }

    fn wait_workbuddy_tail(&mut self) {
        if !self.workbuddy || self.workbuddy_owner.is_none() || self.workbuddy_tail.is_some()
            || self.workbuddy_error().is_none() { return; }
        if self.ended { self.start_settlement(); return; }
        self.workbuddy_tail = Some(WorkbuddyTail {
            until: Box::pin(tokio::time::sleep(std::time::Duration::from_secs(1))), events: 0, bytes: 0,
        });
    }

    fn finish_workbuddy_tail(&mut self) {
        self.workbuddy_tail = None;
        self.close_conversation();
        self.usage.finish(&self.telemetry);
        self.capture_frame_failure();
        self.ended = true;
        self.start_settlement();
    }

    fn poll_workbuddy_tail(&mut self, context: &mut Context<'_>) -> Poll<()> {
        loop {
            let Some(tail) = &mut self.workbuddy_tail else { return Poll::Ready(()); };
            if self.telemetry.is_cancelled() {
                self.capture_failure(crate::server::core::upstream::cancellation::cancelled_error());
                self.finish_workbuddy_tail();
                return Poll::Ready(());
            }
            // 宿主WASM分片最多64KiB；读下一片前预留完整一片，尾部不会越过256KiB。
            if tail.until.as_mut().poll(context).is_ready() || tail.events >= 16
                || tail.bytes.saturating_add(64 * 1024) > 256 * 1024 {
                self.finish_workbuddy_tail();
                return Poll::Ready(());
            }
            let event = match self.events.poll_recv(context) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(event) => event,
            };
            if let Some(tail) = &mut self.workbuddy_tail { tail.events += 1; }
            match event {
                Some(StreamEvent::Chunk(bytes)) => {
                    let _ = self.credit.send(bytes.len() + proto::FRAME_OVERHEAD_BYTES);
                    if let Some(tail) = &mut self.workbuddy_tail { tail.bytes = tail.bytes.saturating_add(bytes.len()); }
                    self.usage.feed(&bytes, &self.telemetry);
                    self.capture_frame_failure();
                    self.pending.push_back(Bytes::from(bytes));
                }
                Some(StreamEvent::Head(_)) => {},
                Some(StreamEvent::Done(Err(error))) => {
                    self.capture_failure(super::errors::workbuddy_stream::control(error));
                    self.finish_workbuddy_tail();
                    return Poll::Ready(());
                }
                Some(StreamEvent::Done(Ok(_))) => {
                    self.finish_workbuddy_tail();
                    return Poll::Ready(());
                }
                Some(StreamEvent::Failed(_)) | None => {
                    self.capture_failure(GatewayError::with_status(502, "WorkBuddy流在错误终态确认前中断")
                        .with_code("runtime_stream_interrupted"));
                    self.finish_workbuddy_tail();
                    return Poll::Ready(());
                }
            }
        }
    }

    pub(super) fn with_conversation(mut self, owner: Option<ConversationOwner>) -> Self {
        self.conversation = owner;
        self
    }

    fn close_conversation(&mut self) { drop(self.conversation.take()); }

    pub(super) fn raw(mut self) -> Self {
        self.raw = true;
        self
    }

    /// 流式 2xx 建流前的首帧错误预检（非 strict / 非 workbuddy 通用兜底）。
    ///
    /// 在把 HTTP 200 与流句柄交回编排层/客户端之前，有界预读到首个完整事件：
    /// - 若尚未产出任何正常事件就收到明确错误帧（SSE `data: {"error": ...}`、
    ///   原始 JSON `{"error": ...}` 或控制层 `Done(Err)` / `Failed`），直接返回 `Err`
    ///   并保持 `response_started()` 为 `false`，让上层进入统一错误策略结算
    ///   （解除粘性、记录账号冷却/降级；若未触碰重放锁则可顺延换号）；
    /// - 一旦看到首个正常事件或达到安全缓冲上限，立刻放行所有已读字节并补记首帧。
    fn release_deferred_telemetry_error(&mut self) {
        self.usage.defer_telemetry_error = false;
        if let Some(message) = self.usage.deferred_error.take() {
            self.telemetry.note_error(&message);
        }
    }

    pub(super) async fn peek_initial_inband_error(&mut self) -> Result<(), GatewayError> {
        const MAX_PEEK_BYTES: usize = 64 * 1024;
        const MAX_PEEK_CHUNKS: usize = 16;

        let mut buffered_bytes: usize = self.pending.iter().map(Bytes::len).sum();
        let mut chunks_read: usize = 0;

        loop {
            if self.telemetry.is_cancelled() {
                self.close_conversation();
                self.ended = true;
                return Err(crate::server::core::upstream::cancellation::cancelled_error());
            }
            if let Some(error) = self.usage.failure.clone() {
                self.close_conversation();
                self.ended = true;
                return Err(frame_failure(&error));
            }
            // CatPaw 的余额不足是一条 HTTP 200 的**正常 assistant 消息**（见
            // `catpaw_notice` 的说明）。它和真实回答在帧层面没有区别，只能在
            // 首帧放行前按文案改判：命中就不发成功终态，交给错误策略冷却账号
            // 并换下一家；仍是文案前缀时继续预读（`Hold`），别抢先下发。
            let mut hold_notice = false;
            if let Some(notice) = &self.notice {
                match notice.verdict() {
                    super::catpaw_notice::Verdict::Billing(text) => {
                        self.close_conversation();
                        self.usage.finish(&self.telemetry);
                        self.capture_frame_failure();
                        self.ended = true;
                        self.telemetry.note_error(&text);
                        return Err(super::catpaw_notice::billing_error(&text));
                    }
                    super::catpaw_notice::Verdict::Hold => hold_notice = true,
                    super::catpaw_notice::Verdict::Other => {}
                }
            }
            if self.usage.non_error_event_seen && !hold_notice {
                if !self.pending.is_empty() {
                    self.telemetry.note_transport_frame();
                }
                self.release_deferred_telemetry_error();
                return Ok(());
            }
            let raw_decision = if hold_notice { None } else { raw_json_initial_error(&self.pending) };
            if let Some(decision) = raw_decision {
                return match decision {
                    Ok(error) => {
                        self.close_conversation();
                        self.ended = true;
                        Err(error)
                    }
                    Err(()) => {
                        if !self.pending.is_empty() {
                            self.telemetry.note_transport_frame();
                        }
                        self.release_deferred_telemetry_error();
                        Ok(())
                    }
                };
            }
            if self.ended || buffered_bytes >= MAX_PEEK_BYTES || chunks_read >= MAX_PEEK_CHUNKS {
                if !self.pending.is_empty() {
                    self.telemetry.note_transport_frame();
                }
                self.release_deferred_telemetry_error();
                return Ok(());
            }
            let event = if let Some(cancel) = self.telemetry.cancel_token() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        self.close_conversation();
                        self.ended = true;
                        return Err(crate::server::core::upstream::cancellation::cancelled_error());
                    }
                    event = self.events.recv() => event,
                }
            } else {
                self.events.recv().await
            };
            match event {
                None => {
                    self.close_conversation();
                    self.usage.finish(&self.telemetry);
                    self.capture_frame_failure();
                    self.ended = true;
                    if let Some(error) = self.usage.failure.clone() {
                        return Err(frame_failure(&error));
                    }
                    return Err(
                        GatewayError::with_status(502, "插件流在收尾信号之前中断")
                            .with_code("runtime_stream_interrupted"),
                    );
                }
                Some(StreamEvent::Head(_)) => {}
                Some(StreamEvent::Chunk(bytes)) => {
                    let _ = self.credit.send(bytes.len() + proto::FRAME_OVERHEAD_BYTES);
                    self.usage.feed(&bytes, &self.telemetry);
                    if let Some(notice) = &mut self.notice { notice.push(&bytes); }
                    self.capture_frame_failure();
                    buffered_bytes = buffered_bytes.saturating_add(bytes.len());
                    chunks_read += 1;
                    self.pending.push_back(Bytes::from(bytes));
                }
                Some(StreamEvent::Failed(message)) => {
                    self.close_conversation();
                    self.usage.finish(&self.telemetry);
                    self.capture_frame_failure();
                    self.ended = true;
                    if let Some(error) = self.usage.failure.clone() {
                        return Err(frame_failure(&error));
                    }
                    return Err(
                        GatewayError::with_status(502, message)
                            .with_code("runtime_stream_interrupted"),
                    );
                }
                Some(StreamEvent::Done(Ok(_))) => {
                    self.close_conversation();
                    self.usage.finish(&self.telemetry);
                    self.capture_frame_failure();
                    if let Some(error) = self.usage.failure.clone() {
                        self.ended = true;
                        return Err(frame_failure(&error));
                    }
                    if let Some(super::catpaw_notice::Verdict::Billing(text)) =
                        self.notice.as_ref().map(super::catpaw_notice::Scan::verdict)
                    {
                        self.ended = true;
                        self.telemetry.note_error(&text);
                        return Err(super::catpaw_notice::billing_error(&text));
                    }
                    if let Some(Ok(error)) = raw_json_initial_error(&self.pending) {
                        self.ended = true;
                        return Err(error);
                    }
                    if !self.usage.done {
                        if self.failure.is_some() {
                            self.ended = true;
                            return Err(
                                GatewayError::with_status(502, "辅助程序流缺少真实 [DONE]，未补成功终态")
                                    .with_code("runtime_stream_interrupted"),
                            );
                        }
                        self.pending.push_back(Bytes::from_static(b"\n\ndata: [DONE]\n\n"));
                    }
                    self.ended = true;
                    if !self.pending.is_empty() {
                        self.telemetry.note_transport_frame();
                    }
                    self.release_deferred_telemetry_error();
                    return Ok(());
                }
                Some(StreamEvent::Done(Err(error))) => {
                    self.close_conversation();
                    self.usage.finish(&self.telemetry);
                    self.capture_frame_failure();
                    self.ended = true;
                    if let Some(frame_err) = self.usage.failure.clone() {
                        return Err(frame_failure(&frame_err));
                    }
                    return Err(super::rpc::rpc_error(
                        "",
                        error,
                        proto::methods::gateway::CONVERSATION,
                    ));
                }
            }
        }
    }

    fn capture_failure(&self, error: GatewayError) {
        if let Some(slot) = &self.failure {
            let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.workbuddy {
                match slot.as_mut() {
                    Some(previous) => super::errors::workbuddy_stream::merge(previous, error),
                    None => *slot = Some(error),
                }
                return;
            }
            // 已确认的取消/超时/清理失败不能被更早的额度帧覆盖。
            if slot.is_none() || self.usage.strict_provider.is_some() && strict::stopped(&error)
                && !slot.as_ref().is_some_and(|prior| matches!(prior.status_code, 499 | 504)) {
                *slot = Some(error);
            }
        }
    }

    fn capture_frame_failure(&self) {
        if self.workbuddy {
            if let Some(error) = &self.usage.workbuddy_failure { self.capture_failure(error.clone()); }
            return;
        }
        let Some(error) = &self.usage.failure else { return };
        if let Some(provider) = self.usage.strict_provider {
            if let Some((failure, private)) = strict::stream_failure(provider, &json!({ "error": error })) {
                if let Some(slot) = &self.private_failure {
                    let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if slot.is_none() || strict::stopped(&failure) { *slot = Some(private); }
                }
                self.capture_failure(failure);
            }
            return;
        }
        self.capture_failure(frame_failure(error));
    }

    /// 排上「错误帧 + [DONE]」收尾。
    fn finish_with_error(&mut self, message: &str) {
        self.close_conversation();
        self.usage.finish(&self.telemetry);
        self.capture_frame_failure();
        if let Some(provider) = self.usage.strict_provider {
            let failure = strict::fatal(provider, 502, "runtime_stream_interrupted");
            self.finish_strict_error(failure);
            return;
        }
        if self.workbuddy {
            if self.workbuddy_error().is_none() {
                self.capture_failure(GatewayError::with_status(502, message).with_code("runtime_stream_interrupted"));
            }
            self.ended = true;
            self.workbuddy_synthetic = !self.usage.done;
            self.start_settlement();
            return;
        }
        self.capture_failure(GatewayError::with_status(502, message).with_code("runtime_stream_interrupted"));
        self.ended = true;
        logging::console_line("[Model]", &format!("❌ {message}"));
        self.telemetry.note_error(message);
        if self.usage.done {
            // 插件自己已经收尾过了：再写一条会让客户端收到两个终止信号
            return;
        }
        self.pending.push_back(crate::server::core::upstream::sse::sse_frame(&json!({
            "error": {
                "message": message,
                "type": "proxy_error",
            }
        })));
        if self.failure.is_none() {
            self.pending.push_back(Bytes::from_static(b"data: [DONE]\n\n"));
        }
    }
    fn finish_strict_error(&mut self, failure: GatewayError) {
        self.close_conversation();
        let failure = self.failure.as_ref().and_then(|slot| {
            let guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.as_ref().filter(|prior| matches!(prior.status_code, 499 | 504)).cloned()
        }).unwrap_or(failure);
        if strict::stopped(&failure) {
            if let Some(slot) = &self.private_failure {
                slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
            }
        }
        self.capture_failure(failure.clone());
        self.ended = true;
        logging::console_line("[Model]", &failure.message);
        self.telemetry.note_error(&failure.message);
        if !self.usage.done {
            self.pending.push_back(crate::server::core::upstream::sse::sse_frame(&failure.payload()));
        }
    }
}

impl Stream for RpcStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.as_mut().get_mut();
        loop {
            if this.workbuddy_tail.is_some() && this.poll_workbuddy_tail(context).is_pending() { return Poll::Pending; }
            if let Some(settling) = &mut this.settling {
                if settling.as_mut().poll(context).is_pending() { return Poll::Pending; }
                this.settling = None;
            }
            if this.workbuddy_synthetic {
                this.workbuddy_synthetic = false;
                if let Some(error) = this.workbuddy_error() {
                    this.pending.push_back(super::errors::workbuddy_stream::stream_frame(&error));
                }
            }
            if let Some(frame) = this.pending.pop_front() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if this.ended {
                this.close_conversation();
                return Poll::Ready(None);
            }
            if this.raw {
                match this.events.poll_recv(context) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Some(StreamEvent::Chunk(bytes))) => {
                        let _ = this.credit.send(bytes.len() + proto::FRAME_OVERHEAD_BYTES);
                        return Poll::Ready(Some(Ok(Bytes::from(bytes))));
                    }
                    Poll::Ready(Some(StreamEvent::Done(Ok(_)))) => {
                        this.close_conversation(); this.ended = true; return Poll::Ready(None);
                    }
                    Poll::Ready(Some(StreamEvent::Head(_))) => continue,
                    event => {
                        this.close_conversation();
                        let message = match event {
                            Poll::Ready(Some(StreamEvent::Done(Err(error)))) => error.message,
                            Poll::Ready(Some(StreamEvent::Failed(message))) => message,
                            _ => "插件流在收尾信号之前中断".to_string(),
                        };
                        this.ended = true;
                        return Poll::Ready(Some(Err(std::io::Error::other(message))));
                    }
                }
            }
            match this.events.poll_recv(context) {
                Poll::Pending => return Poll::Pending,
                // 通道关了却没有 `Done`：宿主被清表（进程没了 / 主动关停）。
                // 不合成错误的话，客户端会把截断当成正常结束。
                Poll::Ready(None) => this.finish_with_error("插件流在收尾信号之前中断"),
                // 重复的 head（插件协议违规）：消费者只认第一条，后续丢弃。
                // 不报错是因为它不影响正文 —— 一条多余的控制帧不该毁掉整条流。
                Poll::Ready(Some(StreamEvent::Head(_))) => {}
                Poll::Ready(Some(StreamEvent::Chunk(bytes))) => {
                    // 归还等量额度：载荷 + 帧开销（与插件侧计费口径逐字一致，
                    // 差一个常量就会让窗口缓慢泄漏或溢出）
                    let _ = this.credit.send(bytes.len() + proto::FRAME_OVERHEAD_BYTES);
                    this.usage.feed(&bytes, &this.telemetry);
                    this.capture_frame_failure();
                    this.telemetry.note_transport_frame();
                    if this.workbuddy {
                        this.wait_workbuddy_tail();
                        if this.workbuddy_tail.is_some() || this.settling.is_some() {
                            this.pending.push_back(Bytes::from(bytes));
                            continue;
                        }
                    }
                    return Poll::Ready(Some(Ok(Bytes::from(bytes))));
                }
                Poll::Ready(Some(StreamEvent::Failed(message))) => {
                    this.close_conversation();
                    if let Some(provider) = this.usage.strict_provider {
                        this.usage.finish(&this.telemetry);
                        this.capture_frame_failure();
                        this.finish_strict_error(strict::fatal(provider, 502, "runtime_stream_interrupted"));
                    } else { this.finish_with_error(&message); }
                }
                Poll::Ready(Some(StreamEvent::Done(Ok(_)))) => {
                    this.close_conversation();
                    this.usage.finish(&this.telemetry);
                    this.capture_frame_failure();
                    if this.workbuddy { this.start_settlement(); }
                    // 插件正常结束。它本该自己写 `[DONE]`；漏了就在这里补上
                    // —— 少一个终止帧会让客户端一直等（连接挂着不关）。
                    if !this.usage.done {
                        if this.failure.is_some() {
                            this.finish_with_error("辅助程序流缺少真实 [DONE]，未补成功终态");
                            continue;
                        }
                        this.pending.push_back(Bytes::from_static(b"\n\ndata: [DONE]\n\n"));
                    }
                    this.ended = true;
                }
                Poll::Ready(Some(StreamEvent::Done(Err(error)))) => {
                    this.close_conversation();
                    if this.workbuddy || this.usage.strict_provider.is_some() {
                        this.usage.finish(&this.telemetry);
                        this.capture_frame_failure();
                    }
                    if let Some(provider) = this.usage.strict_provider {
                        if let Some((_, private)) = strict::private_control(&error) {
                            if let Some(slot) = &this.private_failure {
                                let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                if slot.is_none() { *slot = Some(private); }
                            }
                        }
                        let failure = super::rpc::rpc_error(provider, error, proto::methods::gateway::CONVERSATION);
                        this.finish_strict_error(failure);
                    } else {
                        let failure = if this.workbuddy { super::errors::workbuddy_stream::control(error.clone()) }
                            else { super::rpc::rpc_error("", error.clone(), proto::methods::gateway::CONVERSATION) };
                        this.capture_failure(failure);
                        this.finish_with_error(&error.message);
                    }
                }
            }
        }
    }
}

impl Drop for RpcStream {
    fn drop(&mut self) {
        self.close_conversation();
        let unfinished = self.host.close_stream(self.id);
        if unfinished {
            let host = self.host.clone();
            let id = self.id;
            let lease = self.lease.take();
            crate::spawn_task(async move {
                let _lease = lease;
                host.abort(id).await;
            });
        }
    }
}

fn raw_json_initial_error(pending: &VecDeque<Bytes>) -> Option<Result<GatewayError, ()>> {
    let total: usize = pending.iter().map(Bytes::len).sum();
    if total == 0 {
        return None;
    }
    let mut joined = Vec::with_capacity(total);
    for chunk in pending {
        joined.extend_from_slice(chunk);
    }
    let trimmed = joined
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&joined);
    let first = trimmed.iter().copied().find(|byte| !byte.is_ascii_whitespace())?;
    if first != b'{' {
        return None;
    }
    let value: Value = serde_json::from_slice(trimmed).ok()?;
    if let Some(error) = value
        .get("error")
        .filter(|value| crate::server::core::protocol::is_truthy(value))
    {
        Some(Ok(frame_failure(error)))
    } else {
        Some(Err(()))
    }
}

fn frame_failure(error: &Value) -> GatewayError {
    let raw_code = error.get("code").and_then(|value| {
        value
            .as_str()
            .map(str::to_string)
            .or_else(|| value.as_i64().map(|code| code.to_string()))
    });
    let raw_message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .unwrap_or("上游流式返回错误")
        .to_string();
    if let Some(parsed) = raw_code
        .as_deref()
        .filter(|code| code.starts_with("provider_http:"))
        .and_then(|code| {
            super::errors::control_error(&proto::WireError::with_code(raw_message.clone(), code))
        })
    {
        return parsed;
    }
    let status = error
        .get("status")
        .or_else(|| error.get("statusCode"))
        .and_then(Value::as_u64)
        .and_then(|status| i32::try_from(status).ok())
        .filter(|status| (400..600).contains(status))
        .unwrap_or(502);
    let mut failure = GatewayError::with_status(status, raw_message);
    failure.code = error
        .get("providerCode")
        .or_else(|| error.get("provider_code"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(raw_code)
        .or_else(|| error.get("type").and_then(Value::as_str).map(str::to_string));
    failure.upstream_code = error
        .get("upstreamCode")
        .or_else(|| error.get("upstream_code"))
        .and_then(Value::as_i64)
        .or_else(|| error.get("code").and_then(Value::as_i64));
    let reset_at = error
        .get("resetAt")
        .or_else(|| error.get("reset_at"))
        .and_then(Value::as_i64)
        .filter(|reset| {
            *reset >= 0
                && *reset <= (1_i64 << 53) - 1
                && chrono::DateTime::from_timestamp_millis(*reset).is_some()
        });
    let credential_scope = error
        .get("credentialScope")
        .or_else(|| error.get("credential_scope"))
        .and_then(Value::as_str)
        .filter(|scope| super::errors::credential_scope_allowed(scope))
        .map(str::to_string);
    if reset_at.is_some() || credential_scope.is_some() || failure.code.is_some() {
        failure.plugin_metadata = Some(crate::server::errors::PluginErrorMetadata {
            reset_at,
            credential_scope,
            provider_code: failure.code.clone(),
            account_semantic: None,
        });
    }
    failure.retry_after_secs = error
        .get("retryAfterSecs")
        .or_else(|| error.get("retry_after_secs"))
        .or_else(|| error.get("retryAfter"))
        .and_then(Value::as_u64);
    failure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_failure_unpacks_provider_http_and_explicit_status_metadata() {
        let wrapped = json!({
            "message": "Antigravity 要求完成官方账号验证，请在官方页面处理后重试",
            "code": r#"provider_http:{"status":403,"code":"antigravity_verification_required"}"#,
            "type": "upstream_error"
        });
        let parsed = frame_failure(&wrapped);
        assert_eq!(parsed.status_code, 403);
        assert_eq!(parsed.code.as_deref(), Some("antigravity_verification_required"));

        let explicit = json!({
            "message": "Antigravity 要求完成官方账号验证，请在官方页面处理后重试",
            "code": "antigravity_verification_required",
            "providerCode": "antigravity_verification_required",
            "status": 403,
            "type": "upstream_error"
        });
        let parsed2 = frame_failure(&explicit);
        assert_eq!(parsed2.status_code, 403);
        assert_eq!(parsed2.code.as_deref(), Some("antigravity_verification_required"));
    }

    #[test]
    fn usage_sniffer_marks_done_when_eof_lacks_trailing_blank_line() {
        for payload in [
            b"data: {\"choices\":[]}\n\ndata: [DONE]".as_slice(),
            b"data: {\"choices\":[]}\n\ndata: [DONE]\n".as_slice(),
            b"data: {\"choices\":[]}\n\ndata: [DONE]\r\n".as_slice(),
            b"data: {\"choices\":[]}\n\ndata:[DONE]".as_slice(),
        ] {
            let telemetry = RequestTelemetry::new();
            let mut sniffer = UsageSniffer::default();
            sniffer.feed(payload, &telemetry);
            sniffer.finish(&telemetry);
            assert!(sniffer.done, "EOF 处应识别无尾空行的 [DONE]: {:?}", String::from_utf8_lossy(payload));
        }

        // 跨分片且无尾部换行同样应识别为已完成
        let telemetry = RequestTelemetry::new();
        let mut chunked = UsageSniffer::default();
        chunked.feed(b"data: {\"choices\":[]}\n\ndata: [DO", &telemetry);
        chunked.feed(b"NE]", &telemetry);
        chunked.finish(&telemetry);
        assert!(chunked.done, "跨分片的无尾换行 [DONE] 在 EOF 应标记 done");

        // 未发送 [DONE] 或仅在 JSON 正文中包含字面量时，不应误判为已完成
        for payload in [
            b"data: {\"choices\":[]}\n\n".as_slice(),
            b"data: {\"choices\":[{\"delta\":{\"content\":\"data: [DONE]\"}}]}\n\n".as_slice(),
        ] {
            let telemetry = RequestTelemetry::new();
            let mut sniffer = UsageSniffer::default();
            sniffer.feed(payload, &telemetry);
            sniffer.finish(&telemetry);
            assert!(!sniffer.done, "缺少真实 [DONE] 时不应标记 done: {:?}", String::from_utf8_lossy(payload));
        }
    }

    #[test]
    fn usage_sniffer_distinguishes_initial_inband_error_from_normal_sse_events() {
        // 仅含心跳注释与首帧业务错误时，应命中 failure 且未标记 non_error_event_seen
        let telemetry = RequestTelemetry::new();
        let mut err_sniffer = UsageSniffer::default();
        err_sniffer.feed(
            b": keepalive\n\ndata: {\"error\":{\"message\":\"Request failed. Please switch models and retry, or contact technical support for assistance.\"}}\n\n",
            &telemetry,
        );
        assert!(!err_sniffer.non_error_event_seen);
        let err = err_sniffer.failure.as_ref().expect("应捕获首帧 SSE error");
        let parsed = frame_failure(err);
        assert_eq!(parsed.status_code, 502);
        assert_eq!(
            parsed.message,
            "Request failed. Please switch models and retry, or contact technical support for assistance."
        );

        // 正常首帧应立即标记 non_error_event_seen，且不误报 failure
        let telemetry = RequestTelemetry::new();
        let mut ok_sniffer = UsageSniffer::default();
        ok_sniffer.feed(
            b"data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            &telemetry,
        );
        assert!(ok_sniffer.non_error_event_seen);
        assert!(ok_sniffer.failure.is_none());
    }

    #[test]
    fn raw_json_initial_error_detects_inband_error_and_allows_normal_json() {
        let mut err_pending = VecDeque::new();
        err_pending.push_back(Bytes::from_static(
            br#"{"error":{"message":"New session request rate exceeded. Please retry later or set up a custom model."}}"#,
        ));
        let err = raw_json_initial_error(&err_pending)
            .expect("完整 JSON 错误体应立即可判")
            .expect("应识别为错误");
        assert_eq!(err.status_code, 502);
        assert_eq!(
            err.message,
            "New session request rate exceeded. Please retry later or set up a custom model."
        );

        let mut string_err_pending = VecDeque::new();
        string_err_pending.push_back(Bytes::from_static(br#"{"error":"upstream failed"}"#));
        let str_err = raw_json_initial_error(&string_err_pending)
            .expect("字符串 error 字段应立即可判")
            .expect("应识别为错误");
        assert_eq!(str_err.message, "upstream failed");

        let mut ok_pending = VecDeque::new();
        ok_pending.push_back(Bytes::from_static(br#"{"id":"1","choices":[]}"#));
        assert!(matches!(raw_json_initial_error(&ok_pending), Some(Err(()))));

        let mut sse_pending = VecDeque::new();
        sse_pending.push_back(Bytes::from_static(b"data: {\"choices\":[]}\n\n"));
        assert!(raw_json_initial_error(&sse_pending).is_none());
    }

    #[test]
    fn usage_sniffer_defers_telemetry_error_until_released_so_failover_stays_clean() {
        let telemetry = RequestTelemetry::new();
        let mut sniffer = UsageSniffer {
            defer_telemetry_error: true,
            ..UsageSniffer::default()
        };
        sniffer.feed(
            b"data: {\"error\":{\"message\":\"Request failed on first account\"}}\n\n",
            &telemetry,
        );
        assert!(sniffer.failure.is_some());
        assert_eq!(
            sniffer.deferred_error.as_deref(),
            Some("Request failed on first account")
        );
        assert!(
            telemetry.snapshot().error.is_none(),
            "首帧预检阶段不得提前污染整条请求的 telemetry.error"
        );
        let snap = telemetry.snapshot();
        assert!(snap.first_response_at.is_none() && snap.first_frame_at.is_none());

        // 若放行后需要补记错误，才写入 telemetry.error
        if let Some(msg) = sniffer.deferred_error.take() {
            telemetry.note_error(&msg);
        }
        assert_eq!(
            telemetry.snapshot().error.as_deref(),
            Some("Request failed on first account")
        );
    }
}
