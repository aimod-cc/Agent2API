//! v2 免费档的单次上游试探编排（P2：模型门 → 整形 → 头 → Bun → 流）。
//!
//! 本模块只做**一次**上游试探，返回结果由调用方决定重试/换桶（P3 的出口层）。
//! 这样切分的原因：429 有四个互斥成因（传输栈 / body / session / 真配额），
//! 归因依赖「本次试探是否换过东西」，单次试探是唯一能判定"这次是谁的错"的
//! 粒度。
//!
//! ── 免费档准入 ───────────────────────────────────────────────
//! 只对 `is_free_model` 命中上游裸 ID 的请求生效；付费模型、Go 面、非
//! chat 协议一律返回 `None`（调用方落回旧链路），本模块**不做**任何跨协议
//! 翻译 —— 免费档只服务 chat/completions。

use std::sync::Arc;

use bytes::Bytes;
use futures::Stream;
use serde_json::Value;

use super::session;
use super::{bun, model, prompt, wire};

/// 429 的两种归类（与出口层共享）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaKind {
    /// 硬 429：Retry-After 缺失或 > 1h —— 该出口当日额度耗尽，允许换 IP。
    HardExhausted,
    /// 阵发 429：Retry-After ≤ 1h —— 软限流，不换 IP（换了也白换）。
    Throttle,
}

/// 按 Retry-After 的形状归类 429（秒数缺失 = 硬）。
///
/// 依据：免费档的真实配额 429 的 Retry-After 指向 UTC0（数小时到一天），
/// 阵发限流的 Retry-After 是分钟级。**换 IP 只对硬 429 有意义**，把软限流
/// 当配额处理会触发无谓的换 IP 风暴。
pub fn classify_429(retry_after: Option<&str>) -> QuotaKind {
    let Some(raw) = retry_after.map(str::trim).filter(|text| !text.is_empty()) else {
        return QuotaKind::HardExhausted;
    };
    match raw.parse::<f64>() {
        Ok(seconds) if seconds > 0.0 && seconds <= 3600.0 => QuotaKind::Throttle,
        Ok(_) => QuotaKind::HardExhausted,
        // HTTP-date 形态按硬处理：解析失败时不冒"该换不换"的风险
        Err(_) => QuotaKind::HardExhausted,
    }
}

/// 一次试探的输入。
pub struct Attempt<'a> {
    /// 客户端请求的模型名（内部别名，归调用方所有）
    pub requested_model: &'a str,
    /// 别名映射后的最终上游裸 ID（调用方已解析）
    pub upstream_model: &'a str,
    /// 请求体（已剥离客户端私有字段；本模块会原地整形）
    pub body: Value,
    /// 账号的 API Key；空 = 匿名 `public`
    pub api_key: &'a str,
    /// 本次试探的出口代理 URL（`http://user:pass@host:port`）；None = 直连
    pub proxy: Option<String>,
    /// 逻辑会话种子（首条 user 消息）；用于粘性与 session 派生
    pub conversation_seed: &'a str,
    /// TTFB 预算（毫秒）
    pub ttfb_ms: u64,
    /// 总预算（毫秒）
    pub timeout_ms: u64,
}

/// 一次试探的成功产物：状态码 + 上游 SSE 字节流 + 改名表。
pub struct AttemptOutcome {
    pub status: u16,
    pub stream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    /// 客户端工具线名 → 原名（响应侧还原）
    pub renames: wire::ToolRenames,
}

/// 试探失败：要么传输失败（status 0），要么非 2xx 状态码。
#[derive(Debug)]
pub struct AttemptFailure {
    /// 0 = 传输失败（Bun 没拿到响应）
    pub status: u16,
    /// 429 时的归类（其它状态码为 None）
    pub quota: Option<QuotaKind>,
    /// Retry-After 原值（排障用）
    pub retry_after: Option<String>,
    pub message: String,
    /// 本次是否消耗了一个出口租约但没成功（供账本）
    pub used_exit: bool,
}

/// 免费档准入：这条请求能否走 v2 车道。
///
/// 条件全部满足才返回 `Some(upstream_model)`：
///   1. 上游裸 ID 通过免费判据（`-free` / `big-pickle`）；
///   2. 请求体是 chat/completions 形态（有 messages 数组）。
pub fn admit(body: &Value, upstream_model: &str) -> Option<String> {
    if !model::is_free_model(upstream_model) {
        return None;
    }
    body.get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())?;
    Some(upstream_model.to_string())
}

/// 发一次试探。
pub async fn attempt(attempt: Attempt<'_>) -> Result<AttemptOutcome, AttemptFailure> {
    let mut body = attempt.body;
    let renames = wire::shape_body(&mut body);
    let version = wire::resolved_client_version();
    let now = session::now_ms();
    let root_session = session::session_id(
        &format!("{}|{}", attempt.conversation_seed, attempt.upstream_model),
        now,
    );
    // 逻辑会话有种子才注入 prompt 与头；空种子（无 user 消息）已被 admit 拒绝，
    // 此处仅当会话派生需要时兜底
    prompt::inject_chat_prompt(
        &mut body,
        attempt.upstream_model,
        chrono::Utc::now(),
    );
    let mut headers: Vec<(String, String)> = vec![(
        "Content-Type".to_string(),
        "application/json".to_string(),
    )];
    wire::apply_v2_headers(
        &mut headers,
        attempt.api_key,
        &root_session,
        None,
        &session::random_project_id(&root_session),
        &version,
    );
    let payload = serde_json::to_vec(&body)
        .map_err(|error| AttemptFailure {
            status: 0,
            quota: None,
            retry_after: None,
            message: format!("请求体序列化失败：{error}"),
            used_exit: false,
        })?;
    let response = bun::send(bun::BunRequest {
        base_url: bun::free_tier_base(),
        path: "/chat/completions",
        headers,
        body: payload,
        proxy: attempt.proxy,
        timeout_ms: attempt.timeout_ms,
        ttfb_ms: attempt.ttfb_ms,
    })
    .await
    .map_err(|message| AttemptFailure {
        status: 0,
        quota: None,
        retry_after: None,
        message,
        used_exit: true,
    })?;
    if !(200..300).contains(&response.status) {
        let quota = (response.status == 429).then(|| classify_429(response.retry_after.as_deref()));
        // 非 2xx 的响应体读前 2KB 作为错误明细（不写日志正文）
        let detail = read_limited(response.stream, 2048).await;
        return Err(AttemptFailure {
            status: response.status,
            quota,
            retry_after: response.retry_after,
            message: summarize_error(&detail),
            used_exit: true,
        });
    }
    Ok(AttemptOutcome {
        status: response.status,
        stream: response.stream,
        renames,
    })
}

/// 读取流的前 `limit` 字节（错误明细用；读完即弃）。
async fn read_limited(
    mut stream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    limit: usize,
) -> Vec<u8> {
    use futures::StreamExt;
    let mut buffer = Vec::new();
    while buffer.len() < limit {
        match stream.next().await {
            Some(Ok(chunk)) => {
                let take = (limit - buffer.len()).min(chunk.len());
                buffer.extend_from_slice(&chunk[..take]);
                if buffer.len() >= limit {
                    break;
                }
            }
            Some(Err(_)) | None => break,
        }
    }
    buffer
}

/// 把错误响应体收敛成一行可读文案（截断、去换行；不含请求内容）。
fn summarize_error(detail: &[u8]) -> String {
    let text = String::from_utf8_lossy(detail);
    let compact: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let compact = compact.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut message: String = compact.chars().take(300).collect();
    if message.is_empty() {
        message = "上游返回错误响应（无正文）".to_string();
    }
    message
}

/// 由桥结果构造转发流（供调用方的 ForwardOutcome 装配）。
pub fn forward_stream(
    outcome: AttemptOutcome,
    renames: Arc<wire::ToolRenames>,
) -> (u16, Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>) {
    // 还原表与流同生命周期：响应侧按它把线名换回客户端原名（P3 接入 SSE 帧级
    // 改写时使用；本期先原样透传，改名表随返回值交给调用方）
    let _ = &renames;
    (outcome.status, outcome.stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn admit_only_free_models_with_messages() {
        let body = json!({"messages":[{"role":"user","content":"hi"}]});
        assert!(admit(&body, "big-pickle").is_some());
        assert!(admit(&body, "deepseek-v4.1-flash-free").is_some());
        assert!(admit(&body, "deepseek-v4.1-flash").is_none());
        let empty = json!({"messages": []});
        assert!(admit(&empty, "big-pickle").is_none());
        let no_messages = json!({});
        assert!(admit(&no_messages, "big-pickle").is_none());
    }

    #[test]
    fn classify_429_by_retry_after_shape() {
        assert_eq!(classify_429(None), QuotaKind::HardExhausted);
        assert_eq!(classify_429(Some("  ")), QuotaKind::HardExhausted);
        assert_eq!(classify_429(Some("30")), QuotaKind::Throttle);
        assert_eq!(classify_429(Some("3600")), QuotaKind::Throttle);
        assert_eq!(classify_429(Some("3601")), QuotaKind::HardExhausted);
        assert_eq!(classify_429(Some("21600")), QuotaKind::HardExhausted);
        assert_eq!(classify_429(Some("Wed, 21 Oct 2026 07:28:00 GMT")), QuotaKind::HardExhausted);
        assert_eq!(classify_429(Some("0")), QuotaKind::HardExhausted);
    }

    #[test]
    fn summarize_error_compacts_and_truncates() {
        let long = format!("line1\nline2\t{}", "x".repeat(1000));
        let message = summarize_error(long.as_bytes());
        assert!(!message.contains('\n'));
        assert!(message.chars().count() <= 300);
        assert!(message.starts_with("line1 line2"));
        assert_eq!(summarize_error(b""), "上游返回错误响应（无正文）");
    }
}
