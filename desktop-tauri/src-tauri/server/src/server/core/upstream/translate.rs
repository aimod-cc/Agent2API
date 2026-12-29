//! 上游**响应协议**的翻译层：上游吐的不是 chat SSE 时，先折成 chat SSE 再下发。
//!
//! ── 为什么在内置家的路径上需要它 ────────────────────────────
//! `ForwardStream` 与聚合器只认**标准 chat SSE**（它们是 SSE 逐行解析的唯一
//! 入口：reasoning 合并、usage 提取、model 回写都挂在那两层）。自定义提供商的
//! 翻译路径（`providers::custom::forward` 的 `ProtocolTranslateStream`）早已
//! 证明了这个结构，但那个实现在 `providers::custom` 下、并且要 slot /
//! connections 两个凭证参数 —— 内置家（ZCode 的活动套餐通道，见
//! `providers::zcode::plan`）由编排层移交凭证，因此这里给一个**不持凭证**的
//! 版本：构造它、交给 `ForwardStream::from_translated` 或聚合器，凭证仍由
//! `provider_loop` 那两处按既有规则处置。
//!
//! ── 本文件服务三种上游响应协议（三家各一台，互不共用）──────────
//!   1. **Anthropic Messages SSE**（`AnthropicToChatStream` ←
//!      `protocol::anthropic_outbound::ChatFromAnthropicStream`）：内置家里只有
//!      ZCode 的活动套餐通道说这套协议；
//!   2. **AI SDK v5 NDJSON**（`AiSdkNdjsonToChatStream` ←
//!      `protocol::ai_sdk_ndjson::ChatFromAiSdkNdjsonStream`）：
//!      `api.commandcode.ai` 的 `/alpha/generate` 返回
//!      `application/x-ndjson`（一行一个 JSON 事件、**HTTP 恒 200**、错误在流内）。
//!      两台状态机不合并：行形态（有无 `data:` 前缀）与事件词表都不同，
//!      合并意味着在两套词表之间做映射，而它们本来就没有共同的上位概念。
//!   3. **Antigravity 的 Gemini v1internal SSE**（`AntigravityToChatStream` ←
//!      `protocol::antigravity_stream::ChatFromAntigravityStream`）：Google Cloud
//!      Code Assist 的 `:streamGenerateContent?alt=sse`，行形态是 SSE 但每帧是
//!      `{"response":{…gemini…}}` 信封（缺省回退顶层），字段路径（`candidates`
//!      / `usageMetadata` / `thought` / `thoughtSignature`）全是 Gemini 方言 ——
//!      与上面两台同样没有可复用的词表，另开一台。
//! 三台壳逐行同构（同一种错误处置、同一种空闲守卫、同一种调试采集），
//! 差别只有内部那台状态机与日志前缀 —— 因此下面三个 struct 读起来是镜像的。
//!
//! ── 与自定义家那条的三个差别（都是刻意的）────────────────────
//!   1. `model` 传**上游真名**（与自定义家一致）：帧里的 `model` 由下游的
//!      回写层按适配器的 `sse_model_rewrite()` 决定要不要改回请求名；
//!   2. `model` 之外不再接受任何 provider 参数：三台状态机各自认自己的事件词表，
//!      壳只负责搬运字节；
//!   3. 调试采集在这里采**上游原始字节**（翻译前），与 chat 路径「采上游原样
//!      吐出的东西」的语义一致 —— 翻译后的 chat 帧只是网关内部的中间形态。
//!
//! ── 硬盘约束 ────────────────────────────────────────────────
//! release 是 `panic=abort`：本文件零 unwrap/expect/panic。

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures::Stream;

use crate::server::core::protocol::anthropic_outbound::ChatFromAnthropicStream;
use crate::server::core::protocol::antigravity_stream::ChatFromAntigravityStream;
use crate::server::core::protocol::chatglm_stream::ChatFromChatglmStream;
use crate::server::core::protocol::ai_sdk_ndjson::ChatFromAiSdkNdjsonStream;

/// 非 `[DONE]` 协议（如 Gemini）收到 `finishReason` 后等待晚到 `usageMetadata` 与 EOF 的短宽限期。
const TERMINAL_GRACE_DEFAULT: Duration = Duration::from_secs(2);
const MAX_TERMINAL_GRACE_DRAIN: usize = 16;

/// 上游 Anthropic SSE → 标准 chat SSE 的字节流（`reqwest::Response` 直接进来）。
///
/// 管道结构：`响应字节 → 空闲守卫 → 转换器 → 帧队列`。错误在构造时就描述成
/// 文案折进 `io::Error`（与 `ForwardStream::new` 同一手法）：空闲守卫的入参是
/// 这个类型，下游两个消费层拿到的也是同一形态 —— 于是「上游断开」与「流式
/// 空闲超时」在流式路径由 `ForwardStream` 补错误帧收尾、在聚合路径转 502，
/// 与 chat 路径的错误语义逐条相同。
pub struct AnthropicToChatStream {
    /// 上游字节流（已描述错误、已装空闲守卫；翻译器到了终态就换成空流，当场放掉上游）
    inner: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>,
    /// 协议状态机（上游事件 → chat 帧）
    machine: ChatFromAnthropicStream,
    /// 已翻译待下发的帧（一个上游 chunk 可能产出多帧）
    pending: VecDeque<Bytes>,
    /// 上游已结束（不再 poll 上游，把 pending 与收尾帧吐完即 None）
    upstream_done: bool,
    /// 调试模式的采集器（None = 未开启）
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
}

impl AnthropicToChatStream {
    /// `model` 是**上游真名**（下发帧里的 `model` 字段，见模块头第 2 条）。
    pub fn new(
        response: reqwest::Response,
        model: &str,
        telemetry: &Arc<super::usage::RequestTelemetry>,
    ) -> Self {
        use futures::StreamExt;
        // reqwest 错误就地描述成文案（折进 io::Error 之后只剩文本可读）；
        // 空闲守卫用设置页「请求超时」的「流式响应空闲超时」那一档 ——
        // 与 chat 路径、自定义家路径三处同源，改设置三处一起变
        let described = response.bytes_stream().map(|item| {
            item.map_err(|error| {
                std::io::Error::other(crate::server::core::egress::describe_error_detail(&error))
            })
        });
        let guarded = super::stall::idle_guard(
            Box::pin(described),
            Duration::from_millis(crate::server::config::timeout_settings().stream_idle_ms()),
        );
        Self {
            inner: guarded,
            machine: ChatFromAnthropicStream::new(model),
            pending: VecDeque::new(),
            upstream_done: false,
            capture: telemetry.capture(),
        }
    }
}

impl Stream for AnthropicToChatStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use futures::StreamExt;
        loop {
            // 先把转换器攒下的帧发完，再拉上游 —— 顺序反了会让同一个上游 chunk
            // 产出的多帧乱序（工具调用的宣告帧必须先于参数帧）
            if let Some(frame) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if self.upstream_done {
                return Poll::Ready(None);
            }
            match self.inner.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    // 上游 EOF：转换器收尾（finish_reason / usage 帧 / [DONE]）
                    self.upstream_done = true;
                    for frame in self.machine.finish() {
                        self.pending.push_back(frame);
                    }
                }
                Poll::Ready(Some(Ok(bytes))) => {
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    for frame in self.machine.push(&bytes[..]) {
                        self.pending.push_back(frame);
                    }
                    // 转换器到了终态（收到 message_stop，或单行超限折出错误帧）：收尾帧与
                    // [DONE] 已在 pending 里，不必再等上游自己结束 —— 继续读只会让上游连接
                    // 与请求槽位被占着，上游持续发送时空闲守卫也不会触发。上游当场放掉，
                    // 不等壳被下游放掉（下游停读时壳会一直活着）；pending 吐完即返回 None。
                    self.upstream_done = self.machine.is_finished();
                    if self.upstream_done {
                        self.inner = futures::stream::empty::<Result<Bytes, std::io::Error>>().boxed();
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    self.upstream_done = true;
                    // 文案已在构造时描述好（见 inner 字段说明）：原样上抛，
                    // 由下游的流 / 聚合器转成错误帧或 502
                    return Poll::Ready(Some(Err(error)));
                }
            }
        }
    }
}

/// 上游 **Command Code NDJSON** → 标准 chat SSE 的字节流
/// （`reqwest::Response` 直接进来）。
///
/// 与 [`AnthropicToChatStream`] 逐行同构：管道结构同样是
/// `响应字节 → 空闲守卫 → 转换器 → 帧队列`，错误同样在构造时就描述成文案折进
/// `io::Error`，`pending` 队列同样保证「同一个上游 chunk 产出的多帧不乱序」
/// （工具的宣告帧必须先于参数帧 —— 本家虽是一次性 `tool-call` 事件，但收尾帧
/// 与 usage 帧也必须排在内容帧之后），EOF 时同样调 `machine.finish()`
/// 完成「收尾 / 报截断」的判定。
///
/// ── 唯一实质差别：上游 HTTP 恒 200 ───────────────────────────
/// 状态码不是成败判据（认证失败、限流、余额不足都在流内 `{"type":"error"}`），
/// 因此编排层**不**按 `response.status()` 分流错误 —— 它照旧把 200 与响应体
/// 一起交进来，成败由这台状态机折出的错误帧表达（聚合器据此转 502、
/// 流式路径原样把错误帧透给客户端）。
pub struct AiSdkNdjsonToChatStream {
    /// 上游字节流（已描述错误、已装空闲守卫；翻译器到了终态就换成空流，当场放掉上游）
    inner: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>,
    /// 协议状态机（上游 NDJSON 事件 → chat 帧）
    machine: ChatFromAiSdkNdjsonStream,
    /// 已翻译待下发的帧（一个上游 chunk 可能产出多帧）
    pending: VecDeque<Bytes>,
    /// 上游已结束（不再 poll 上游，把 pending 与收尾帧吐完即 None）
    upstream_done: bool,
    /// 调试模式的采集器（None = 未开启）
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
}

impl AiSdkNdjsonToChatStream {
    /// `model` 是**上游真名**（下发帧里的 `model` 字段，见模块头）。
    pub fn new(
        response: reqwest::Response,
        model: &str,
        telemetry: &Arc<super::usage::RequestTelemetry>,
    ) -> Self {
        use futures::StreamExt;
        // reqwest 错误就地描述成文案（折进 io::Error 之后只剩文本可读）；
        // 空闲守卫用设置页「请求超时」的「流式响应空闲超时」那一档 ——
        // 与 chat 路径、Anthropic 那条三处同源，改设置三处一起变
        let described = response.bytes_stream().map(|item| {
            item.map_err(|error| {
                std::io::Error::other(crate::server::core::egress::describe_error_detail(&error))
            })
        });
        let guarded = super::stall::idle_guard(
            Box::pin(described),
            Duration::from_millis(crate::server::config::timeout_settings().stream_idle_ms()),
        );
        Self {
            inner: guarded,
            machine: ChatFromAiSdkNdjsonStream::new(model),
            pending: VecDeque::new(),
            upstream_done: false,
            capture: telemetry.capture(),
        }
    }
}

impl Stream for AiSdkNdjsonToChatStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use futures::StreamExt;
        loop {
            // 先把转换器攒下的帧发完，再拉上游 —— 顺序反了会让同一个上游 chunk
            // 产出的多帧乱序（内容帧必须先于本轮的收尾帧 / 错误帧）
            if let Some(frame) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if self.upstream_done {
                return Poll::Ready(None);
            }
            match self.inner.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    // 上游 EOF：转换器收尾（正常 finish 帧 / usage 帧 / [DONE]，
                    // 或「没有完成事件」的截断错误帧 —— 判定在那台状态机里）
                    self.upstream_done = true;
                    for frame in self.machine.finish() {
                        self.pending.push_back(frame);
                    }
                }
                Poll::Ready(Some(Ok(bytes))) => {
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    for frame in self.machine.push(&bytes[..]) {
                        self.pending.push_back(frame);
                    }
                    // 转换器到了终态（收到 finish，或单行超限折出错误帧）：收尾帧与 [DONE]
                    // 已在 pending 里，不必再等上游自己结束 —— 继续读只会让上游连接与
                    // 请求槽位被占着，上游持续发送时空闲守卫也不会触发。上游当场放掉，
                    // 不等壳被下游放掉（下游停读时壳会一直活着）；pending 吐完即返回 None。
                    self.upstream_done = self.machine.is_finished();
                    if self.upstream_done {
                        self.inner = futures::stream::empty::<Result<Bytes, std::io::Error>>().boxed();
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    self.upstream_done = true;
                    // 文案已在构造时描述好（见 inner 字段说明）：原样上抛，
                    // 由下游的流 / 聚合器转成错误帧或 502
                    return Poll::Ready(Some(Err(error)));
                }
            }
        }
    }
}

/// 上游 **智谱清言 SSE（增量帧 + 收尾全文快照混排）** → 标准 chat SSE 的字节流
/// （`reqwest::Response` 直接进来）。
///
/// 与另外三台逐行同构：管道结构同样是
/// `响应字节 → 空闲守卫 → 转换器 → 帧队列`，错误同样在构造时就描述成文案折进
/// `io::Error`，`pending` 队列同样保证「同一个上游 chunk 产出的多帧不乱序」，
/// EOF 时同样调 `machine.finish()` 完成「收尾 / 报截断」的判定。
///
/// ── 与另外三台的实质差别：一轮回答里混着「增量」与「全文快照」两种帧 ──
/// `part.status == "init"` 的帧是**本拍新增的一小段**，带 finish 的帧给的是
/// **整段全文快照**（实测帧序列见 `protocol::chatglm_stream` 的模块头），
/// 而 OpenAI 要的是统一口径的 delta。因此那台状态机
/// （`protocol::chatglm_stream`）按帧语义差分：增量帧原样下发，快照帧只补
/// 还没下发过的后缀。一律按快照差分会让收尾全文被当成重复内容**再发一遍**
/// （用户实测「AI 回答了两遍」）。
///
/// ── 上游状态码仍是成败判据 ──────────────────────────────────
/// 本家正常返回 `text/event-stream`；但**业务失败会以 HTTP 200 +
/// `application/json` 返回**（如 `-1001 剩余积分不足`），那一档由
/// `ChatglmAdapter::is_error_response` 在编排层拦下并走既有错误分类，
/// 不进这台状态机（见那边的说明）。
pub struct ChatglmToChatStream {
    /// 上游字节流（已描述错误、已装空闲守卫）
    inner: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>,
    /// 协议状态机（快照帧 → 增量 chat 帧）
    machine: ChatFromChatglmStream,
    /// 已翻译待下发的帧（一个上游 chunk 可能产出多帧）
    pending: VecDeque<Bytes>,
    /// 上游已结束（不再 poll 上游，把 pending 与收尾帧吐完即 None）
    upstream_done: bool,
    /// 调试模式的采集器（None = 未开启）
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
}

impl ChatglmToChatStream {
    /// `model` 是**上游真名**（下发帧里的 `model` 字段，见模块头）。
    pub fn new(
        response: reqwest::Response,
        model: &str,
        telemetry: &Arc<super::usage::RequestTelemetry>,
    ) -> Self {
        use futures::StreamExt;
        // reqwest 错误就地描述成文案（折进 io::Error 之后只剩文本可读）；
        // 空闲守卫用设置页「请求超时」的「流式响应空闲超时」那一档 ——
        // 与另外三台四处同源，改设置四处一起变
        let described = response.bytes_stream().map(|item| {
            item.map_err(|error| {
                std::io::Error::other(crate::server::core::egress::describe_error_detail(&error))
            })
        });
        let guarded = super::stall::idle_guard(
            Box::pin(described),
            Duration::from_millis(crate::server::config::timeout_settings().stream_idle_ms()),
        );
        Self {
            inner: guarded,
            machine: ChatFromChatglmStream::new(model),
            pending: VecDeque::new(),
            upstream_done: false,
            capture: telemetry.capture(),
        }
    }
}

impl Stream for ChatglmToChatStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use futures::StreamExt;
        loop {
            // 先把转换器攒下的帧发完，再拉上游 —— 顺序反了会让同一个上游 chunk
            // 产出的多帧乱序（内容帧必须先于本轮的收尾帧 / 错误帧）
            if let Some(frame) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if self.upstream_done {
                return Poll::Ready(None);
            }
            match self.inner.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    // 上游 EOF：转换器收尾（正常 finish 帧 / usage 帧 / [DONE]，
                    // 或「没有完成信号」的截断错误帧 —— 判定在那台状态机里）
                    self.upstream_done = true;
                    for frame in self.machine.finish() {
                        self.pending.push_back(frame);
                    }
                }
                Poll::Ready(Some(Ok(bytes))) => {
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    let mut emitted_done = false;
                    for frame in self.machine.push(&bytes[..]) {
                        if frame.as_ref() == b"data: [DONE]\n\n" {
                            emitted_done = true;
                        }
                        self.pending.push_back(frame);
                    }
                    // 智谱清言状态机在顶层 `status: "finish"` 或业务错误时已吐出收尾帧与 `[DONE]`；
                    // 立刻停读并放掉上游连接，避免上游不关连接时白等空闲超时。
                    if emitted_done {
                        self.upstream_done = true;
                        self.inner =
                            futures::stream::empty::<Result<Bytes, std::io::Error>>().boxed();
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    self.upstream_done = true;
                    // 文案已在构造时描述好（见 inner 字段说明）：原样上抛，
                    // 由下游的流 / 聚合器转成错误帧或 502
                    return Poll::Ready(Some(Err(error)));
                }
            }
        }
    }
}

/// 上游 **Antigravity 的 Gemini v1internal SSE** → 标准 chat SSE 的字节流
/// （`reqwest::Response` 直接进来）。
///
/// 与 [`AnthropicToChatStream`] 逐行同构：管道结构同样是
/// `响应字节 → 空闲守卫 → 转换器 → 帧队列`，错误同样在构造时就描述成文案折进
/// `io::Error`，`pending` 队列同样保证「同一个上游 chunk 产出的多帧不乱序」
/// （收尾帧与 usage 帧必须排在内容帧之后），EOF 时同样调 `machine.finish()`
/// 完成「收尾 / 报截断」的判定。
///
/// ── 与另外两台的差别：上游状态码仍是成败判据 ─────────────────
/// 本家的流内错误（`data: {"error":{…}}`）也存在，但 HTTP 非 2xx 同样是真实
/// 错误（401/429/5xx）—— 编排层照旧按状态码分流，翻译状态机只负责把 **200 的
/// 流**折成 chat（流内错误另走错误帧）。这与 Command Code「HTTP 恒 200、成败
/// 全在流内」的那台不同。
pub struct AntigravityToChatStream {
    /// 上游字节流（已描述错误、已装空闲守卫）
    inner: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>,
    /// 协议状态机（Gemini 帧 → chat 帧）
    machine: ChatFromAntigravityStream,
    /// 已翻译待下发的帧（一个上游 chunk 可能产出多帧）
    pending: VecDeque<Bytes>,
    /// 上游已结束（不再 poll 上游，把 pending 与收尾帧吐完即 None）
    upstream_done: bool,
    /// 收到 `finishReason` 后等待晚到 `usageMetadata` 与 EOF 的短宽限时长
    terminal_grace: Duration,
    /// 一次性武装的终态宽限定时器（武装后绝不被后续心跳或尾帧重置）
    terminal_grace_sleep: Option<Pin<Box<tokio::time::Sleep>>>,
    terminal_grace_expired: bool,
    terminal_grace_drained: usize,
    /// 调试模式的采集器（None = 未开启）
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
}

impl AntigravityToChatStream {
    /// `model` 是**上游真名**（下发帧里的 `model` 字段，见模块头）。
    /// `session` 是请求信封里的 `sessionId`（会话稳定键，随分派从信封带出；
    /// 签名缓存兜底档的写入键，拿不到给空串 —— 见
    /// `protocol::antigravity_signature_cache` 的模块头）。
    pub fn new(
        response: reqwest::Response,
        model: &str,
        session: &str,
        telemetry: &Arc<super::usage::RequestTelemetry>,
    ) -> Self {
        use futures::StreamExt;
        // reqwest 错误就地描述成文案（折进 io::Error 之后只剩文本可读）；
        // 空闲守卫用设置页「请求超时」的「流式响应空闲超时」那一档 ——
        // 与另外两台三处同源，改设置三处一起变
        let described = response.bytes_stream().map(|item| {
            item.map_err(|error| {
                std::io::Error::other(crate::server::core::egress::describe_error_detail(&error))
            })
        });
        let guarded = super::stall::idle_guard(
            Box::pin(described),
            Duration::from_millis(crate::server::config::timeout_settings().stream_idle_ms()),
        );
        Self::from_stream(guarded, model, session, telemetry)
    }

    fn from_stream(
        inner: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>,
        model: &str,
        session: &str,
        telemetry: &Arc<super::usage::RequestTelemetry>,
    ) -> Self {
        Self {
            inner,
            machine: ChatFromAntigravityStream::new(model, session),
            pending: VecDeque::new(),
            upstream_done: false,
            terminal_grace: TERMINAL_GRACE_DEFAULT,
            terminal_grace_sleep: None,
            terminal_grace_expired: false,
            terminal_grace_drained: 0,
            capture: telemetry.capture(),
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
        self.inner = futures::stream::empty::<Result<Bytes, std::io::Error>>().boxed();
        for frame in self.machine.finish() {
            self.pending.push_back(frame);
        }
    }
}

impl Stream for AntigravityToChatStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use futures::StreamExt;
        loop {
            // 先把转换器攒下的帧发完，再拉上游 —— 顺序反了会让同一个上游 chunk
            // 产出的多帧乱序（内容帧必须先于本轮的收尾帧 / 错误帧）
            if let Some(frame) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if self.upstream_done {
                return Poll::Ready(None);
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
                Poll::Pending => {
                    if self.terminal_grace_expired {
                        self.finish_from_terminal();
                        continue;
                    }
                    return Poll::Pending;
                }
                Poll::Ready(None) => {
                    // 上游 EOF：转换器收尾（正常 finish 帧 / usage 帧 / [DONE]，
                    // 或「没有完成信号」的截断错误帧 —— 判定在那台状态机里）
                    self.finish_from_terminal();
                }
                Poll::Ready(Some(Ok(bytes))) => {
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    for frame in self.machine.push(&bytes[..]) {
                        self.pending.push_back(frame);
                    }
                    if self.machine.is_finished() {
                        self.terminal_grace_sleep = None;
                        self.upstream_done = true;
                        self.inner =
                            futures::stream::empty::<Result<Bytes, std::io::Error>>().boxed();
                    } else {
                        self.arm_terminal_grace();
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    // 已见到 `finishReason` 后触发空闲超时（如空闲超时短于宽限期）：
                    // 按正常终态收尾，保留晚到的 usageMetadata 并补齐 finish + usage + [DONE]。
                    if self.machine.saw_finish()
                        && error
                            .to_string()
                            .starts_with(super::stall::IDLE_TIMEOUT_PREFIX)
                    {
                        self.finish_from_terminal();
                        continue;
                    }
                    self.terminal_grace_sleep = None;
                    self.upstream_done = true;
                    // 文案已在构造时描述好（见 inner 字段说明）：原样上抛，
                    // 由下游的流 / 聚合器转成错误帧或 502
                    return Poll::Ready(Some(Err(error)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! 翻译器进入终态（这里是单行超限）之后，壳要立刻停读上游并把它放掉：错误帧和
    //! `[DONE]` 已经交给下游，上游连接和请求槽位不该再被占着等它自己结束，也不该
    //! 等到壳被下游放掉——下游停读时壳会一直活着。
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// 吐完 `items` 之后永远挂起的上游流，模拟一个不肯结束的上游；
    /// 记下自己被 poll 了几次、有没有被 drop。
    struct EndlessUpstream {
        items: std::vec::IntoIter<Bytes>,
        polls: Arc<AtomicUsize>,
        dropped: Arc<AtomicBool>,
    }

    impl futures::Stream for EndlessUpstream {
        type Item = Result<Bytes, std::io::Error>;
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

    /// 上游依次给出 `first`、`after` 两个分片，之后永远挂起。
    fn response(first: Bytes, after: Bytes, polls: &Arc<AtomicUsize>, dropped: &Arc<AtomicBool>) -> reqwest::Response {
        let upstream = EndlessUpstream {
            items: vec![first, after].into_iter(),
            polls: polls.clone(),
            dropped: dropped.clone(),
        };
        reqwest::Response::from(
            axum::http::Response::builder()
                .status(200)
                .header("content-type", "text/event-stream")
                .body(reqwest::Body::wrap_stream(upstream))
                .expect("测试夹具的响应构造不应失败"),
        )
    }

    fn telemetry() -> Arc<crate::server::core::upstream::usage::RequestTelemetry> {
        Arc::new(crate::server::core::upstream::usage::RequestTelemetry::new())
    }

    /// 把壳收干。翻译器到了终态它就该结束；上游永远挂起时若还在读，这里会超时。
    async fn drain<S: Stream<Item = Result<Bytes, std::io::Error>> + Unpin>(stream: &mut S) -> String {
        use futures::StreamExt;
        let output = tokio::time::timeout(Duration::from_secs(10), async {
            let mut output = Vec::new();
            while let Some(frame) = stream.next().await {
                output.extend_from_slice(&frame.expect("壳应正常结束"));
            }
            output
        })
        .await
        .unwrap_or_else(|_| panic!("翻译器已进入终态，壳不该还在等上游"));
        String::from_utf8(output).expect("下发的是 UTF-8")
    }

    /// 第一个分片：一条完整事件加一段不带换行的超长数据
    fn oversized(first_event: &[u8]) -> Bytes {
        use crate::server::core::protocol::MAX_LINE_BYTES;
        let mut first = first_event.to_vec();
        first.extend(vec![b'a'; MAX_LINE_BYTES + 1]);
        Bytes::from(first)
    }

    fn probes() -> (Arc<AtomicUsize>, Arc<AtomicBool>) {
        (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)))
    }

    /// Anthropic 壳：单行超限、折出错误帧之后，壳随即结束并放掉上游。
    #[tokio::test]
    async fn line_buffer_limit_ends_anthropic_shell_once_translator_finishes() {
        use crate::server::core::protocol::LINE_TOO_LONG_MESSAGE;
        let (polls, dropped) = probes();
        let first = oversized(b"data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"before\"}}\n\n");
        let mut shell = AnthropicToChatStream::new(
            response(first, Bytes::from_static(b"data: {\"type\":\"message_stop\"}\n\n"), &polls, &dropped),
            "m",
            &telemetry(),
        );
        let output = drain(&mut shell).await;
        assert!(output.contains("before"), "超限之前已完整的帧照常下发");
        assert!(output.contains(LINE_TOO_LONG_MESSAGE), "超限要折出错误帧");
        assert!(output.ends_with("data: [DONE]\n\n"), "错误帧之后以 [DONE] 收尾");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "翻译器到了终态，上游只该被读这一次");
        // 壳还被持有（下游停读时它会一直活着）：上游也必须已经放掉
        assert!(dropped.load(Ordering::SeqCst), "翻译器到了终态就该放掉上游，不等壳被下游放掉");
        assert!(shell.machine.is_finished(), "上游是在翻译器的终态被放掉的");
    }

    /// AI SDK NDJSON 壳：同上。
    #[tokio::test]
    async fn line_buffer_limit_ends_ai_sdk_ndjson_shell_once_translator_finishes() {
        use crate::server::core::protocol::LINE_TOO_LONG_MESSAGE;
        let (polls, dropped) = probes();
        let first = oversized(b"{\"type\":\"text-delta\",\"text\":\"before\"}\n");
        let mut shell = AiSdkNdjsonToChatStream::new(
            response(first, Bytes::from_static(b"{\"type\":\"finish\"}\n"), &polls, &dropped),
            "m",
            &telemetry(),
        );
        let output = drain(&mut shell).await;
        assert!(output.contains("before"), "超限之前已完整的帧照常下发");
        assert!(output.contains(LINE_TOO_LONG_MESSAGE), "超限要折出错误帧");
        assert!(output.ends_with("data: [DONE]\n\n"), "错误帧之后以 [DONE] 收尾");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "翻译器到了终态，上游只该被读这一次");
        // 壳还被持有（下游停读时它会一直活着）：上游也必须已经放掉
        assert!(dropped.load(Ordering::SeqCst), "翻译器到了终态就该放掉上游，不等壳被下游放掉");
        assert!(shell.machine.is_finished(), "上游是在翻译器的终态被放掉的");
    }

    /// 智谱清言壳：收到顶层 `status: "finish"` 后已吐出 `[DONE]`，必须立刻停读并放掉上游。
    #[tokio::test]
    async fn chatglm_shell_drops_upstream_immediately_after_finish_event() {
        let (polls, dropped) = probes();
        let first = Bytes::from_static(
            b"data: {\"status\":\"init\",\"parts\":[{\"logic_id\":\"s\",\"status\":\"init\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}]}]}\n\n",
        );
        let second = Bytes::from_static(
            b"data: {\"status\":\"finish\",\"parts\":[{\"logic_id\":\"s\",\"status\":\"finish\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}]}]}\n\n",
        );
        let mut shell = ChatglmToChatStream::new(
            response(first, second, &polls, &dropped),
            "glm-5",
            &telemetry(),
        );
        let output = drain(&mut shell).await;
        assert!(output.contains("\"content\":\"hello\""), "正文应完整下发: {output}");
        assert!(output.contains("\"finish_reason\":\"stop\""), "应产出收尾帧: {output}");
        assert!(output.ends_with("data: [DONE]\n\n"), "应以 [DONE] 收尾: {output}");
        assert_eq!(polls.load(Ordering::SeqCst), 2, "见到 finish 终态后不得继续 poll 上游");
        assert!(dropped.load(Ordering::SeqCst), "见到 finish 终态后应立刻放掉上游连接");
    }

    /// Antigravity Gemini 壳 + `ForwardStream`：收到 `finishReason` 后保留晚到的 `usageMetadata`，
    /// 随后上游持续发 `: keepalive` 永不关流时，短宽限期到期即正常收口、不误错、不清零 Token。
    #[tokio::test]
    async fn antigravity_shell_finishes_cleanly_after_terminal_grace_preserving_trailing_usage() {
        use crate::server::core::upstream::connections::{ConnectionGuard, Connections};
        use crate::server::core::upstream::sse::FramePolicy;
        use crate::server::core::upstream::ForwardStream;
        use futures::StreamExt;

        let tel = telemetry();
        let dropped = Arc::new(AtomicBool::new(false));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        struct DropWatchRx {
            rx: tokio::sync::mpsc::UnboundedReceiver<Result<Bytes, std::io::Error>>,
            dropped: Arc<AtomicBool>,
        }
        impl Stream for DropWatchRx {
            type Item = Result<Bytes, std::io::Error>;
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
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]},\"index\":0}]}}\n\n",
            )));
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"!\"}]},\"finishReason\":\"STOP\",\"index\":0}]}}\n\n",
            )));
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"response\":{\"usageMetadata\":{\"promptTokenCount\":20,\"candidatesTokenCount\":7,\"thoughtsTokenCount\":3,\"totalTokenCount\":30}}}\n\n",
            )));
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(12)).await;
                if tx.send(Ok(Bytes::from_static(b": keepalive\n\n"))).is_err() {
                    break;
                }
            }
        });

        let upstream = DropWatchRx { rx, dropped: dropped.clone() };
        let guarded = super::super::stall::idle_guard(Box::pin(upstream), Duration::from_secs(60));
        let shell = AntigravityToChatStream::from_stream(guarded, "gemini-2.5-pro", "", &tel)
            .with_terminal_grace(Duration::from_millis(100));
        let mut forward = ForwardStream::from_translated(
            Box::pin(shell),
            None,
            ConnectionGuard::new(Connections::new()),
            tel.clone(),
            FramePolicy::default(),
        );

        let raw = tokio::time::timeout(Duration::from_millis(800), async {
            let mut buf = Vec::new();
            while let Some(frame) = forward.next().await {
                buf.extend_from_slice(&frame.expect("终态宽限收口不应返回错误"));
            }
            buf
        })
        .await
        .expect("终态宽限期到期后应立即正常收口");
        sender.abort();

        let output = String::from_utf8(raw).expect("UTF-8");
        assert!(output.contains("\"content\":\"hi\"") && output.contains("\"content\":\"!\""), "正文应完整: {output}");
        assert!(output.contains("\"finish_reason\":\"stop\""), "应补齐 finish_reason: {output}");
        assert_eq!(output.matches("data: [DONE]\n\n").count(), 1, "应恰好有一个 [DONE]: {output}");
        assert!(!output.contains("\"proxy_error\""), "不应下发错误帧: {output}");
        assert!(dropped.load(Ordering::SeqCst), "宽限期到期后应立即释放上游连接");
        let snap = tel.snapshot();
        assert!(snap.error.is_none(), "不应写入错误: {:?}", snap.error);
        assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (20, 10, 30));
    }

    /// Antigravity Gemini 壳：当 `stream_idle` 短于 `terminal_grace` 且已收到 `finishReason` 时，
    /// 豁免空闲超时并按正常终态收口，完整保留 Token。
    #[tokio::test]
    async fn antigravity_shell_exempts_post_finish_reason_idle_timeout() {
        use crate::server::core::upstream::connections::{ConnectionGuard, Connections};
        use crate::server::core::upstream::sse::FramePolicy;
        use crate::server::core::upstream::ForwardStream;
        use futures::StreamExt;

        let tel = telemetry();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let _keep_open = tx.clone();
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"done\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":14,\"candidatesTokenCount\":6,\"totalTokenCount\":20}}}\n\n",
        )));
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let guarded = super::super::stall::idle_guard(Box::pin(upstream), Duration::from_millis(30));
        let shell = AntigravityToChatStream::from_stream(guarded, "gemini-2.5-pro", "", &tel)
            .with_terminal_grace(Duration::from_secs(5));
        let mut forward = ForwardStream::from_translated(
            Box::pin(shell),
            None,
            ConnectionGuard::new(Connections::new()),
            tel.clone(),
            FramePolicy::default(),
        );

        let raw = tokio::time::timeout(Duration::from_millis(600), async {
            let mut buf = Vec::new();
            while let Some(frame) = forward.next().await {
                buf.extend_from_slice(&frame.expect("豁免终态后空闲超时不应返回错误"));
            }
            buf
        })
        .await
        .expect("终态后触发空闲超时应立即正常收口");
        let output = String::from_utf8(raw).expect("UTF-8");
        assert!(output.contains("\"content\":\"done\""), "正文应完整: {output}");
        assert!(output.contains("\"finish_reason\":\"stop\""), "应补齐 finish_reason: {output}");
        assert_eq!(output.matches("data: [DONE]\n\n").count(), 1, "应恰好有一个 [DONE]: {output}");
        assert!(!output.contains("流式响应空闲超时"), "终态后的空闲超时不得误报为错误: {output}");
        let snap = tel.snapshot();
        assert!(snap.error.is_none(), "不应写入 telemetry.error: {:?}", snap.error);
        assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (14, 6, 20));
    }
}
