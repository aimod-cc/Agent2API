//! 同协议的原生响应，不进入 Chat 帧转换与用量改写链。

mod collect;
mod plugin;
mod responses_start;
mod sniff;
pub(crate) use plugin::receive_plugin;
pub(crate) use responses_start::AdapterCheckFailure;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::http::HeaderMap;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use crate::server::core::protocol::native::{error_frame, rewrite_response_model, WireProtocol};
use crate::server::core::protocol::usage::{token_count, TokenUsage};
use crate::server::errors::GatewayError;

use super::connections::ConnectionGuard;
use super::usage::RequestTelemetry;
use super::{cancellation, stall, InFlightGuard};

pub type ResponseStream = Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>;
const MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;
/// 协议已进入终态但仍等待尾帧（如 Gemini `finishReason` 后的 `usageMetadata`）时的短宽限期。
const TERMINAL_GRACE_DEFAULT: Duration = Duration::from_secs(2);
const MAX_TERMINAL_GRACE_DRAIN: usize = 16;

pub struct NativeResponse {
    pub protocol: WireProtocol,
    pub status: u16,
    pub headers: HeaderMap,
    pub body: NativeBody,
}

pub enum NativeBody {
    Stream(ResponseStream),
    Json(Value),
}

pub fn response_headers(headers: &HeaderMap) -> HeaderMap {
    let mut kept = HeaderMap::new();
    for (name, value) in headers {
        let key = name.as_str();
        if matches!(
            key,
            "request-id" | "x-request-id" | "retry-after" | "openai-processing-ms"
        ) || key.starts_with("anthropic-ratelimit-")
            || key.starts_with("x-ratelimit-")
        {
            kept.append(name.clone(), value.clone());
        }
    }
    kept
}

pub(super) const UNCONFIRMED_START: &str = "responses_start_unconfirmed";

pub(crate) enum StreamStart {
    Immediate,
    CheckResponses,
}

pub(crate) fn is_event_stream_response(headers: &HeaderMap) -> bool {
    header_is_event_stream(headers)
}

pub(crate) struct CheckedResponsesStream {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) source: futures::stream::BoxStream<'static, Result<Bytes, io::Error>>,
}

pub(crate) async fn check_responses_start(
    response: reqwest::Response,
    adapter: &dyn crate::server::core::providers::adapter::ProviderAdapter,
    telemetry: &Arc<RequestTelemetry>,
) -> Result<CheckedResponsesStream, AdapterCheckFailure> {
    let status = response.status().as_u16();
    let headers = response_headers(response.headers());
    let header_reset = super::retry_after::reset_at(response.headers());
    let capture = telemetry.capture();
    let timeouts = crate::server::config::timeout_settings();
    let source = response.bytes_stream().map(|item| {
        item.map_err(|error| {
            io::Error::other(crate::server::core::egress::describe_error_detail(&error))
        })
    });
    let source = stall::idle_guard(
        Box::pin(source),
        Duration::from_millis(timeouts.stream_idle_ms()),
    );
    let source = cancellation::cancellable(source, telemetry.cancel_token());
    let source = responses_start::check_for_adapter(
        source,
        status,
        header_reset,
        Duration::from_millis(timeouts.headers_ms()),
        adapter,
        capture.as_deref(),
    )
    .await?;
    Ok(CheckedResponsesStream {
        status,
        headers,
        source,
    })
}

pub(crate) async fn receive_checked(
    checked: CheckedResponsesStream,
    protocol: WireProtocol,
    requested: &str,
    stream: bool,
    telemetry: Arc<RequestTelemetry>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<NativeResponse, GatewayError> {
    let capture = telemetry.capture();
    if stream {
        let body = NativeBody::Stream(Box::new(NativeStream::new(
            checked.source,
            protocol,
            requested,
            telemetry,
            capture,
            slot.take(),
            connections.handoff(),
        )));
        return Ok(NativeResponse {
            protocol,
            status: checked.status,
            headers: checked.headers,
            body,
        });
    }
    let body_budget = Duration::from_millis(crate::server::config::timeout_settings().body_ms());
    let body_deadline = tokio::time::Instant::now() + body_budget;
    let mut body = tokio::time::timeout_at(
        body_deadline,
        collect_native(checked.source, protocol, &telemetry, capture.as_deref()),
    )
    .await
    .map_err(|_| {
        GatewayError::with_status(502, format!("非流式响应超时({}秒)", body_budget.as_secs()))
    })??;
    rewrite_response_model(protocol, &mut body, requested);
    Ok(NativeResponse {
        protocol,
        status: checked.status,
        headers: checked.headers,
        body: NativeBody::Json(body),
    })
}

fn header_is_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get_all("content-type")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

fn header_is_markup(headers: &HeaderMap) -> bool {
    headers
        .get_all("content-type")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            matches!(
                value
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "text/html"
                    | "application/xhtml+xml"
                    | "text/javascript"
                    | "application/javascript"
                    | "text/ecmascript"
                    | "application/ecmascript"
            )
        })
}

fn describe_content_type(headers: &HeaderMap) -> String {
    let values: Vec<&str> = headers
        .get_all("content-type")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect();
    if values.is_empty() {
        return "(未返回)".to_string();
    }
    let clean: String = values
        .join(", ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(80)
        .collect();
    if clean.is_empty() {
        "(未返回)".to_string()
    } else {
        clean
    }
}

pub(crate) async fn receive(
    response: reqwest::Response,
    protocol: WireProtocol,
    requested: &str,
    stream: bool,
    start: StreamStart,
    telemetry: Arc<RequestTelemetry>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<NativeResponse, GatewayError> {
    telemetry.note_upstream_request_id(response.headers());
    let status = response.status().as_u16();
    let headers = response_headers(response.headers());
    let header_event_stream = header_is_event_stream(response.headers());
    let header_markup = header_is_markup(response.headers());
    let content_type = describe_content_type(response.headers());
    let header_reset = super::retry_after::reset_at(response.headers());
    let capture = telemetry.capture();
    if let Some(capture) = &capture {
        capture.attach_response(status, response.headers());
    }
    let timeouts = crate::server::config::timeout_settings();
    let body_budget = Duration::from_millis(timeouts.body_ms());
    let body_deadline = tokio::time::Instant::now() + body_budget;
    let source = response.bytes_stream().map(|item| {
        item.map_err(|error| {
            io::Error::other(crate::server::core::egress::describe_error_detail(&error))
        })
    });
    let source = stall::idle_guard(
        Box::pin(source),
        Duration::from_millis(timeouts.stream_idle_ms()),
    );
    let source = cancellation::cancellable(source, telemetry.cancel_token());
    let (event_stream, source) = if header_event_stream {
        (true, source)
    } else if header_markup {
        (false, source)
    } else {
        let headers_budget = Duration::from_millis(timeouts.headers_ms());
        let (sniff_deadline, timeout_message) = if stream {
            (
                tokio::time::Instant::now() + headers_budget,
                format!("等待上游原生响应超时({}秒)", headers_budget.as_secs()),
            )
        } else {
            (
                body_deadline,
                format!("非流式响应超时({}秒)", body_budget.as_secs()),
            )
        };
        match sniff::detect_event_stream(source, sniff_deadline, timeout_message).await {
            Ok((detected, replayed)) => {
                if detected {
                    crate::server::logging::verbose(
                        "[Upstream]",
                        &format!(
                            "上游原生响应未声明 text/event-stream（HTTP {status}，Content-Type: {content_type}），已按内容识别为 SSE 流"
                        ),
                    );
                }
                (detected, replayed)
            }
            Err((error, peeked)) => {
                if let Some(capture) = &capture {
                    for chunk in &peeked {
                        capture.push(chunk);
                    }
                }
                return Err(error);
            }
        }
    };
    let check_start = event_stream
        && stream
        && protocol == WireProtocol::Responses
        && matches!(start, StreamStart::CheckResponses);
    let reset_at = check_start.then_some(header_reset).flatten();
    if event_stream && stream {
        // 预读发生在连接与去重槽移交之前。采集真实上游字节只做一次，失败的
        // 前导帧不进入 NativeStream 的首响、用量与整条请求的错误记录。
        let (source, capture) = if check_start {
            let source = if let Some(capture) = capture {
                source.inspect(move |item| {
                    if let Ok(bytes) = item { capture.push(bytes); }
                }).boxed()
            } else { source };
            let budget = Duration::from_millis(timeouts.headers_ms());
            (responses_start::check(source, status, reset_at, budget).await?, None)
        } else { (source, capture) };
        let body = NativeBody::Stream(Box::new(NativeStream::new(
            source,
            protocol,
            requested,
            telemetry,
            capture,
            slot.take(),
            connections.handoff(),
        )));
        return Ok(NativeResponse {
            protocol,
            status,
            headers,
            body,
        });
    }
    if event_stream {
        let mut body = tokio::time::timeout_at(
            body_deadline,
            collect_native(source, protocol, &telemetry, capture.as_deref()),
        )
        .await
        .map_err(|_| {
            GatewayError::with_status(502, format!("非流式响应超时({}秒)", body_budget.as_secs()))
        })??;
        rewrite_response_model(protocol, &mut body, requested);
        return Ok(NativeResponse {
            protocol,
            status,
            headers,
            body: NativeBody::Json(body),
        });
    }
    let read = async {
        let mut source = source;
        let mut bytes = Vec::new();
        while let Some(item) = source.next().await {
            let chunk = item.map_err(stream_error)?;
            if !chunk.is_empty() {
                telemetry.note_first_frame();
            }
            if let Some(capture) = &capture {
                capture.push(&chunk);
            }
            if bytes.len().saturating_add(chunk.len()) > 64 * 1024 * 1024 {
                return Err(GatewayError::with_status(
                    502,
                    "上游原生响应超过 64 MiB，已停止接收",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            let message = format!("上游原生响应为空（HTTP {status}，Content-Type: {content_type}）");
            crate::server::logging::verbose("[Upstream]", &message);
            return Err(GatewayError::with_status(502, message));
        }
        serde_json::from_slice::<Value>(&bytes).map_err(|error| {
            let message = format!(
                "上游原生响应不是有效 JSON（HTTP {status}，Content-Type: {content_type}，{} 字节）：{error}",
                bytes.len()
            );
            crate::server::logging::verbose("[Upstream]", &message);
            GatewayError::with_status(502, message)
        })
    };
    let mut body = tokio::time::timeout_at(body_deadline, read).await.map_err(|_| {
        GatewayError::with_status(502, format!("非流式响应超时({}秒)", body_budget.as_secs()))
    })??;
    let mut observer = Observer::default();
    observer.observe(protocol, &body, &telemetry);
    rewrite_response_model(protocol, &mut body, requested);
    Ok(NativeResponse {
        protocol,
        status,
        headers,
        body: NativeBody::Json(body),
    })
}

async fn collect_native(
    mut source: futures::stream::BoxStream<'static, Result<Bytes, io::Error>>,
    protocol: WireProtocol,
    telemetry: &RequestTelemetry,
    capture: Option<&crate::server::core::debug_traffic::TrafficCapture>,
) -> Result<Value, GatewayError> {
    let mut collector = collect::Collector::new(protocol);
    let mut observer = Observer::default();
    let mut buffer = Vec::new();
    let mut timing = super::stream_timing::StreamTimingTracker::new();
    while let Some(item) = source.next().await {
        let bytes = item.map_err(stream_error)?;
        if !bytes.is_empty() {
            telemetry.note_transport_frame();
            if let Some(at) = timing.feed(&bytes) {
                telemetry.note_first_content(at);
            }
        }
        if let Some(capture) = capture {
            capture.push(&bytes);
        }
        buffer.extend_from_slice(&bytes);
        while let Some(end) = frame_end(&buffer) {
            if end > MAX_EVENT_BYTES {
                return Err(GatewayError::with_status(
                    502,
                    "上游原生事件超过 8 MiB，已停止接收",
                ));
            }
            let frame: Vec<_> = buffer.drain(..end).collect();
            if let Some(event) = event_json(&frame)? {
                observer.observe(protocol, &event, telemetry);
                collector.push(&event, frame.len())?;
                if collector.is_done() {
                    telemetry.commit_stream_timing(timing.finish());
                    return collector.finish();
                }
            }
        }
        if buffer.len() > MAX_EVENT_BYTES {
            return Err(GatewayError::with_status(
                502,
                "上游原生事件超过 8 MiB，已停止接收",
            ));
        }
    }
    telemetry.commit_stream_timing(timing.finish());
    if !buffer.is_empty() {
        return Err(GatewayError::with_status(
            502,
            "上游原生响应在事件完整到达前断开",
        ));
    }
    collector.finish()
}

fn next_frame_end(buffer: &[u8], scan: &mut usize, line_start: &mut usize) -> Option<usize> {
    for index in *scan..buffer.len() {
        if buffer[index] != b'\n' { continue; }
        let line = &buffer[*line_start..index];
        *line_start = index + 1;
        if line.is_empty() || line == b"\r" {
            *scan = index + 1;
            return Some(*scan);
        }
    }
    *scan = buffer.len();
    None
}

fn frame_end(buffer: &[u8]) -> Option<usize> {
    next_frame_end(buffer, &mut 0, &mut 0)
}

fn event_name(bytes: &[u8]) -> &str {
    bytes.split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
            line.strip_prefix(b"event:")
        })
        .last().and_then(|name| std::str::from_utf8(name).ok()).unwrap_or("").trim()
}

fn event_json(bytes: &[u8]) -> Result<Option<Value>, GatewayError> {
    let mut data = Vec::new();
    let mut has_data = false;
    for line in bytes.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
        if let Some(value) = line.strip_prefix(b"data:") {
            if has_data {
                data.push(b'\n');
            }
            has_data = true;
            data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
        }
    }
    if !has_data || data.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let value = serde_json::from_slice::<Value>(&data)
        .map_err(|_| GatewayError::with_status(502, "上游原生事件不是有效 JSON，已停止接收"))?;
    if !value.is_object() {
        return Err(GatewayError::with_status(
            502,
            "上游原生事件必须是 JSON 对象，已停止接收",
        ));
    }
    Ok(Some(value))
}

fn stream_error(error: io::Error) -> GatewayError {
    if error.to_string() == cancellation::MANUAL_TERMINATED {
        cancellation::cancelled_error()
    } else {
        GatewayError::with_status(502, error.to_string())
    }
}

#[derive(Default)]
struct Observer {
    tokens: TokenUsage,
    credit: Option<Value>,
}

impl Observer {
    fn observe(&mut self, protocol: WireProtocol, event: &Value, telemetry: &RequestTelemetry) {
        let usage = match protocol {
            WireProtocol::Anthropic => event
                .pointer("/message/usage")
                .or_else(|| event.get("usage")),
            WireProtocol::Responses => event
                .pointer("/response/usage")
                .or_else(|| event.get("usage")),
            WireProtocol::Chat => event.get("usage"),
            WireProtocol::Gemini => event
                .get("usageMetadata")
                .or_else(|| event.get("usage_metadata"))
                .or_else(|| event.pointer("/response/usageMetadata"))
                .or_else(|| event.pointer("/response/usage_metadata")),
        };
        if let Some(usage) = usage {
            let parsed = if protocol == WireProtocol::Gemini {
                TokenUsage::from_gemini(usage)
            } else {
                TokenUsage::from_chat(usage)
            };
            if let Some(mut next) = parsed {
                if protocol == WireProtocol::Anthropic {
                    next.prompt = token_count(usage.get("input_tokens"));
                    next.total = None;
                }
                self.tokens.absorb(next);
                if let Some(credit) = usage.as_object().and_then(super::usage::credit_from_object) {
                    self.credit = Some(Value::from(credit));
                }
                let mut tokens = self.tokens;
                if protocol == WireProtocol::Anthropic {
                    tokens.prompt = Some(
                        tokens
                            .prompt
                            .unwrap_or(0)
                            .saturating_add(tokens.cache_read.unwrap_or(0))
                            .saturating_add(tokens.cache_creation.unwrap_or(0)),
                    );
                }
                let mut reported = json!({});
                tokens.write_chat(&mut reported);
                if let Some(credit) = &self.credit {
                    reported["credit"] = credit.clone();
                }
                telemetry.report_usage(&reported);
            }
        }
        let error = event
            .get("error")
            .filter(|value| !value.is_null())
            .or_else(|| {
                event
                    .pointer("/response/error")
                    .filter(|value| !value.is_null())
            });
        if let Some(error) = error {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .unwrap_or("上游原生响应返回错误");
            telemetry.note_error(message);
        } else if event.get("type").and_then(Value::as_str) == Some("error") {
            telemetry.note_error(
                event
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("上游流式返回错误"),
            );
        } else if event.get("type").and_then(Value::as_str) == Some("response.failed")
            || event.get("status").and_then(Value::as_str) == Some("failed")
        {
            telemetry.note_error("上游 Responses 请求失败");
        }
    }
}

struct NativeStream {
    source: Option<futures::stream::BoxStream<'static, Result<Bytes, io::Error>>>,
    protocol: WireProtocol,
    requested: String,
    telemetry: Arc<RequestTelemetry>,
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
    observer: Observer,
    buffer: Vec<u8>,
    scan_from: usize,
    line_start: usize,
    pending: VecDeque<Bytes>,
    ended: bool,
    terminal: bool,
    terminal_grace: Duration,
    terminal_grace_sleep: Option<Pin<Box<tokio::time::Sleep>>>,
    terminal_grace_expired: bool,
    terminal_grace_drained: usize,
    sequence: i64,
    saw_message: bool,
    _slot: Option<InFlightGuard>,
    _connection: ConnectionGuard,
}

impl NativeStream {
    pub(super) fn new(
        source: futures::stream::BoxStream<'static, Result<Bytes, io::Error>>,
        protocol: WireProtocol,
        requested: &str,
        telemetry: Arc<RequestTelemetry>,
        capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
        slot: Option<InFlightGuard>,
        connection: ConnectionGuard,
    ) -> Self {
        Self {
            source: Some(source),
            protocol,
            requested: requested.to_string(),
            telemetry,
            capture,
            observer: Observer::default(),
            buffer: Vec::new(),
            scan_from: 0,
            line_start: 0,
            pending: VecDeque::new(),
            ended: false,
            terminal: false,
            terminal_grace: TERMINAL_GRACE_DEFAULT,
            terminal_grace_sleep: None,
            terminal_grace_expired: false,
            terminal_grace_drained: 0,
            sequence: 0,
            saw_message: false,
            _slot: slot,
            _connection: connection,
        }
    }

    #[cfg(test)]
    pub(super) fn with_terminal_grace(mut self, grace: Duration) -> Self {
        self.terminal_grace = grace;
        self
    }

    /// 一次性武装终态短宽限计时器（后续尾帧或心跳注释均不得重置）。
    fn arm_terminal_grace(&mut self) {
        if self.terminal
            && !self.ended
            && !self.terminal_grace_expired
            && self.terminal_grace_sleep.is_none()
        {
            self.terminal_grace_sleep = Some(Box::pin(tokio::time::sleep(self.terminal_grace)));
        }
    }

    /// 终态后按正常完成收口：立即释放上游连接，不记错误、不补错误帧、完整保留已收 Token。
    fn finish_terminal_grace(&mut self) {
        drop(self.source.take());
        self.terminal_grace_sleep = None;
        self.ended = true;
        self.buffer.clear();
    }
    fn frame(&mut self, bytes: Vec<u8>) {
        if self.ended {
            return;
        }
        if bytes.len() > MAX_EVENT_BYTES {
            self.fail(io::Error::other("上游原生事件超过 8 MiB，已停止接收"));
            return;
        }
        let event_name = event_name(&bytes);
        let mut event = match event_json(&bytes) {
            Ok(Some(event)) => event,
            Ok(None) => {
                // Gemini SSE 严格客户端不支持保活注释行（如 `: keepalive`），直接丢弃无 data 帧。
                if self.protocol != WireProtocol::Gemini {
                    self.pending.push_back(Bytes::from(bytes));
                }
                return;
            }
            Err(error) => {
                self.fail(io::Error::other(error.message));
                return;
            }
        };
        if let Some(sequence) = event.get("sequence_number").and_then(Value::as_i64) {
            self.sequence = self.sequence.max(sequence.saturating_add(1));
        }
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(event_name)
            .to_string();
        let has_gemini_error = self.protocol == WireProtocol::Gemini
            && event.get("error").is_some_and(|value| !value.is_null());
        self.saw_message |= match self.protocol {
            WireProtocol::Anthropic => {
                kind == "message_start" && event.get("message").is_some_and(Value::is_object)
            }
            WireProtocol::Responses => event.get("response").is_some_and(Value::is_object),
            WireProtocol::Chat => event.get("choices").is_some_and(Value::is_array),
            WireProtocol::Gemini => {
                event.get("candidates").is_some_and(Value::is_array)
                    || event.get("usageMetadata").is_some_and(Value::is_object)
                    || event.get("usage_metadata").is_some_and(Value::is_object)
            }
        };
        let terminal = match self.protocol {
            WireProtocol::Anthropic => matches!(kind.as_str(), "message_stop" | "error"),
            WireProtocol::Responses => matches!(
                kind.as_str(),
                "response.completed" | "response.failed" | "response.incomplete" | "error"
            ),
            WireProtocol::Chat => kind == "error",
            WireProtocol::Gemini => {
                has_gemini_error
                    || event
                        .pointer("/candidates/0/finishReason")
                        .or_else(|| event.pointer("/candidates/0/finish_reason"))
                        .and_then(Value::as_str)
                        .is_some_and(|reason| !reason.trim().is_empty())
            }
        };
        let is_error_event = kind == "error" || has_gemini_error;
        if terminal && !is_error_event && !self.saw_message {
            self.fail(io::Error::other(
                "上游原生响应没有有效消息，不能仅凭结束标记判定成功",
            ));
            return;
        }
        self.terminal |= terminal;
        // Gemini 的 usageMetadata 可能在带 finishReason 的帧之后的尾帧到达：
        // 不在 finishReason 处提前 ended，武装短宽限期继续读至 EOF 或宽限到期以保留完整用量。
        self.ended |= match self.protocol {
            WireProtocol::Gemini => has_gemini_error,
            WireProtocol::Responses => terminal && kind != "error",
            WireProtocol::Anthropic | WireProtocol::Chat => terminal,
        };
        if self.ended {
            self.terminal_grace_sleep = None;
            drop(self.source.take());
        } else {
            self.arm_terminal_grace();
        }
        self.observer
            .observe(self.protocol, &event, &self.telemetry);
        if let Some(tier) = event
            .pointer("/response/service_tier")
            .or_else(|| event.get("service_tier"))
            .and_then(Value::as_str)
        {
            self.telemetry.record_response_service_tier(tier);
        }
        let prepend_event = terminal
            && event_name.is_empty()
            && !kind.is_empty()
            && self.protocol != WireProtocol::Gemini;
        if !rewrite_response_model(self.protocol, &mut event, &self.requested) {
            if prepend_event {
                let mut framed = format!("event: {kind}\n").into_bytes();
                framed.extend_from_slice(&bytes);
                self.pending.push_back(Bytes::from(framed));
            } else {
                self.pending.push_back(Bytes::from(bytes));
            }
            return;
        }
        let Ok(encoded) = serde_json::to_vec(&event) else {
            self.pending.push_back(Bytes::from(bytes));
            return;
        };
        let mut out = Vec::with_capacity(bytes.len());
        if prepend_event {
            out.extend_from_slice(format!("event: {kind}\n").as_bytes());
        }
        let mut written = false;
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            if line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line).starts_with(b"data:") {
                if !written {
                    out.extend_from_slice(b"data: ");
                    out.extend_from_slice(&encoded);
                    if line.ends_with(b"\r\n") {
                        out.extend_from_slice(b"\r\n");
                    } else if line.ends_with(b"\n") {
                        out.push(b'\n');
                    }
                    written = true;
                }
            } else {
                out.extend_from_slice(line);
            }
        }
        self.pending.push_back(Bytes::from(out));
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), io::Error> {
        self.buffer.extend_from_slice(bytes);
        let mut start = 0;
        let mut frames = Vec::new();
        while let Some(end) = next_frame_end(&self.buffer, &mut self.scan_from, &mut self.line_start) {
            if end - start > MAX_EVENT_BYTES {
                return Err(io::Error::other("上游原生事件超过 8 MiB，已停止接收"));
            }
            frames.push(self.buffer[start..end].to_vec());
            start = end;
        }
        self.scan_from -= start;
        self.line_start -= start;
        if start > 0 {
            self.buffer.drain(..start);
        }
        for frame in frames {
            self.frame(frame);
        }
        if self.buffer.len() > MAX_EVENT_BYTES {
            return Err(io::Error::other("上游原生事件超过 8 MiB，已停止接收"));
        }
        Ok(())
    }

    fn fail(&mut self, error: io::Error) {
        drop(self.source.take());
        self.terminal_grace_sleep = None;
        self.ended = true;
        self.buffer.clear();
        let message = error.to_string();
        self.telemetry.note_error(&message);
        self.pending
            .push_back(error_frame(self.protocol, &message, self.sequence));
    }
}

impl Stream for NativeStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(bytes) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(bytes)));
            }
            if self.ended {
                drop(self.source.take());
                self.terminal_grace_sleep = None;
                return Poll::Ready(None);
            }
            if !self.terminal_grace_expired {
                if let Some(timer) = self.terminal_grace_sleep.as_mut() {
                    if std::future::Future::poll(timer.as_mut(), cx).is_ready() {
                        self.terminal_grace_sleep = None;
                        self.terminal_grace_expired = true;
                    }
                }
            }
            if self.terminal_grace_expired {
                if self.terminal_grace_drained >= MAX_TERMINAL_GRACE_DRAIN {
                    self.finish_terminal_grace();
                    continue;
                }
                self.terminal_grace_drained += 1;
            }
            let next = match self.source.as_mut() {
                Some(source) => source.poll_next_unpin(cx),
                None => Poll::Ready(None),
            };
            match next {
                Poll::Pending => {
                    if self.terminal_grace_expired {
                        self.finish_terminal_grace();
                        continue;
                    }
                    return Poll::Pending;
                }
                Poll::Ready(Some(Ok(bytes))) => {
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    if !bytes.is_empty() {
                        self.telemetry.note_transport_frame();
                    }
                    if let Err(error) = self.feed(&bytes) {
                        self.fail(error);
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    // 已进入终态（如 Gemini 已发完 finishReason）后若内层触发空闲超时，
                    // 按正常完成收口，不追加错误帧、不记错、不清零已收 Token。
                    if self.terminal
                        && error.to_string().starts_with(stall::IDLE_TIMEOUT_PREFIX)
                    {
                        self.finish_terminal_grace();
                        continue;
                    }
                    self.fail(error);
                }
                Poll::Ready(None) => {
                    drop(self.source.take());
                    self.terminal_grace_sleep = None;
                    self.ended = true;
                    let had_trailing = !self.buffer.is_empty();
                    if had_trailing {
                        self.buffer.clear();
                        self.telemetry
                            .note_error("上游原生响应在事件完整到达前断开");
                    }
                    if self.protocol == WireProtocol::Gemini && !had_trailing && self.saw_message {
                        self.terminal = true;
                    }
                    if !self.terminal {
                        self.fail(io::Error::other("上游原生响应在结束事件到达前断开"));
                    }
                }
            }
        }
    }
}
