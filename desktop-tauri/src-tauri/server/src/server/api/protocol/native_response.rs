use axum::http::StatusCode;
use axum::response::Response;

use crate::server::core::protocol::native::WireProtocol;
use crate::server::core::upstream::native::{NativeBody, NativeResponse};
use crate::server::errors::GatewayError;

use super::super::disconnect_guard::DisconnectGuard;
use super::super::pipeline::{self, RecordContext, RecordingStream};
use super::super::queued_sse::{self, LateSseResult};

pub(in crate::server::api) fn respond(
    response: NativeResponse,
    context: RecordContext,
    guard: &mut DisconnectGuard,
) -> Response {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::OK);
    let mut context = RecordContext {
        status: i64::from(status.as_u16()),
        ..context
    };
    let mut result = match response.body {
        NativeBody::Stream(source) => {
            let terminals = match response.protocol {
                WireProtocol::Anthropic => pipeline::terminal::ANTHROPIC,
                WireProtocol::Responses => pipeline::terminal::RESPONSES,
                WireProtocol::Chat => pipeline::terminal::CHAT,
                WireProtocol::Gemini => pipeline::terminal::GEMINI,
            };
            let stream = RecordingStream::with_terminals(source, context, terminals);
            guard.handoff();
            pipeline::sse_response_with_keepalive(
                status,
                Box::new(stream),
                response.protocol != WireProtocol::Gemini,
            )
        }
        NativeBody::Json(body) => {
            if context.is_stream
                && status.is_success()
                && response.protocol == WireProtocol::Responses
                && body.is_object()
            {
                // 直连原生 Responses 通道若忽略 stream=true 返回聚合 JSON，
                // 按同一套规则补齐流式事件序列，避免 SSE 与 WS 客户端将其误判为失败。
                context.raw_response = pipeline::capture_raw_json(&body);
                pipeline::record_entry(&context, None);
                guard.complete();
                let frames = crate::server::core::protocol::responses::completion_events(&body);
                let stream = futures::stream::iter(frames.into_iter().map(Ok::<_, std::io::Error>));
                let mut result = pipeline::sse_response(status, Box::new(stream));
                for (name, value) in response.headers {
                    if let Some(name) = name {
                        if name == axum::http::header::CONTENT_TYPE
                            || name == axum::http::header::CONTENT_LENGTH
                        {
                            continue;
                        }
                        result.headers_mut().append(name, value);
                    }
                }
                return result;
            }
            if context.is_stream
                && status.is_success()
                && response.protocol == WireProtocol::Gemini
                && (body.is_object() || body.is_array())
            {
                context.raw_response = pipeline::capture_raw_json(&body);
                pipeline::record_entry(&context, None);
                guard.complete();
                let frames: Vec<_> = match &body {
                    serde_json::Value::Array(items) => items
                        .iter()
                        .map(|item| Ok::<_, std::io::Error>(crate::server::core::protocol::chat_frame(item)))
                        .collect(),
                    _ => vec![Ok::<_, std::io::Error>(crate::server::core::protocol::chat_frame(&body))],
                };
                let stream = futures::stream::iter(frames);
                let mut result = pipeline::sse_response_with_keepalive(status, Box::new(stream), false);
                for (name, value) in response.headers {
                    if let Some(name) = name {
                        if name == axum::http::header::CONTENT_TYPE
                            || name == axum::http::header::CONTENT_LENGTH
                        {
                            continue;
                        }
                        result.headers_mut().append(name, value);
                    }
                }
                return result;
            }
            context.is_stream = false;
            context.raw_response = pipeline::capture_raw_json(&body);
            pipeline::record_entry(&context, None);
            guard.complete();
            let mut result = pipeline::json_response(body);
            *result.status_mut() = status;
            result
        }
    };
    result.headers_mut().extend(response.headers);
    result
}

/// 延迟 SSE 路径（响应头已发出 `200 text/event-stream`）下的原生响应收尾。
pub(in crate::server::api) fn respond_late(
    response: NativeResponse,
    context: RecordContext,
    guard: &mut DisconnectGuard,
) -> LateSseResult {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::OK);
    let mut context = RecordContext {
        status: i64::from(status.as_u16()),
        ..context
    };
    match response.body {
        NativeBody::Stream(source) => {
            let terminals = match response.protocol {
                WireProtocol::Anthropic => pipeline::terminal::ANTHROPIC,
                WireProtocol::Responses => pipeline::terminal::RESPONSES,
                WireProtocol::Chat => pipeline::terminal::CHAT,
                WireProtocol::Gemini => pipeline::terminal::GEMINI,
            };
            let stream = RecordingStream::with_terminals(source, context, terminals);
            guard.handoff();
            LateSseResult::Stream(Box::new(stream))
        }
        NativeBody::Json(body) => {
            context.raw_response = pipeline::capture_raw_json(&body);
            if !status.is_success() {
                let message = queued_sse::json_error_message(&body, status);
                context.is_stream = false;
                pipeline::record_entry(&context, Some(message.clone()));
                guard.complete();
                return LateSseResult::ErrorFrames(queued_sse::error_frames(
                    response.protocol,
                    &message,
                ));
            }
            if body.is_object() {
                pipeline::record_entry(&context, None);
                guard.complete();
                let frames = match response.protocol {
                    WireProtocol::Responses => {
                        crate::server::core::protocol::responses::completion_events(&body)
                    }
                    WireProtocol::Anthropic => queued_sse::anthropic_completion_events(&body),
                    WireProtocol::Chat => queued_sse::chat_completion_events(&body),
                    WireProtocol::Gemini => {
                        vec![crate::server::core::protocol::chat_frame(&body)]
                    }
                };
                return LateSseResult::Frames(frames);
            }
            const INVALID_JSON_MSG: &str = "上游返回了非预期 JSON 响应体";
            context.is_stream = false;
            pipeline::record_entry(&context, Some(INVALID_JSON_MSG.to_string()));
            guard.complete();
            LateSseResult::ErrorFrames(queued_sse::error_frames(
                response.protocol,
                INVALID_JSON_MSG,
            ))
        }
    }
}

pub(in crate::server::api) fn error_response(
    protocol: WireProtocol,
    status: u16,
    error: &GatewayError,
) -> Option<Response> {
    let (source, body, headers) = error.native_response.as_ref()?;
    if *source != protocol {
        return None;
    }
    let mut response = pipeline::json_response(body.clone());
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    response.headers_mut().extend(headers.clone());
    Some(response)
}
