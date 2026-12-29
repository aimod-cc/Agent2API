//! 上游流空闲保护：逐分片的无数据计时（对应 OmniProxy 的 `stallGuard`）。
//!
//! ── 为什么需要它（而不是只靠传输层超时）────────────────────────
//! 传输层的 `read_timeout` 是**后备**（取「等待响应头」与「流空闲」的大者，
//! 见 `core::egress`）—— 它必须取大者才不会成为某个旋钮的隐藏天花板，
//! 于是当「等待响应头」调得比「流空闲」大时，真正判定空闲超时的就是这里。
//!
//! 语义与设置页「流式响应空闲超时」逐字对应：相邻两块数据之间超过设定值
//! 没有新数据即判定连接僵死。**收到新数据即重置计时器**，并且计时器在流
//! 启动时就已武装 —— 「上游接受了请求但迟迟不吐第一个字节」同样被覆盖
//! （等响应头超时只管到响应头为止，它后面还有第一块数据）。
//!
//! ── 触发后的形状 ─────────────────────────────────────────────
//! 产出一个 `io::Error` 错误项并结束。两个消费方各自按既有语义收尾：
//! `ForwardStream` 补「错误帧 + [DONE]」（客户端已收到 200 与部分内容），
//! 聚合器折成 502。文案以 [`IDLE_TIMEOUT_PREFIX`] 开头，`ForwardStream`
//! 据此不加「上游流式传输中断」前缀 —— 它不是中断，是保护性判定（与手动终止
//! `cancellation::MANUAL_TERMINATED` 同一处理）。

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures::stream::BoxStream;
use futures::{Future, Stream};

/// 空闲超时错误文案的前缀（见模块头的「触发后的形状」）
pub const IDLE_TIMEOUT_PREFIX: &str = "流式响应空闲超时";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LineState {
    /// 行首：尚未见到本行任何字节
    #[default]
    LineStart,
    /// 行首至今仅见到空格/制表符（纯空白行或带缩进的内容行）
    LeadingSpace,
    /// 以 `:` 开头的 SSE 注释行（直到行尾均不视为有效活动）
    Comment,
    /// 非注释内容行（如 `data:`、`event:`、原始 JSON 等）
    Content,
}

/// 轻量、零分配的 SSE 有效载荷扫描状态机。
///
/// 用于区分真正的流式数据与空分片、纯空白行以及 `: keepalive` 等 SSE 心跳注释行，
/// 防止上游仅发保活注释无限续命空闲超时。跨 TCP 分片切开的注释行或内容行会自动
/// 沿用上一分片的行状态。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SseActivityScanner {
    state: LineState,
}

impl SseActivityScanner {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 喂入一段原始字节分片；仅当其中包含非注释、非纯空白行的有效载荷字节时返回 `true`。
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> bool {
        let mut active = false;
        for &byte in bytes {
            match self.state {
                LineState::LineStart => match byte {
                    b'\r' | b'\n' => {}
                    b' ' | b'\t' => self.state = LineState::LeadingSpace,
                    b':' => self.state = LineState::Comment,
                    _ => {
                        self.state = LineState::Content;
                        active = true;
                    }
                },
                LineState::LeadingSpace => match byte {
                    b'\r' | b'\n' => self.state = LineState::LineStart,
                    b' ' | b'\t' => {}
                    _ => {
                        self.state = LineState::Content;
                        active = true;
                    }
                },
                LineState::Comment => {
                    if byte == b'\r' || byte == b'\n' {
                        self.state = LineState::LineStart;
                    }
                }
                LineState::Content => {
                    if byte == b'\r' || byte == b'\n' {
                        self.state = LineState::LineStart;
                    } else {
                        active = true;
                    }
                }
            }
        }
        active
    }
}

/// 给一条上游字节流装上空闲守卫（`idle` 取设置页「流式响应空闲超时」）。
///
/// 入参 / 出参都是 `BoxStream<Result<Bytes, io::Error>>`：两个调用点
/// （`ForwardStream::new` 与自定义家的翻译流）都已在构造时把 reqwest 错误
/// 描述成文案折进 `io::Error`（见各自的说明），这里只管计时。
pub fn idle_guard(
    inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
    idle: Duration,
) -> BoxStream<'static, Result<Bytes, std::io::Error>> {
    Box::pin(IdleGuard {
        inner,
        idle,
        sleep: Box::pin(tokio::time::sleep(idle)),
        scanner: SseActivityScanner::new(),
        done: false,
    })
}

struct IdleGuard {
    inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
    idle: Duration,
    /// 到点即触发；仅收到有效载荷数据时才重置（纯心跳注释与空分片不续命）
    sleep: Pin<Box<tokio::time::Sleep>>,
    scanner: SseActivityScanner,
    /// 已收尾（超时触发或上游结束）—— 之后的 poll 一律返回 None
    done: bool,
}

impl Stream for IdleGuard {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        match self.inner.as_mut().poll_next(cx) {
            // 收到字节分片：仅当包含有效载荷时重置计时器；纯心跳注释与空分片原样透传
            // 但不续命，若此时计时器已到期则立刻判定空闲超时（避免高频心跳洪泛饿死超时）。
            Poll::Ready(Some(Ok(bytes))) => {
                if self.scanner.feed(&bytes) {
                    let deadline = tokio::time::Instant::now() + self.idle;
                    self.sleep.as_mut().reset(deadline);
                    Poll::Ready(Some(Ok(bytes)))
                } else if self.sleep.as_mut().poll(cx).is_ready() {
                    self.done = true;
                    Poll::Ready(Some(Err(std::io::Error::other(format!(
                        "{IDLE_TIMEOUT_PREFIX}({}秒)",
                        self.idle.as_secs()
                    )))))
                } else {
                    Poll::Ready(Some(Ok(bytes)))
                }
            }
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error))),
            Poll::Ready(None) => {
                self.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => match self.sleep.as_mut().poll(cx) {
                // 上游静默超过 idle：报错并收尾（只触发一次）
                Poll::Ready(()) => {
                    self.done = true;
                    Poll::Ready(Some(Err(std::io::Error::other(format!(
                        "{IDLE_TIMEOUT_PREFIX}({}秒)",
                        self.idle.as_secs()
                    )))))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    #[test]
    fn sse_activity_scanner_ignores_empty_blank_and_split_comment_lines() {
        let mut scanner = SseActivityScanner::new();
        assert!(!scanner.feed(b""), "空分片不算有效活动");
        assert!(!scanner.feed(b"\n"), "单换行不算有效活动");
        assert!(!scanner.feed(b"\r\n\r\n"), "CRLF 空行不算有效活动");
        assert!(!scanner.feed(b"   \t  \n"), "仅空格制表符的行不算有效活动");
        assert!(!scanner.feed(b"   "), "半截纯空白行不算有效活动");
        assert!(!scanner.feed(b"\n"), "纯空白行闭合不算有效活动");
        assert!(!scanner.feed(b": keepalive\n\n"), "完整 SSE 注释行不算有效活动");
        assert!(!scanner.feed(b": keep"), "跨分片注释前半不算有效活动");
        assert!(!scanner.feed(b"alive"), "跨分片注释中段不算有效活动");
        assert!(!scanner.feed(b"\n\n"), "跨分片注释后半不算有效活动");
        assert!(!scanner.feed(b":"), "仅冒号行首不算有效活动");
        assert!(!scanner.feed(b" ping\r"), "CR 结束注释不算有效活动");
        assert!(!scanner.feed(b"\n"), "LF 续接不算有效活动");
    }

    #[test]
    fn sse_activity_scanner_detects_payload_and_split_content_lines() {
        let mut scanner = SseActivityScanner::new();
        assert!(scanner.feed(b"data: {\"id\":\"1\"}\n\n"));
        assert!(scanner.feed(b"event: message_delta\n"));
        assert!(scanner.feed(b"{\"choices\":[]}"));
        assert!(!scanner.feed(b"\n\n"));

        // 跨 TCP 分片切开的正常 data 行：续接分片（哪怕仅含空格或冒号）均属内容行
        assert!(scanner.feed(b"data: {\"delta\":{\"content\":\"hel"));
        assert!(scanner.feed(b"   "));
        assert!(scanner.feed(b": keepalive"));
        assert!(scanner.feed(b"lo\"}}\n\n"));
        // 换行之后重新回到行首，紧随的注释行不再算有效活动
        assert!(!scanner.feed(b": keepalive\n\n"));

        // 同一分片内既有心跳注释又有真实载荷：整体视为有效活动
        assert!(scanner.feed(b": keepalive\n\ndata: {\"ok\":true}\n\n"));
    }

    #[tokio::test]
    async fn idle_guard_times_out_despite_continuous_keepalive_and_empty_chunks() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let sender = tokio::spawn(async move {
            let chunks: &[&[u8]] = &[b": keep", b"alive\n\n", b"", b"  \r\n", b": ping\n\n"];
            for idx in 0..30 {
                if tx.send(Ok(Bytes::from_static(chunks[idx % chunks.len()]))).is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(12)).await;
            }
        });
        let inner = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut guarded = idle_guard(Box::pin(inner), Duration::from_millis(60));
        let mut error_seen = None;
        let deadline = tokio::time::timeout(Duration::from_millis(600), async {
            while let Some(item) = guarded.next().await {
                if let Err(err) = item {
                    error_seen = Some(err.to_string());
                    break;
                }
            }
        })
        .await;
        sender.abort();
        assert!(deadline.is_ok(), "持续心跳不应无限续命空闲超时");
        let err = error_seen.expect("应触发空闲超时错误");
        assert!(
            err.starts_with(IDLE_TIMEOUT_PREFIX),
            "错误信息应带空闲超时前缀: {err}"
        );
    }

    #[tokio::test]
    async fn idle_guard_resets_timer_on_split_data_chunks() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let sender = tokio::spawn(async move {
            let chunks: &[&[u8]] = &[
                b"data: {\"choices\":[{\"delta\":{\"content\":\"part1",
                b" part2",
                b" part3\"}}]}\n\n",
                b"data: [DONE]\n\n",
            ];
            for chunk in chunks {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if tx.send(Ok(Bytes::from_static(chunk))).is_err() {
                    break;
                }
            }
        });
        let inner = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut guarded = idle_guard(Box::pin(inner), Duration::from_millis(70));
        let mut collected = Vec::new();
        while let Some(item) = guarded.next().await {
            let bytes = item.expect("跨分片有效数据应正常重置空闲计时器，不应误判超时");
            collected.extend_from_slice(&bytes);
        }
        let _ = sender.await;
        let text = String::from_utf8_lossy(&collected);
        assert!(text.contains("part1 part2 part3"), "应完整透传跨分片数据: {text}");
        assert!(text.contains("data: [DONE]"), "应透传终结帧: {text}");
    }
}
