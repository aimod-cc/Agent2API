use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use futures::{Stream, StreamExt};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

use std::sync::Arc;
use crate::server::core::key_usage::KeyUsageLease;
use crate::server::core::runtime_capacity::{self as capacity, AcquireError, Class, MemoryBudget, Ticket};
use crate::server::errors::GatewayError;
use crate::server::logging;
use crate::server::ServerState;

struct Admitted<S> {
    inner: S,
    cutoff: Pin<Box<WaitForCancellationFutureOwned>>,
    _ticket: Ticket,
    _memory: MemoryBudget,
    // 排在 inner 之后：确保流式收尾（RecordingStream::Drop）先落账，再释放并发占额。
    _usage_lease: Option<Arc<KeyUsageLease>>,
}

/// WebSocket 单轮对话的容量与 Key 用量租约守卫。
///
/// 调用方必须保证响应流（含 `RecordingStream`）在它之前 Drop，使请求落账先于
/// 租约与并发名额释放，语义与 HTTP 入口的 `Admitted` 保持一致。
pub struct TurnAdmission {
    _ticket: Ticket,
    _memory: MemoryBudget,
    _usage_lease: Option<Arc<KeyUsageLease>>,
}

/// 为长连接内的单轮对话执行与 HTTP `/v1/responses` 等价的并发排队与内存预算准入。
pub async fn admit_request_turn(
    path: &str,
    caller: &str,
    body_bytes: usize,
    cancel: &CancellationToken,
    usage_lease: Option<Arc<KeyUsageLease>>,
) -> Result<TurnAdmission, GatewayError> {
    let limits = capacity::limits();
    let estimated = body_bytes.max(64 * 1024);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(limits.queue_wait_seconds);
    let ticket = match capacity::acquire_detailed(
        Class::Request,
        "",
        caller,
        estimated,
        deadline,
        cancel,
    )
    .await
    {
        Ok(ticket) => ticket,
        Err(AcquireError::Cancelled) => {
            return Err(GatewayError::with_status(499, "容量等待已取消"));
        }
        Err(AcquireError::Rejected(rejection)) => {
            logging::log_with_level(
                "[Server]",
                &format!(
                    "⚠️ 网关容量拦截 (503 gateway_busy): 路径={path} 调用方={caller} {}",
                    rejection.describe(),
                ),
                "warn",
            );
            return Err(
                GatewayError::with_status(503, rejection.message())
                    .with_code("gateway_busy")
                    .with_reason(rejection.reason.code())
                    .with_retry_after_seconds(rejection.retry_after_seconds()),
            );
        }
    };
    let memory = MemoryBudget::new();
    let reserved = body_bytes.saturating_mul(4);
    if reserved > 0 {
        if let Err(error) = memory.grow(reserved) {
            return Err(
                GatewayError::with_status(503, error.message).with_code("gateway_busy"),
            );
        }
    }
    Ok(TurnAdmission {
        _ticket: ticket,
        _memory: memory,
        _usage_lease: usage_lease,
    })
}

impl<S: Stream + Unpin> Stream for Admitted<S> {
    type Item = S::Item;
    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.cutoff.as_mut().poll(context).is_ready() {
            return Poll::Ready(None);
        }
        Pin::new(&mut self.inner).poll_next(context)
    }
}

pub async fn admit(State(state): State<ServerState>, mut request: Request, next: Next) -> Response {
    // `GET /v1/responses` 是 WebSocket 握手（101 Switching Protocols）或 426 探针：
    // 一方面不能用 `Body::from_stream` 改写 101 升级响应体，另一方面握手本身不代表
    // 单次对话推理 —— 真正的连接数占位与逐轮并发/内存准入由 `responses_ws` 执行。
    if request.method() == axum::http::Method::GET && request.uri().path() == "/v1/responses" {
        return next.run(request).await;
    }
    let req_path = request.uri().path();
    let is_gemini_request = *request.method() == axum::http::Method::POST
        && req_path.starts_with("/v1beta/models/")
        && (req_path.ends_with(":generateContent")
            || req_path.ends_with(":streamGenerateContent")
            || req_path.ends_with(":countTokens")
            || req_path.ends_with("%3AgenerateContent")
            || req_path.ends_with("%3agenerateContent")
            || req_path.ends_with("%3AstreamGenerateContent")
            || req_path.ends_with("%3astreamGenerateContent")
            || req_path.ends_with("%3AcountTokens")
            || req_path.ends_with("%3acountTokens"));
    let class = if is_gemini_request {
        Class::Request
    } else {
        match req_path {
            "/v1/chat/completions"
            | "/v1/responses"
            | "/v1/messages"
            | "/claude-desktop/v1/messages"
            | "/hermes/v1/chat/completions"
            | "/hermes/v1/responses"
            | "/hermes/v1/messages" => Class::Request,
            // count_tokens 与工具端点同样把请求体整包读进内存：一样占并发票、记内存
            // 预算，否则它们绕过全部容量治理（路径与 `gateway_router` 的登记对应）。
            // `/mcp/vision` 不在此列：它在进程内调用 `/v1/chat/completions`
            // 做视觉分析，那一跳已经过这里的准入；外层再占一张，一次视觉分析就要两张
            // 并发票（`对话并发` 设为 1 时会等到排队超时）。外层只挂请求体上限。
            "/v1/messages/count_tokens"
            | "/claude-desktop/v1/messages/count_tokens"
            | "/hermes/v1/messages/count_tokens"
            | "/skill/web-search/search"
            | "/skill/web-search/fetch"
            | "/api/web-search/search"
            | "/api/web-search/fetch"
            | "/mcp/web-search" => Class::Request,
            "/v1/images/generations" | "/v1/images/edits" => Class::ImageRequest,
            _ => return next.run(request).await,
        }
    };
    let caller = request.extensions().get::<crate::server::request_stats::ApiKeyIdentity>()
        .map(|identity| identity.filter_value()).unwrap_or_else(|| "unknown".into());
    let path = request.uri().path().to_string();
    if state.panel_events_stop.is_cancelled() {
        let error = GatewayError::with_status(503, "网关正在关闭，请稍后重试")
            .with_code("gateway_shutting_down");
        return if path.starts_with("/v1beta/") {
            super::gemini::gemini_error_response(&error)
        } else {
            error.payload_response()
        };
    }
    let limits = capacity::limits();
    let cancel = state.panel_events_stop.child_token();
    let bytes = request.body().size_hint().upper().and_then(|bytes| usize::try_from(bytes).ok()).unwrap_or(64 * 1024);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(limits.queue_wait_seconds);
    let ticket = match capacity::acquire_detailed(class, "", &caller, bytes, deadline, &cancel).await {
        Ok(ticket) => ticket,
        Err(AcquireError::Cancelled) => {
            let error = GatewayError::with_status(499, "容量等待已取消");
            return if path.starts_with("/v1beta/") {
                super::gemini::gemini_error_response(&error)
            } else {
                error.payload_response()
            };
        }
        Err(AcquireError::Rejected(rejection)) => {
            logging::log_with_level(
                "[Server]",
                &format!(
                    "⚠️ 网关容量拦截 (503 gateway_busy): 路径={path} 调用方={caller} {}",
                    rejection.describe(),
                ),
                "warn",
            );
            let error = GatewayError::with_status(503, rejection.message())
                .with_code("gateway_busy")
                .with_reason(rejection.reason.code())
                .with_retry_after_seconds(rejection.retry_after_seconds());
            return if path.starts_with("/v1beta/") {
                super::gemini::gemini_error_response(&error)
            } else {
                error.payload_response()
            };
        }
    };
    let memory = MemoryBudget::new();
    let budget = memory.clone();
    let original = std::mem::replace(request.body_mut(), Body::empty());
    let body = original.into_data_stream().map(move |chunk| {
        let chunk = chunk.map_err(std::io::Error::other)?;
        let reserved = chunk.len().saturating_mul(4);
        budget.grow(reserved).map_err(|error| std::io::Error::other(error.message))?;
        Ok::<_, std::io::Error>(chunk)
    });
    *request.body_mut() = Body::from_stream(body);
    let usage_lease = request.extensions_mut().remove::<Arc<KeyUsageLease>>();
    let response = tokio::select! {
        biased;
        _ = state.drain_cutoff.cancelled() => {
            let error = GatewayError::with_status(503, "网关正在关闭，已中断未完成请求")
                .with_code("gateway_shutting_down");
            return if path.starts_with("/v1beta/") {
                super::gemini::gemini_error_response(&error)
            } else {
                error.payload_response()
            };
        }
        response = capacity::caller_scope(caller, next.run(request)) => response,
    };
    let (parts, body) = response.into_parts();
    Response::from_parts(
        parts,
        Body::from_stream(Admitted {
            inner: body.into_data_stream(),
            cutoff: Box::pin(state.drain_cutoff.clone().cancelled_owned()),
            _ticket: ticket,
            _memory: memory,
            _usage_lease: usage_lease,
        }),
    )
}
