//! `/v1/responses` 的 WebSocket 入口（Responses API 的 WS 传输）。
//!
//! ── 与 POST 入口的差别只有三处 ──────────────────────────────
//!   1. 入站是一串 `response.create` 消息，而不是一个 HTTP 请求体；
//!   2. 回程是文本帧，而不是 `text/event-stream`；
//!   3. `previous_response_id` 靠**当前连接**自己维护的历史补齐。
//!
//! 协议翻译、模型解析、账号选路、在途记账、断线兜底、取消登记全在
//! [`super::protocol::responses_endpoint_cancellable`] 里，本模块不复写那条链路：
//! 把消息整理成 POST 请求体（同时剥离 `type` / `stream_id` / `previous_response_id` /
//! `generate` 等 WS 信封字段，兼容跨协议转换与原生 Responses 直连），再把产出的
//! SSE 帧解出 `data:` 载荷按文本帧下发。
//!
//! ── 鉴权、额度与并发治理 ────────────────────────────────────
//!   - **握手阶段**：`require_api_key` 验证 Key 有效性（无效直接 401，不建连）；
//!     `responses_ws` 占一个 `Class::Network` 连接槽位（超限 503），并设置单帧上限。
//!   - **每轮对话**：`turn` 在每轮真实 `response.create` 前重新调用
//!     `model_access::authenticate_call` 与 `capacity_admission::admit_request_turn`，
//!     确保 Key 停用/删改权限、用量限额与网关并发排队实时生效；`generate: false`
//!     预热同样实时重验 Key 有效性。
//!   - **断线中止**：推理等待与流式下发阶段并行监听 WS 接收端，一旦客户端关闭或断线，
//!     立即触发取消句柄中止上游请求与流，避免后台空跑消耗账号额度。
//!   - **连接与内存保护**：空闲期间按「下游流式心跳保活」的配置发 Ping、连续 15 分钟无业务消息自动关闭；
//!     连接内历史按 LRU 与字节上限管控，并纳入全局 `runtime_capacity::MemoryBudget`。

mod history;
mod turn;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};

use crate::server::core::runtime_capacity::{self as capacity, Class, Ticket};
use crate::server::errors::GatewayError;
use crate::server::logging;
use crate::server::ServerState;

use self::history::StreamHistory;
use self::turn::{handle_message, TurnControl};

/// 单条入站 WS 消息体上限（16 MiB，足以容纳大图与长上下文，同时防止畸形大帧撑爆内存）。
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// 空闲超时（15 分钟无业务消息主动收尾，释放连接槽位与内存历史）。
const IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// 串行执行期间允许预缓冲的后续客户端文本消息条数上限。
pub(super) const MAX_PENDING_MESSAGES: usize = 16;

pub(super) type WsSink = SplitSink<WebSocket, Message>;
pub(super) type WsRx = SplitStream<WebSocket>;

/// `GET /v1/responses`（带 `Upgrade: websocket`）。
///
/// 鉴权由 `require_api_key` 在握手前完成（`/v1/*` 分支），未通过不会走到这里；
/// `capacity_admission::admit` 对 `GET /v1/responses` 放行，避免改写 101 响应体，
/// 真正的连接数控制在这里、逐轮并发/内存与 Key 用量限额控制落在 `turn` 里。
pub(crate) async fn responses_ws(
    State(state): State<ServerState>,
    headers: HeaderMap,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    // 普通 GET（没有 Upgrade 头）不是本入口的用法：明确回 426，而不是走 404。
    let upgrade = match upgrade {
        Ok(upgrade) => upgrade,
        Err(_) => {
            return (StatusCode::UPGRADE_REQUIRED, "需要 WebSocket 升级请求").into_response();
        }
    };
    if state.panel_events_stop.is_cancelled() {
        return GatewayError::with_status(503, "网关正在关闭，请稍后重试")
            .with_code("gateway_shutting_down")
            .payload_response();
    }
    let conn_ticket = match capacity::try_acquire(Class::Network, "responses-ws") {
        Ok(ticket) => ticket,
        Err(error) => {
            return GatewayError::with_status(503, error.message)
                .with_code("gateway_busy")
                .payload_response();
        }
    };
    let ws_headers = headers.clone();
    upgrade
        .max_message_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            crate::server::core::upstream::usage::scope_downstream_request_id_from_headers(
                &ws_headers,
                serve(socket, state, headers, client_ip, conn_ticket),
            )
            .await
        })
}

/// 连接主循环：收业务消息（兼顾心跳与空闲超时）→ 执行回合 → 直到关闭、超时或写失败。
async fn serve(
    socket: WebSocket,
    state: ServerState,
    headers: HeaderMap,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    _conn_ticket: Ticket,
) {
    let (mut sink, mut rx) = socket.split();
    let mut history = StreamHistory::new();
    let mut pending: VecDeque<String> = VecDeque::new();
    let mut idle_deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
    let heartbeat = crate::server::config::stream_keepalive_interval();

    loop {
        let text = if let Some(queued) = pending.pop_front() {
            if state.panel_events_stop.is_cancelled() {
                break;
            }
            queued
        } else {
            match next_idle_message(
                &mut sink,
                &mut rx,
                heartbeat,
                idle_deadline,
                &state.panel_events_stop,
            )
            .await
            {
                Some(text) => text,
                None => break,
            }
        };

        let control = handle_message(
            &mut sink,
            &mut rx,
            &mut pending,
            &state,
            &headers,
            client_ip.clone(),
            &mut history,
            &text,
        )
        .await;
        if matches!(control, TurnControl::Close) {
            break;
        }
        // 回合刚结束也刷新空闲截止点，避免长思考回合耗完空闲窗口。
        idle_deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
    }

    let _ = sink.send(Message::Close(None)).await;
    let _ = sink.close().await;
}

/// 空闲等待下一条客户端业务文本消息；期间处理心跳 Ping、停机通知与空闲超时。
async fn next_idle_message(
    sink: &mut WsSink,
    rx: &mut WsRx,
    heartbeat: Option<Duration>,
    idle_deadline: tokio::time::Instant,
    stopping: &tokio_util::sync::CancellationToken,
) -> Option<String> {
    let mut keepalive_at = heartbeat.map(|interval| tokio::time::Instant::now() + interval);
    loop {
        if stopping.is_cancelled() {
            return None;
        }
        tokio::select! {
            biased;
            _ = stopping.cancelled() => {
                logging::verbose("[ResponsesWS]", "收到停机信号，主动关闭空闲连接");
                return None;
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                logging::verbose("[ResponsesWS]", "连接空闲超时，主动关闭");
                return None;
            }
            _ = tokio::time::sleep_until(keepalive_at.unwrap_or_else(tokio::time::Instant::now)), if keepalive_at.is_some() => {
                if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                    logging::verbose("[ResponsesWS]", "心跳发送失败，关闭失效连接");
                    return None;
                }
                keepalive_at = heartbeat.map(|interval| tokio::time::Instant::now() + interval);
            }
            incoming = rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => return Some(text.to_string()),
                    // 少数客户端把 JSON 放二进制帧：同样按 UTF-8 文本解析
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Ok(text) = String::from_utf8(bytes.to_vec()) {
                            return Some(text);
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return None,
                    // Ping / Pong 由底层自动处理，且不刷新业务空闲计时器
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                }
            }
        }
    }
}

/// 在回合执行期间持续监听客户端是否关闭连接；若收到排队中的后续消息则先暂存，不丢失。
pub(super) async fn wait_for_disconnect(rx: &mut WsRx, pending: &mut VecDeque<String>) {
    loop {
        if pending.len() >= MAX_PENDING_MESSAGES {
            std::future::pending::<()>().await;
        }
        match rx.next().await {
            Some(Ok(Message::Text(text))) => {
                pending.push_back(text.to_string());
            }
            Some(Ok(Message::Binary(bytes))) => {
                if let Ok(text) = String::from_utf8(bytes.to_vec()) {
                    pending.push_back(text);
                }
            }
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
        }
    }
}
