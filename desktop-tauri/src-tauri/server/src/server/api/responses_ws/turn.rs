//! WebSocket 单轮 `response.create` 处理：实时鉴权/额度/并发准入、断线中止、事件下发与错误包装。

use std::collections::VecDeque;

use axum::body::Bytes;
use axum::extract::ws::Message;
use axum::extract::Extension;
use axum::http::{header, HeaderMap};
use axum::response::Response;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};

use crate::server::api::capacity_admission::admit_request_turn;
use crate::server::api::model_access;
use crate::server::api::protocol::{responses_endpoint_cancellable, TurnCancelHandle};
use crate::server::core::protocol::responses::{
    response_envelope, response_event, usage_to_responses,
};
use crate::server::core::protocol::{random_id, SseLineBuffer};
use crate::server::core::runtime_capacity as capacity;
use crate::server::errors::GatewayError;
use crate::server::logging;
use crate::server::ServerState;

use super::history::{
    append_input, observe_event, stream_id_of, CommitOutcome, StreamHistory, DEFAULT_STREAM_ID,
};
use super::{wait_for_disconnect, WsRx, WsSink};

/// 错误响应体的读取上限：网关的错误体只有一行 JSON，64KB 足够。
const MAX_ERROR_BODY: usize = 64 * 1024;

/// 续轮引用的 response id 不在本连接时的错误码（与官方一致，Codex 据此重发完整上下文）。
pub(super) const PREVIOUS_RESPONSE_NOT_FOUND: &str = "previous_response_not_found";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TurnControl {
    Continue,
    Close,
}

/// 处理一条客户端消息。
pub(super) async fn handle_message(
    sink: &mut WsSink,
    rx: &mut WsRx,
    pending: &mut VecDeque<String>,
    state: &ServerState,
    headers: &HeaderMap,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    history: &mut StreamHistory,
    text: &str,
) -> TurnControl {
    let Ok(mut payload) = serde_json::from_str::<Value>(text) else {
        return error_control(
            send_error(
                sink,
                DEFAULT_STREAM_ID,
                400,
                "invalid_request_error",
                None,
                "消息不是 JSON 对象",
                None,
            )
            .await,
        );
    };
    if !payload.is_object() {
        return error_control(
            send_error(
                sink,
                DEFAULT_STREAM_ID,
                400,
                "invalid_request_error",
                None,
                "消息不是 JSON 对象",
                None,
            )
            .await,
        );
    }
    let kind = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if kind != "response.create" {
        let stream_id = stream_id_of(&payload).to_string();
        let message = format!("不支持的消息类型: {kind}");
        return error_control(
            send_error(
                sink,
                &stream_id,
                400,
                "invalid_request_error",
                None,
                &message,
                Some("type"),
            )
            .await,
        );
    }
    let stream_id = stream_id_of(&payload).to_string();
    let previous = payload
        .get("previous_response_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string);

    // 预热：不打上游、不扣调用次数额度，但仍实时复验 Key 有效性（防止停用/删除后继续预热）。
    if is_warmup(&payload) {
        if let Err(error) = model_access::authenticate(headers, "") {
            let _ = send_gateway_error(sink, &stream_id, &error).await;
            return TurnControl::Close;
        }
        if let Some(previous) = previous.as_deref() {
            if !history.matches_previous(&stream_id, previous) {
                return send_previous_not_found(sink, &stream_id, previous).await;
            }
        }
        let base_history = if previous.is_some() {
            history.snapshot(&stream_id)
        } else {
            Vec::new()
        };
        let mut input_items = Vec::new();
        append_input(&mut input_items, payload.get("input"));
        let response_id = random_id("resp");
        let keep = send_warmup(sink, &stream_id, &response_id, &payload).await;
        if keep {
            let outcome = history.commit(
                &stream_id,
                base_history,
                input_items,
                None,
                Some(response_id),
            );
            logging::verbose(
                "[ResponsesWS]",
                &format!("stream={stream_id} 预热就地应答 outcome={outcome:?}"),
            );
        }
        return error_control(keep);
    }

    // 真实推理回合：逐轮重验 Key 有效性、最新模型/提供商权限与用量限额，并预占租约。
    let access = match model_access::authenticate_call(headers, "") {
        Ok(access) => access,
        Err(error) => {
            let status = error.http_status().as_u16();
            let keep = send_gateway_error(sink, &stream_id, &error).await;
            // Key 已失效/停用（401）直接断开长连接；额度超限（429）等可由客户端收错后决定。
            if status == 401 || !keep {
                return TurnControl::Close;
            }
            return TurnControl::Continue;
        }
    };

    // 续轮只认本连接的历史：网关不在任何地方持久化响应。
    if let Some(previous) = previous.as_deref() {
        if !history.matches_previous(&stream_id, previous) {
            return send_previous_not_found(sink, &stream_id, previous).await;
        }
    }

    // 命中续轮才拼历史；不带 previous_response_id 视为一轮全新的对话。
    let resume = previous.is_some();
    let base_history = if resume {
        history.snapshot(&stream_id)
    } else {
        Vec::new()
    };
    let mut input_items: Vec<Value> = Vec::new();
    append_input(&mut input_items, payload.get("input"));

    let mut combined_input = base_history.clone();
    combined_input.extend(input_items.iter().cloned());
    prepare_http_payload(&mut payload, combined_input);

    let body = match serde_json::to_vec(&payload) {
        Ok(body) => Bytes::from(body),
        Err(_) => {
            return error_control(
                send_error(
                    sink,
                    &stream_id,
                    500,
                    "server_error",
                    None,
                    "请求体序列化失败",
                    None,
                )
                .await,
            );
        }
    };

    let caller = access.source.api_key.filter_value();
    let scope = access.scope.map(Extension);
    let identity = Some(Extension(access.source.api_key));
    let key_source = access.key_source.map(Extension);

    // 与 HTTP `/v1/responses` 等价的并发排队与内存预算准入；排队期间若客户端断开或网关关闭立即退出队列。
    if state.panel_events_stop.is_cancelled() || state.drain_cutoff.is_cancelled() {
        return TurnControl::Close;
    }
    let keepalive = crate::server::config::stream_keepalive_interval();
    let mut keepalive_at = keepalive.map(|interval| tokio::time::Instant::now() + interval);

    let queue_cancel = state.panel_events_stop.child_token();
    let admission = {
        let admit_fut = admit_request_turn(
            "/v1/responses",
            &caller,
            body.len(),
            &queue_cancel,
            access.usage_lease,
        );
        tokio::pin!(admit_fut);
        loop {
            tokio::select! {
                biased;
                result = &mut admit_fut => match result {
                    Ok(admission) => break admission,
                    Err(error) => {
                        let keep = send_gateway_error(sink, &stream_id, &error).await;
                        return error_control(keep);
                    }
                },
                _ = state.panel_events_stop.cancelled() => {
                    queue_cancel.cancel();
                    logging::verbose("[ResponsesWS]", &format!("stream={stream_id} 网关正在关闭，取消排队回合"));
                    return TurnControl::Close;
                }
                _ = wait_for_disconnect(rx, pending) => {
                    queue_cancel.cancel();
                    logging::verbose("[ResponsesWS]", &format!("stream={stream_id} 客户端在排队期间断开"));
                    return TurnControl::Close;
                }
                _ = tokio::time::sleep_until(keepalive_at.unwrap_or_else(tokio::time::Instant::now)), if keepalive_at.is_some() => {
                    if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                        queue_cancel.cancel();
                        logging::verbose("[ResponsesWS]", &format!("stream={stream_id} 排队期间心跳发送失败，取消排队回合"));
                        return TurnControl::Close;
                    }
                    keepalive_at = keepalive.map(|interval| tokio::time::Instant::now() + interval);
                }
            }
        }
    };

    // 阶段 A：等待上游建连与首包；期间持续监听 WS 接收端并按间隔发送 Ping，断线时先丢弃 handler future
    // （由 `DisconnectGuard` 按「客户端断开连接」记账），再触发取消句柄叫停后台任务。
    let cancel_handle = TurnCancelHandle::new();
    let response = {
        let endpoint_fut = capacity::caller_scope(
            caller.clone(),
            responses_endpoint_cancellable(
                state.clone(),
                headers.clone(),
                scope,
                identity,
                key_source,
                client_ip,
                body,
                cancel_handle.clone(),
            ),
        );
        tokio::pin!(endpoint_fut);
        let outcome = loop {
            tokio::select! {
                biased;
                response = &mut endpoint_fut => break Some(response),
                _ = state.drain_cutoff.cancelled() => break None,
                _ = wait_for_disconnect(rx, pending) => break None,
                _ = tokio::time::sleep_until(keepalive_at.unwrap_or_else(tokio::time::Instant::now)), if keepalive_at.is_some() => {
                    if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                        logging::verbose(
                            "[ResponsesWS]",
                            &format!("stream={stream_id} 等待首包期间心跳发送失败，已中止上游请求"),
                        );
                        break None;
                    }
                    keepalive_at = keepalive.map(|interval| tokio::time::Instant::now() + interval);
                }
            }
        };
        match outcome {
            Some(response) => response,
            None => {
                drop(endpoint_fut);
                cancel_handle.cancel();
                drop(admission);
                logging::verbose(
                    "[ResponsesWS]",
                    &format!("stream={stream_id} 客户端在首包到达前断开，已中止上游请求"),
                );
                return TurnControl::Close;
            }
        }
    };

    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    if !content_type.starts_with("text/event-stream") {
        let keep = forward_non_sse_error(sink, &stream_id, response).await;
        drop(admission);
        return error_control(keep);
    }

    // 阶段 B：SSE 帧 → 文本帧。流式期间同样监听客户端断线，断开时立刻调用取消句柄中止上游。
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = SseLineBuffer::new();
    let mut response_id: Option<String> = None;
    let mut output: Option<Vec<Value>> = None;
    // 只有正常收尾的回合才允许写历史：`response.created` 之后的失败与中断
    // 都不该留下「有输入没输出」的续写起点。
    let mut commit = false;
    let mut disconnected = false;

    capacity::caller_scope(caller, async {
        loop {
            let chunk = tokio::select! {
                biased;
                _ = state.drain_cutoff.cancelled() => {
                    cancel_handle.cancel();
                    disconnected = true;
                    logging::verbose(
                        "[ResponsesWS]",
                        &format!("stream={stream_id} 收到停机收口信号，已主动取消上游流"),
                    );
                    break;
                }
                _ = wait_for_disconnect(rx, pending) => {
                    cancel_handle.cancel();
                    disconnected = true;
                    logging::verbose(
                        "[ResponsesWS]",
                        &format!("stream={stream_id} 客户端在流式下发中途断开，已主动取消上游流"),
                    );
                    break;
                }
                next = stream.next() => match next {
                    Some(Ok(chunk)) => chunk,
                    Some(Err(_)) | None => break,
                },
                _ = tokio::time::sleep_until(keepalive_at.unwrap_or_else(|| tokio::time::Instant::now())), if keepalive_at.is_some() => {
                    if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                        cancel_handle.cancel();
                        disconnected = true;
                        break;
                    }
                    keepalive_at = keepalive.map(|interval| tokio::time::Instant::now() + interval);
                    continue;
                }
            };
            for frame in buffer.push(&chunk) {
                let Some(data) = frame else { continue };
                let Ok(value) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                let value = wrap_stream_error(value);
                observe_event(&value, &mut response_id, &mut output, &mut commit);
                if !send_event(sink, &stream_id, value).await {
                    cancel_handle.cancel();
                    disconnected = true;
                    break;
                }
                keepalive_at = keepalive.map(|interval| tokio::time::Instant::now() + interval);
            }
            if disconnected {
                break;
            }
        }
        if !disconnected {
            for frame in buffer.finish() {
                let Some(data) = frame else { continue };
                let Ok(value) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                let value = wrap_stream_error(value);
                observe_event(&value, &mut response_id, &mut output, &mut commit);
                if !send_event(sink, &stream_id, value).await {
                    cancel_handle.cancel();
                    disconnected = true;
                    break;
                }
                keepalive_at = keepalive.map(|interval| tokio::time::Instant::now() + interval);
            }
        }
    })
    .await;

    // 显式先释放响应流（触发 RecordingStream::Drop 落账），再释放并发票据与 Key 用量租约。
    drop(stream);
    drop(admission);

    if commit && !disconnected {
        // 续轮追加、新对话替换：新对话的请求体本来就不含旧历史，若这里也
        // 追加，下一轮引用它时会把已重置的上一段对话又带回来。
        let initial = if resume { base_history } else { Vec::new() };
        match history.commit(&stream_id, initial, input_items, output, response_id) {
            CommitOutcome::Stored { items, bytes } => {
                logging::verbose(
                    "[ResponsesWS]",
                    &format!(
                        "stream={stream_id} 回合完成 history_items={items} bytes={bytes} last_response={}",
                        history.last_response_id(&stream_id).unwrap_or("-"),
                    ),
                );
            }
            CommitOutcome::Evicted => {}
        }
    } else if !disconnected {
        logging::verbose(
            "[ResponsesWS]",
            &format!("stream={stream_id} 回合未正常结束，历史与续写 ID 保持不变"),
        );
    }

    if disconnected {
        TurnControl::Close
    } else {
        TurnControl::Continue
    }
}

/// 将 WS `response.create` 消息整理成标准 `POST /v1/responses` 请求体。
///
/// 必须剥离 WS 信封字段：`type`（原生 Responses 直连不认这个字段，带过去会 400）、
/// `stream_id`、`previous_response_id`（已在本连接消化）与 `generate`。
pub(super) fn prepare_http_payload(payload: &mut Value, combined_input: Vec<Value>) {
    if let Some(map) = payload.as_object_mut() {
        map.remove("type");
        map.remove("stream_id");
        map.remove("previous_response_id");
        map.remove("generate");
        map.insert("stream".to_string(), Value::Bool(true));
        if !combined_input.is_empty() {
            map.insert("input".to_string(), Value::Array(combined_input));
        }
    }
}

async fn send_previous_not_found(
    sink: &mut WsSink,
    stream_id: &str,
    previous: &str,
) -> TurnControl {
    let message = format!(
        "previous_response_id 不在本连接的历史中: {previous}，请不带 previous_response_id 重发完整上下文"
    );
    error_control(
        send_error(
            sink,
            stream_id,
            400,
            "invalid_request_error",
            Some(PREVIOUS_RESPONSE_NOT_FOUND),
            &message,
            Some("previous_response_id"),
        )
        .await,
    )
}

async fn forward_non_sse_error(sink: &mut WsSink, stream_id: &str, response: Response) -> bool {
    // 早失败（模型校验、协议翻译、上游错误）走的是 JSON 响应：
    // 把它的状态码与错误体原样折进包装错误事件。
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_ERROR_BODY)
        .await
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let parsed = serde_json::from_str::<Value>(&text).ok();
    let field = |key: &str| {
        parsed
            .as_ref()
            .and_then(|value| value.pointer(&format!("/error/{key}")))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let message = field("message").unwrap_or_else(|| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            format!("请求失败（HTTP {}）", status.as_u16())
        } else {
            trimmed.to_string()
        }
    });
    let error_type =
        field("type").unwrap_or_else(|| error_type_for(status.as_u16()).to_string());
    let code = field("code");
    send_error(
        sink,
        stream_id,
        status.as_u16(),
        &error_type,
        code.as_deref(),
        &message,
        None,
    )
    .await
}

async fn send_gateway_error(sink: &mut WsSink, stream_id: &str, error: &GatewayError) -> bool {
    let status = error.http_status().as_u16();
    send_error(
        sink,
        stream_id,
        status,
        error_type_for(status),
        error.code.as_deref(),
        &error.message,
        None,
    )
    .await
}

fn error_control(ok: bool) -> TurnControl {
    if ok {
        TurnControl::Continue
    } else {
        TurnControl::Close
    }
}

/// 把 `ResponsesStream` 产生的扁平 error 事件包成官方形状。
pub(super) fn wrap_stream_error(value: Value) -> Value {
    if value.get("type").and_then(Value::as_str) != Some("error") {
        return value;
    }
    if value.get("status").is_some() && value.get("error").is_some() {
        return value;
    }
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("上游在流式响应中途返回错误")
        .to_string();
    let code = value.get("code").cloned().unwrap_or(Value::Null);
    let param = value.get("param").cloned().unwrap_or(Value::Null);
    error_event(
        502,
        "server_error",
        code.as_str(),
        &message,
        param.as_str(),
    )
}

/// 下发一个事件帧；`stream_id` 不是缺省槽位时按协议回填信封字段。
async fn send_event(sink: &mut WsSink, stream_id: &str, mut value: Value) -> bool {
    if stream_id != DEFAULT_STREAM_ID {
        if let Some(map) = value.as_object_mut() {
            map.insert("stream_id".to_string(), Value::String(stream_id.to_string()));
        }
    }
    sink.send(Message::Text(value.to_string().into())).await.is_ok()
}

/// 是不是 `generate: false` 预热（只认显式的 false，缺省就是正常生成）。
pub(super) fn is_warmup(payload: &Value) -> bool {
    payload.get("generate").and_then(Value::as_bool) == Some(false)
}

/// 预热的就地应答：`response.created` + 空 output 的 `response.completed`。
async fn send_warmup(
    sink: &mut WsSink,
    stream_id: &str,
    response_id: &str,
    request: &Value,
) -> bool {
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let created = logging::now_ms() / 1000;
    let mut sequence = 0;
    let in_progress = response_envelope(
        response_id,
        model,
        "in_progress",
        Vec::new(),
        Value::Null,
        request,
        created,
        None,
    );
    let completed = response_envelope(
        response_id,
        model,
        "completed",
        Vec::new(),
        usage_to_responses(None),
        request,
        created,
        None,
    );
    for (event, response) in [
        ("response.created", in_progress),
        ("response.completed", completed),
    ] {
        let frame = response_event(&mut sequence, event, json!({ "response": response }));
        let Some(value) = frame_payload(&frame) else {
            continue;
        };
        if !send_event(sink, stream_id, value).await {
            return false;
        }
    }
    true
}

/// 从 `event: ..\ndata: {..}\n\n` 形态的帧里取出 `data` 那一段 JSON。
pub(super) fn frame_payload(frame: &[u8]) -> Option<Value> {
    let mut buffer = SseLineBuffer::new();
    let mut frames = buffer.push(frame);
    frames.extend(buffer.finish());
    frames
        .into_iter()
        .flatten()
        .find_map(|data| serde_json::from_str::<Value>(&data).ok())
}

/// HTTP 状态码 → 官方错误分类（错误体里没带 `type` 时的回退）。
pub(super) fn error_type_for(status: u16) -> &'static str {
    match status {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        400..=499 => "invalid_request_error",
        _ => "server_error",
    }
}

/// 组装官方形状的包装错误事件。
pub(super) fn error_event(
    status: u16,
    error_type: &str,
    code: Option<&str>,
    message: &str,
    param: Option<&str>,
) -> Value {
    json!({
        "type": "error",
        "status": status,
        "error": {
            "type": error_type,
            "code": code,
            "message": message,
            "param": param,
        },
    })
}

/// 下发一条包装错误事件。
async fn send_error(
    sink: &mut WsSink,
    stream_id: &str,
    status: u16,
    error_type: &str,
    code: Option<&str>,
    message: &str,
    param: Option<&str>,
) -> bool {
    logging::verbose("[ResponsesWS]", &format!("error {status}: {message}"));
    send_event(
        sink,
        stream_id,
        error_event(status, error_type, code, message, param),
    )
    .await
}
