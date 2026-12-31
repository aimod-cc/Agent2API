//! 「仅错误」调试模式的错误分类、2xx 流响应巡检与同请求去重键。
//!
//! 捕获范围对齐 Issue #1063：
//! - 需要记录：上游明确返回的非重试类错误、4xx 参数/协议/schema/模型类错误、
//!   HTTP 200 流内 error 帧、空流/无有效输出/SSE 解析失败、上游具体业务错误、
//!   多次重试后仍无法归类的错误；
//! - 不需要记录：429 限流、408/超时/连接重置/网络断开、499 用户取消、
//!   可重试的临时 5xx 抖动。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::config::error_policy::ErrorKind;
use crate::server::core::protocol::LINE_TOO_LONG_MESSAGE;
use crate::server::core::upstream::{cancellation, stall};

/// 单条请求最多保留的不同真实错误尝试数（去重后），防止异常循环写爆单行。
pub const MAX_ERROR_ATTEMPTS_PER_REQUEST: usize = 16;

/// 真实错误尝试分类（前后端契约值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCaptureCategory {
    NonRetryableError,
    Upstream4xx,
    StreamError,
    EmptyStream,
    SseParseError,
    BusinessError,
    UnclassifiedAfterRetries,
}

impl ErrorCaptureCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NonRetryableError => "non_retryable_error",
            Self::Upstream4xx => "upstream_4xx",
            Self::StreamError => "stream_error",
            Self::EmptyStream => "empty_stream",
            Self::SseParseError => "sse_parse_error",
            Self::BusinessError => "business_error",
            Self::UnclassifiedAfterRetries => "unclassified_after_retries",
        }
    }
}

/// 单条请求内捕获并去重后的一条真实错误尝试记录。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorAttemptEntry {
    /// 首次命中时的尝试序号（从 1 起）
    pub attempt: u32,
    /// 首次命中时间戳（毫秒）
    pub ts: i64,
    /// 最近一次命中时间戳（毫秒）
    pub last_ts: i64,
    /// 同一请求内同类错误去重后的累计出现次数
    pub occurrences: u32,
    /// 错误分类标识（`ErrorCaptureCategory::as_str`）
    pub category: String,
    /// 错误摘要原因
    pub reason: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub request_headers: Value,
    #[serde(default)]
    pub request_body: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_headers: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body: Option<String>,
    #[serde(skip)]
    pub(super) dedup_key: String,
}

/// 尝试失败时传入错误判定器的上下文。
#[derive(Clone, Copy, Debug, Default)]
pub struct AttemptErrorInput<'a> {
    pub gateway_status: Option<u16>,
    pub error_kind: Option<ErrorKind>,
    pub retryable: bool,
    pub cancelled: bool,
    pub retries_used: usize,
    pub exhausted_retries: bool,
    pub error_code: Option<&'a str>,
    pub reason: &'a str,
    pub account: Option<&'a str>,
}

/// 判断文本/错误码是否属于「499 / 用户主动取消」。
pub fn is_cancel_error(
    response_status: Option<u16>,
    gateway_status: Option<u16>,
    reason: &str,
    error_code: Option<&str>,
) -> bool {
    if response_status == Some(499) || gateway_status == Some(499) {
        return true;
    }
    if error_code.is_some_and(|code| {
        matches!(
            code.trim().to_ascii_lowercase().as_str(),
            "cancelled" | "canceled" | "manual_terminated" | "client_closed" | "request_cancelled"
        )
    }) {
        return true;
    }
    let trimmed = reason.trim();
    trimmed == cancellation::MANUAL_TERMINATED
        || trimmed.contains("手动终止")
        || trimmed.contains("用户取消")
        || trimmed.contains("客户端断开")
        || trimmed.to_ascii_lowercase().contains("client closed")
}

/// 判断文本/错误码是否属于「408 / 超时 / 连接重置 / 网络断开」。
pub fn is_timeout_or_network_error(
    response_status: Option<u16>,
    gateway_status: Option<u16>,
    reason: &str,
    error_code: Option<&str>,
) -> bool {
    if response_status == Some(408) || gateway_status == Some(408) {
        return true;
    }
    let trimmed = reason.trim();
    if trimmed.starts_with(stall::IDLE_TIMEOUT_PREFIX) {
        return true;
    }
    if error_code.is_some_and(|code| {
        matches!(
            code.trim().to_ascii_lowercase().as_str(),
            "timeout" | "upstream_timeout" | "stream_idle_timeout" | "connect_timeout" | "network_error"
        )
    }) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    // 明确属于解析/协议/超长行错误时，不当成网络断开排除。
    if trimmed == LINE_TOO_LONG_MESSAGE
        || lower.contains("parse")
        || trimmed.contains("解析")
        || trimmed.contains("单行超过")
    {
        return false;
    }
    lower.contains("timeout")
        || lower.contains("timed out")
        || trimmed.contains("超时")
        || lower.contains("connection reset")
        || trimmed.contains("连接重置")
        || lower.contains("broken pipe")
        || lower.contains("connection refused")
        || trimmed.contains("连接被拒绝")
        || lower.contains("connection aborted")
        || lower.contains("connection closed")
        || lower.contains("unexpected eof")
        || lower.contains("dns error")
        || lower.contains("failed to lookup address")
        || lower.contains("error sending request")
        || lower.contains("proxy connect")
        || trimmed.contains("网络断开")
        || trimmed.contains("连接断开")
        || trimmed.contains("连接中断")
        || trimmed.contains("上游流式传输中断")
}

/// 判断一次失败尝试是否属于应记录的「真实错误」，并返回对应分类。
pub fn classify_attempt_error(
    response_status: Option<u16>,
    response_headers: Option<&Value>,
    response_body: Option<&str>,
    input: &AttemptErrorInput<'_>,
) -> Option<ErrorCaptureCategory> {
    if input.cancelled
        || is_cancel_error(response_status, input.gateway_status, input.reason, input.error_code)
    {
        return None;
    }
    if response_status == Some(429)
        || input.error_kind == Some(ErrorKind::RateLimit)
        || (input.gateway_status == Some(429) && response_status.is_none_or(|s| s == 429))
    {
        return None;
    }
    if is_timeout_or_network_error(
        response_status,
        input.gateway_status,
        input.reason,
        input.error_code,
    ) {
        return None;
    }

    // 无 HTTP 响应状态码且无响应体：传输层连接/网络失败，不记录。
    if response_status.is_none() && response_body.is_none_or(|body| body.trim().is_empty()) {
        return None;
    }

    // HTTP 2xx 却以错误结束：流内错误帧 / 空流 / SSE 解析失败 / 业务错误。
    if response_status.is_some_and(|status| (200..300).contains(&status)) {
        if let Some((category, _)) =
            inspect_2xx_response_error(response_status, response_headers, response_body, Some(input.reason))
        {
            return Some(category);
        }
        return Some(classify_2xx_reason(input.reason));
    }

    // 4xx（已排除 408 / 429 / 499）：参数、协议、schema、模型与业务类错误。
    if let Some(status) = response_status.filter(|s| (400..500).contains(s)) {
        if matches!(
            status,
            400 | 404 | 405 | 406 | 413 | 414 | 415 | 422
        ) || matches!(
            input.error_kind,
            Some(ErrorKind::BadRequest | ErrorKind::Unsupported)
        ) {
            return Some(ErrorCaptureCategory::Upstream4xx);
        }
        if matches!(
            input.error_kind,
            Some(ErrorKind::Content | ErrorKind::Auth | ErrorKind::Balance | ErrorKind::Quota)
        ) {
            return Some(ErrorCaptureCategory::BusinessError);
        }
        return Some(if input.retryable {
            ErrorCaptureCategory::BusinessError
        } else {
            ErrorCaptureCategory::NonRetryableError
        });
    }

    // 5xx：排除可重试临时抖动；保留明确业务/非重试错误及多次重试后仍无法归类的错误。
    if response_status.is_some_and(|s| (500..600).contains(&s)) {
        if input.error_kind == Some(ErrorKind::Transient) {
            return None;
        }
        if matches!(
            input.error_kind,
            Some(
                ErrorKind::BadRequest
                    | ErrorKind::Content
                    | ErrorKind::Unsupported
                    | ErrorKind::Auth
                    | ErrorKind::Balance
                    | ErrorKind::Quota
            )
        ) {
            return Some(ErrorCaptureCategory::BusinessError);
        }
        if input.retryable && !input.exhausted_retries {
            return None;
        }
        if matches!(input.error_kind, None | Some(ErrorKind::Unknown)) {
            if input.exhausted_retries && input.retries_used > 0 {
                return Some(ErrorCaptureCategory::UnclassifiedAfterRetries);
            }
            if !input.retryable && has_structured_business_error(response_body) {
                return Some(ErrorCaptureCategory::BusinessError);
            }
            return None;
        }
        return (!input.retryable).then_some(ErrorCaptureCategory::NonRetryableError);
    }

    // 其余已带响应体但缺少状态码的情况（如 ACP/流式协议错误）。
    if input.exhausted_retries
        && input.retries_used > 0
        && matches!(input.error_kind, None | Some(ErrorKind::Unknown))
    {
        return Some(ErrorCaptureCategory::UnclassifiedAfterRetries);
    }
    if !input.retryable
        && matches!(
            input.error_kind,
            Some(
                ErrorKind::BadRequest
                    | ErrorKind::Content
                    | ErrorKind::Unsupported
                    | ErrorKind::Auth
                    | ErrorKind::Balance
                    | ErrorKind::Quota
            )
        )
    {
        return Some(ErrorCaptureCategory::NonRetryableError);
    }
    None
}

fn classify_2xx_reason(reason: &str) -> ErrorCaptureCategory {
    let lower = reason.to_ascii_lowercase();
    if reason == LINE_TOO_LONG_MESSAGE
        || lower.contains("parse")
        || lower.contains("invalid json")
        || lower.contains("malformed")
        || reason.contains("解析")
        || reason.contains("格式")
        || reason.contains("非 SSE")
        || reason.contains("html")
    {
        return ErrorCaptureCategory::SseParseError;
    }
    if lower.contains("empty")
        || reason.contains("空流")
        || reason.contains("空响应")
        || reason.contains("无有效输出")
        || reason.contains("没有返回")
    {
        return ErrorCaptureCategory::EmptyStream;
    }
    if lower.contains("stream")
        || lower.contains("event")
        || reason.contains("流内")
        || reason.contains("流式")
        || reason.contains("拒答")
    {
        return ErrorCaptureCategory::StreamError;
    }
    ErrorCaptureCategory::BusinessError
}

fn header_content_type(headers: Option<&Value>) -> Option<String> {
    let object = headers?.as_object()?;
    object.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case("content-type")
            .then(|| value.as_str().map(|s| s.to_ascii_lowercase()))
            .flatten()
    })
}

fn is_binary_content_type(ct: Option<&str>) -> bool {
    let Some(ct) = ct else { return false };
    let mime = ct.split(';').next().unwrap_or("").trim();
    mime.starts_with("audio/")
        || mime.starts_with("image/")
        || mime.starts_with("video/")
        || mime == "application/octet-stream"
}

fn extract_json_error_message(value: &Value) -> Option<String> {
    if let Some(error) = value.get("error").filter(|v| !v.is_null()) {
        if let Some(msg) = error
            .as_str()
            .or_else(|| error.get("message").and_then(Value::as_str))
            .or_else(|| error.get("msg").and_then(Value::as_str))
            .or_else(|| error.get("detail").and_then(Value::as_str))
            .or_else(|| error.get("type").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(msg.to_string());
        }
        return Some("上游返回错误对象".to_string());
    }
    if let Some(kind) = value.get("type").and_then(Value::as_str) {
        if matches!(kind, "error" | "response.failed" | "failed") {
            let msg = value
                .pointer("/response/error/message")
                .or_else(|| value.pointer("/error/message"))
                .or_else(|| value.get("message"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("上游流内返回错误事件");
            return Some(msg.to_string());
        }
    }
    if let Some(error) = value.pointer("/response/error").filter(|v| !v.is_null()) {
        let msg = error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("上游响应包内返回错误");
        return Some(msg.to_string());
    }
    None
}

fn has_structured_business_error(body: Option<&str>) -> bool {
    let Some(trimmed) = body.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return false;
    };
    if extract_json_error_message(&parsed).is_some() {
        return true;
    }
    parsed
        .get("code")
        .is_some_and(|code| !matches!(code.as_i64(), Some(0)) && !matches!(code.as_str(), Some("") | Some("0") | Some("ok") | Some("OK")))
        && parsed
            .get("message")
            .or_else(|| parsed.get("msg"))
            .and_then(Value::as_str)
            .is_some_and(|msg| !msg.trim().is_empty())
}

/// 判断上游协议是否属于非标准 4 协议（标准：`chat_completions` / `responses` / `anthropic` / `gemini`）。
///
/// 覆盖 `proprietary`、`acp`、`systemone`、`claude_cli`、`ai_sdk_ndjson`、`chatglm_snapshot` 等自定义/私有协议。
pub fn is_non_standard_upstream_protocol(protocol: Option<&str>) -> bool {
    let Some(raw) = protocol.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let normalized = crate::server::core::upstream::usage::normalize_protocol(raw);
    !normalized.is_empty()
        && !matches!(
            normalized.as_str(),
            "chat_completions" | "responses" | "anthropic" | "gemini"
        )
}

fn sse_event_has_valid_output(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if let Some(choices) = obj.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(delta) = choice.get("delta") {
                let has_text = delta
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                    || delta
                        .get("reasoning_content")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    || delta
                        .get("reasoning")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                let has_tool = delta
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty())
                    || delta.get("function_call").is_some_and(|fc| {
                        fc.get("name").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                            || fc.get("arguments").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                    });
                if has_text || has_tool {
                    return true;
                }
            }
            if choice.get("message").is_some() {
                return true;
            }
            if choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            {
                return true;
            }
        }
    }
    if obj.get("candidates").and_then(Value::as_array).is_some_and(|arr| !arr.is_empty())
        || obj.get("response").and_then(|v| v.get("candidates")).and_then(Value::as_array).is_some_and(|arr| !arr.is_empty())
        || obj.get("output").and_then(Value::as_array).is_some_and(|arr| !arr.is_empty())
        || obj.get("delta").is_some_and(|v| !v.is_null())
        || obj.get("content").is_some_and(|v| !v.is_null())
        || obj.get("content_block").is_some_and(|v| !v.is_null())
        || obj.get("text").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        || obj.get("thought").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        || obj.get("toolCall").is_some()
        || obj.get("tool_calls").and_then(Value::as_array).is_some_and(|arr| !arr.is_empty())
    {
        return true;
    }
    if let Some(message) = obj.get("message").and_then(Value::as_object) {
        let has_text = message
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || message
                .get("reasoningContent")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            || message
                .get("reasoning_content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        let has_content_item = message
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                        || item
                            .get("reasoningContent")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                        || item
                            .get("reasoning_content")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                        || (matches!(
                            item.get("type").and_then(Value::as_str),
                            Some("tool_use" | "tool_call")
                        ) && (item
                            .get("toolName")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                            || item
                                .get("name")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())))
                        || item
                            .get("tool_calls")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| !arr.is_empty())
                })
            });
        let has_tool_calls = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        if has_text || has_content_item || has_tool_calls {
            return true;
        }
    }
    if let Some(kind) = obj.get("type").and_then(Value::as_str) {
        if matches!(
            kind,
            "response.completed"
                | "response.output_text.delta"
                | "response.output_item.added"
                | "response.output_item.done"
                | "response.reasoning_summary_text.delta"
                | "content_block_delta"
                | "content_block_start"
                | "message_stop"
                | "text"
                | "thought"
                | "tool_call"
                | "done"
        ) {
            return true;
        }
    }
    false
}

/// 巡检 HTTP 2xx 响应体与流错误信息，识别：
/// - HTTP 200 流内 error 帧
/// - 空流 / 无有效输出
/// - SSE / JSON 解析失败
/// - HTTP 200 JSON 业务错误
///
/// 正常完成的 2xx 响应返回 `None`。
pub fn inspect_2xx_response_error(
    response_status: Option<u16>,
    response_headers: Option<&Value>,
    response_body: Option<&str>,
    stream_error: Option<&str>,
) -> Option<(ErrorCaptureCategory, String)> {
    inspect_2xx_response_error_with_context(
        response_status,
        response_headers,
        response_body,
        stream_error,
        None,
        false,
    )
}

/// 带上游协议与下游有效产出上下文的 HTTP 2xx 响应巡检。
///
/// 仅在存在合法数据帧、无解析失败、无 error 事件且无流错误信息时，
/// 对非标准私有协议或已向下游产出有效内容的响应豁免 `empty_stream` 误报。
pub fn inspect_2xx_response_error_with_context(
    response_status: Option<u16>,
    response_headers: Option<&Value>,
    response_body: Option<&str>,
    stream_error: Option<&str>,
    upstream_protocol: Option<&str>,
    downstream_has_output: bool,
) -> Option<(ErrorCaptureCategory, String)> {
    let active_stream_error = stream_error.filter(|s| !s.trim().is_empty());
    let non_standard_protocol = is_non_standard_upstream_protocol(upstream_protocol);
    let status = response_status?;
    if !(200..300).contains(&status) || status == 204 {
        return None;
    }
    if let Some(msg) = stream_error {
        if is_cancel_error(Some(status), None, msg, None)
            || is_timeout_or_network_error(Some(status), None, msg, None)
        {
            return None;
        }
    }
    let ct = header_content_type(response_headers);
    if is_binary_content_type(ct.as_deref()) {
        return stream_error.map(|msg| (classify_2xx_reason(msg), msg.to_string()));
    }

    let raw = response_body.unwrap_or("");
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some((
            ErrorCaptureCategory::EmptyStream,
            stream_error
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("HTTP 200 返回空流或无有效输出")
                .to_string(),
        ));
    }

    let looks_sse = ct.as_deref().is_some_and(|s| s.contains("text/event-stream"))
        || trimmed
            .lines()
            .take(12)
            .any(|line| {
                let l = line.trim_start();
                l.starts_with("data:") || l.starts_with("event:")
            });

    if looks_sse {
        let mut saw_valid_output = false;
        let mut saw_error_event = false;
        let mut parse_failures = 0usize;
        let mut saw_data_payload = false;

        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(ev) = line.strip_prefix("event:") {
                let ev_name = ev.trim().to_ascii_lowercase();
                if matches!(ev_name.as_str(), "error" | "response.failed" | "failed") {
                    saw_error_event = true;
                }
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let payload = data.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            saw_data_payload = true;
            match serde_json::from_str::<Value>(payload) {
                Ok(parsed) => {
                    if let Some(msg) = extract_json_error_message(&parsed) {
                        return Some((ErrorCaptureCategory::StreamError, msg));
                    }
                    if sse_event_has_valid_output(&parsed) {
                        saw_valid_output = true;
                    }
                }
                Err(_) => {
                    parse_failures += 1;
                }
            }
        }
        if saw_error_event {
            return Some((
                ErrorCaptureCategory::StreamError,
                stream_error
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("HTTP 200 流内返回 error 事件")
                    .to_string(),
            ));
        }
        if parse_failures > 0 && !saw_valid_output {
            return Some((
                ErrorCaptureCategory::SseParseError,
                stream_error
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("SSE 响应帧 JSON 解析失败")
                    .to_string(),
            ));
        }
        if !saw_valid_output {
            if saw_data_payload
                && parse_failures == 0
                && !saw_error_event
                && active_stream_error.is_none()
                && (downstream_has_output || non_standard_protocol)
            {
                return None;
            }
            let reason = if !saw_data_payload {
                "HTTP 200 SSE 空流（无有效数据帧）"
            } else {
                "HTTP 200 SSE 流无有效输出"
            };
            return Some((
                ErrorCaptureCategory::EmptyStream,
                stream_error
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(reason)
                    .to_string(),
            ));
        }
        if let Some(msg) = stream_error.filter(|s| !s.trim().is_empty()) {
            return Some((classify_2xx_reason(msg), msg.to_string()));
        }
        return None;
    }

    // NDJSON 流（如 Command Code / ACP 调试记录）
    let looks_ndjson = ct.as_deref().is_some_and(|s| s.contains("ndjson"))
        || (trimmed.contains('\n') && trimmed.starts_with('{') && serde_json::from_str::<Value>(trimmed).is_err());
    if looks_ndjson {
        let mut saw_valid = false;
        let mut saw_json_frame = false;
        let mut parse_failures = 0usize;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(line) {
                Ok(parsed) => {
                    saw_json_frame = true;
                    if let Some(msg) = extract_json_error_message(&parsed) {
                        return Some((ErrorCaptureCategory::StreamError, msg));
                    }
                    if sse_event_has_valid_output(&parsed) || parsed.is_object() {
                        saw_valid = true;
                    }
                }
                Err(_) => parse_failures += 1,
            }
        }
        if parse_failures > 0 && !saw_valid {
            return Some((
                ErrorCaptureCategory::SseParseError,
                stream_error
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("流式响应解析失败")
                    .to_string(),
            ));
        }
        if !saw_valid {
            if saw_json_frame
                && parse_failures == 0
                && active_stream_error.is_none()
                && (downstream_has_output || non_standard_protocol)
            {
                return None;
            }
            return Some((
                ErrorCaptureCategory::EmptyStream,
                stream_error
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("HTTP 200 返回空流")
                    .to_string(),
            ));
        }
        if let Some(msg) = stream_error.filter(|s| !s.trim().is_empty()) {
            return Some((classify_2xx_reason(msg), msg.to_string()));
        }
        return None;
    }

    // HTML / 标记页冒充 200 响应
    if trimmed.starts_with('<')
        || ct
            .as_deref()
            .is_some_and(|s| s.contains("text/html") || s.contains("javascript"))
    {
        return Some((
            ErrorCaptureCategory::SseParseError,
            stream_error
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("HTTP 200 返回非预期 HTML/脚本响应")
                .to_string(),
        ));
    }

    // 非流式 JSON 响应
    match serde_json::from_str::<Value>(trimmed) {
        Ok(parsed) => {
            if let Some(msg) = extract_json_error_message(&parsed) {
                return Some((ErrorCaptureCategory::BusinessError, msg));
            }
            if let Some(msg) = stream_error.filter(|s| !s.trim().is_empty()) {
                return Some((classify_2xx_reason(msg), msg.to_string()));
            }
            None
        }
        Err(_) => {
            if ct.as_deref().is_some_and(|s| s.contains("json")) || stream_error.is_some() {
                return Some((
                    ErrorCaptureCategory::SseParseError,
                    stream_error
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("HTTP 200 JSON 响应解析失败")
                        .to_string(),
                ));
            }
            None
        }
    }
}

/// 生成同一请求内的错误去重键：相同 `(分类, 提供商, 状态码, 归一化错误摘要)` 归并计数。
pub fn dedup_key(
    category: ErrorCaptureCategory,
    provider: &str,
    status: Option<u16>,
    reason: &str,
) -> String {
    let norm_reason: String = reason
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(180)
        .collect();
    format!(
        "{}|{}|{}|{}",
        category.as_str(),
        provider.trim().to_ascii_lowercase(),
        status.map(|s| s.to_string()).unwrap_or_default(),
        norm_reason
    )
}
