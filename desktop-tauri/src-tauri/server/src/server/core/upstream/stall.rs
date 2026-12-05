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
use futures::{Future, Stream, StreamExt};

/// 空闲超时错误文案的前缀（见模块头的「触发后的形状」）
pub const IDLE_TIMEOUT_PREFIX: &str = "流式响应空闲超时";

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
        done: false,
    })
}

struct IdleGuard {
    inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
    idle: Duration,
    /// 到点即触发；每收到一块数据就重置（见模块头）
    sleep: Pin<Box<tokio::time::Sleep>>,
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
            // 收到数据：重置计时器再原样下发（先重置后返回，保证这一块数据
            // 的「处理后空闲」也被计入下一轮）
            Poll::Ready(Some(item)) => {
                let deadline = tokio::time::Instant::now() + self.idle;
                self.sleep.as_mut().reset(deadline);
                Poll::Ready(Some(item))
            }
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

// ─── 首包门（first-frame gate）────────────────────────────────────
//
// 解决的是「响应头已回、正文迟迟不来」这段既有超时都管不到的空窗：
//   - `headers_timeout` 只管到响应头为止 —— 上游 3 秒回 200 头，它就不再计时；
//   - `stream_idle_timeout` 从**第一块数据**开始武装 —— 第一块本身要等多久不管。
//
// 后果是流式请求的 200 早已发给客户端（`chat.rs` 在 `ForwardOutcome::Stream`
// 一拿到就 `sse_response`），之后上游 40 秒才吐第一帧、且吐出来的是空内容，
// 网关只能补错误帧，**无法换号**——200 已发出，换号等于同一请求两个响应。
//
// 所以这道门必须建在「`ForwardOutcome` 返回之前」：先把流 poll 到第一块
// **真实正文**或超时，才允许把 200 发给客户端。超时就当一次账号级失败返回
// `Err`，由既有的换号顺延路径换下一个账号重发。
//
// ── 为什么不能只按「收到任意字节」解禁 ────────────────────────
// 上游会在思考阶段先发 `role:"assistant"` 空帧、或 `\n\n` 换行保活帧。
// 若把这种帧当首包，门就形同虚设（它天天都在几毫秒内到）。判定必须看
// **载荷**：`content` / `reasoning_content` / `tool_calls` / `function_call`
// 任一非空才算。`reasoning_content` 必须算 —— 推理模型整段思考期间只发它。

/// 首包超时错误文案前缀（与 `IDLE_TIMEOUT_PREFIX` 同一手法：
/// `ForwardStream` 据此不加「上游流式传输中断」前缀）
pub const FIRST_FRAME_TIMEOUT_PREFIX: &str = "首包超时";

/// 这一帧（可能含多行 SSE）是否携带**真实正文载荷**。
///
/// 入参是上游原始字节（一个 chunk 可能有多帧）。逐行取 `data:` 解析 JSON，
/// 任一行命中载荷即算。解析不了的行忽略 —— 首包门不能因为一帧畸形数据
/// 就误判超时（畸形帧另有下游的 SSE 解析处理）。
pub fn carries_payload(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("data:") else { continue };
        let rest = rest.trim();
        if rest.is_empty() || rest == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(rest) else { continue };
        if frame_has_payload(&value) {
            return true;
        }
    }
    false
}

/// 单个 SSE JSON 事件是否带正文载荷（判据见模块头）。
fn frame_has_payload(chunk: &serde_json::Value) -> bool {
    // 顶层 error 也算载荷：让下游把错误如实透出，比在首包门里干等好。
    if chunk.get("error").is_some() {
        return true;
    }
    let Some(delta) = chunk
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("delta"))
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };
    let non_empty = |key: &str| {
        delta
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    if non_empty("content") || non_empty("reasoning_content") {
        return true;
    }
    let has_items = |key: &str| {
        delta
            .get(key)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| !items.is_empty())
    };
    has_items("tool_calls") || delta.get("function_call").is_some_and(|value| !value.is_null())
}

/// 给一条上游字节流装首包门；`timeout` 为 `None` 时**原样返回**（零开销，
/// 字节逐字不变）。
///
/// 成功时返回的流已经把首帧缓存在门里，后续消费方拿到的第一个分片就是它，
/// 字节不丢不重。超时返回 `Err(文案)` —— 调用方必须在 `ForwardOutcome`
/// 返回之前用它换号（见模块头）。
pub async fn gate_first_frame(
    inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
    timeout: Option<Duration>,
) -> Result<BoxStream<'static, Result<Bytes, std::io::Error>>, String> {
    match timeout {
        None => Ok(inner),
        Some(timeout) => {
            let mut gate = FirstFrameGate::new(inner, timeout);
            gate.wait_first_payload().await?;
            Ok(Box::pin(gate))
        }
    }
}

/// 首包门：包在流外面，等第一块真实正文或超时。
///
/// 与 `idle_guard` 的区别：那个是**逐帧重置**的空闲守卫（跑在整条流上），
/// 这个是**只等首帧一次**的门（拿到就永久放行，之后完全透传）。
pub struct FirstFrameGate {
    inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
    /// 超时时长
    timeout: Duration,
    sleep: Pin<Box<tokio::time::Sleep>>,
    /// 已见到首帧载荷（此后永不再判定）
    seen: bool,
    /// 已超时（此后不再 poll 上游）
    timed_out: bool,
    /// 首帧之前已收到、需原样下发的字节（不能丢）
    pending: std::collections::VecDeque<Bytes>,
}

impl FirstFrameGate {
    pub fn new(
        inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
        timeout: Duration,
    ) -> Self {
        Self {
            inner,
            timeout,
            sleep: Box::pin(tokio::time::sleep(timeout)),
            seen: false,
            timed_out: false,
            pending: std::collections::VecDeque::new(),
        }
    }

    /// 只 poll 到「首帧载荷到达」或超时，不消费任何字节。
    ///
    /// 必须在 `ForwardOutcome` 返回之前调用 —— 这是整道门能否换号的前提：
    /// 只有此时 200 还没发给客户端，返回 `Err` 才能触发既有的换号顺延。
    ///
    /// 拿到的字节全部留在 `pending` 里，后续 `poll_next` 会先吐它们。
    pub async fn wait_first_payload(&mut self) -> Result<(), String> {
        use futures::StreamExt;
        // 先把 `inner` 换出来：`select!` 的两个分支会同时持有 `inner` 与
        // `self` 的其它字段，直接写 `self.inner.next()` 会被借用检查器判成
        // 同一份 `&mut self` 的两次可变借用。换出来之后 `inner` 是独立局部
        // 变量，`self` 其余字段可自由读写；无论走哪个出口都会放回 `self.inner`。
        let empty: BoxStream<'static, Result<Bytes, std::io::Error>> =
            Box::pin(futures::stream::empty());
        let mut inner = std::mem::replace(&mut self.inner, empty);
        let timeout = self.timeout;
        let deadline = tokio::time::Instant::now() + timeout;
        let result = loop {
            let next_frame = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    break Err(format!(
                        "{FIRST_FRAME_TIMEOUT_PREFIX}({}秒，响应头已到但未收到任何正文)",
                        timeout.as_secs()
                    ));
                }
                item = inner.next() => item,
            };
            match next_frame {
                Some(Ok(bytes)) => {
                    let hit = carries_payload(&bytes);
                    self.pending.push_back(bytes);
                    if hit {
                        break Ok(());
                    }
                }
                Some(Err(error)) => {
                    break Err(format!("{FIRST_FRAME_TIMEOUT_PREFIX}：上游在首帧前断开（{error}）"));
                }
                None => {
                    break Err(format!("{FIRST_FRAME_TIMEOUT_PREFIX}：上游在首帧前结束（空响应）"));
                }
            }
        };
        // 放回（成功时后续 poll_next 还要继续读它；失败时它随 self 一起丢弃）
        self.inner = inner;
        if result.is_err() {
            self.timed_out = true;
        } else {
            self.seen = true;
        }
        result
    }
}

impl Stream for FirstFrameGate {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // 先拆成独立字段借用：`sleep.poll()` 与 `inner.poll_next_unpin()` 若都
        // 走 `self`，借用检查器会判成同一份可变借用的两次使用。
        let this = self.get_mut();
        // 已经缓存的首帧字节优先吐出（不重复判定，也不丢字节）
        if let Some(bytes) = this.pending.pop_front() {
            return Poll::Ready(Some(Ok(bytes)));
        }
        if this.seen {
            // 门已放行：之后纯透传，不再计时
            return this.inner.poll_next_unpin(cx);
        }
        if this.timed_out {
            return Poll::Ready(None);
        }
        // 没走 `wait_first_payload` 的调用点（如未来别的路径直接包门）：
        // 保持原有守卫语义，超时即报错。
        match this.inner.poll_next_unpin(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                let hit = carries_payload(&bytes);
                if hit {
                    this.seen = true;
                }
                Poll::Ready(Some(Ok(bytes)))
            }
            other => {
                if this.seen {
                    return other;
                }
                match this.sleep.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        this.timed_out = true;
                        Poll::Ready(Some(Err(std::io::Error::other(format!(
                            "{FIRST_FRAME_TIMEOUT_PREFIX}({}秒)",
                            this.timeout.as_secs()
                        )))))
                    }
                    Poll::Pending => other,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use serde_json::json;

    fn sse(value: serde_json::Value) -> Bytes {
        Bytes::from(format!("data: {}\n\n", serde_json::to_string(&value).unwrap()))
    }

    /// 空 delta（只有 role）：**不算**首包 —— 上游在思考前常发这一帧
    fn role_only() -> Bytes {
        sse(json!({"choices":[{"delta":{"role":"assistant"},"index":0}]}))
    }

    /// 换行保活帧：**不算**首包
    fn newline_keepalive() -> Bytes {
        sse(json!({"choices":[{"delta":{"content":"\n\n"},"index":0}]}))
    }

    /// 正文帧：算首包
    fn content(text: &str) -> Bytes {
        sse(json!({"choices":[{"delta":{"content":text},"index":0}]}))
    }

    #[test]
    fn payload_detection_ignores_keepalives() {
        assert!(!carries_payload(&role_only()), "纯 role 帧不能算首包");
        assert!(!carries_payload(&newline_keepalive()), "换行保活帧不能算首包");
        assert!(!carries_payload(b"data: [DONE]\n\n"), "[DONE] 不能算首包");
        assert!(!carries_payload(b""), "空字节不能算首包");
        // 畸形 JSON：忽略，不能因为解析失败就误判
        assert!(!carries_payload(b"data: {not json}\n\n"));
    }

    #[test]
    fn payload_detection_accepts_real_content() {
        assert!(carries_payload(&content("你好")), "content 是首包");
        // 推理模型的思考帧必须算 —— 否则整段思考期间会被判超时
        assert!(
            carries_payload(&sse(json!({
                "choices":[{"delta":{"reasoning_content":"在想…"},"index":0}]
            }))),
            "reasoning_content 必须算首包"
        );
        assert!(
            carries_payload(&sse(json!({
                "choices":[{"delta":{"tool_calls":[{"id":"c1"}]},"index":0}]
            }))),
            "tool_calls 必须算首包"
        );
        // 顶层 error：也算（让下游把错误透出，别在门里干等）
        assert!(
            carries_payload(&sse(json!({"error":{"message":"boom"}}))),
            "顶层 error 必须放行"
        );
    }

    #[tokio::test]
    async fn gate_passes_through_once_payload_arrives() {
        let frames: Vec<Result<Bytes, std::io::Error>> =
            vec![Ok(role_only()), Ok(content("hi"))];
        let inner: BoxStream<'static, Result<Bytes, std::io::Error>> =
            Box::pin(futures::stream::iter(frames));
        let mut gate = FirstFrameGate::new(inner, Duration::from_secs(5));

        gate.wait_first_payload().await.expect("首帧应该到达");
        // 两帧都还在（role 帧没被丢），顺序不变
        let a = gate.next().await.unwrap().unwrap();
        let b = gate.next().await.unwrap().unwrap();
        assert!(carries_payload(&b), "第二帧是正文");
        assert!(!carries_payload(&a), "第一帧仍是 role 帧");
    }

    #[tokio::test]
    async fn gate_times_out_when_only_keepalives() {
        // 只有保活帧、没有正文：必须在超时后返回 Err（而不是被保活骗过）
        let frames: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(role_only()),
            Ok(newline_keepalive()),
        ];
        let inner: BoxStream<'static, Result<Bytes, std::io::Error>> =
            Box::pin(futures::stream::iter(frames));
        let mut gate = FirstFrameGate::new(inner, Duration::from_millis(80));

        let err = gate.wait_first_payload().await.expect_err("只有保活帧时必须超时");
        assert!(err.starts_with(FIRST_FRAME_TIMEOUT_PREFIX), "实际: {err}");
    }

    #[tokio::test]
    async fn gate_errors_when_upstream_ends_empty() {
        let inner: BoxStream<'static, Result<Bytes, std::io::Error>> =
            Box::pin(futures::stream::iter(Vec::<Result<Bytes, std::io::Error>>::new()));
        let mut gate = FirstFrameGate::new(inner, Duration::from_secs(5));
        let err = gate.wait_first_payload().await.expect_err("空流必须报错");
        assert!(err.contains("空响应"), "实际: {err}");
    }
}
