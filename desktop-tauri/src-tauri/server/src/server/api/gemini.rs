//! Google Gemini 原生入站网关端点（`/v1beta/*`）：
//!   - `GET  /v1beta/models`
//!   - `GET  /v1beta/models/{*model}`
//!   - `POST /v1beta/models/{*spec}`（分派 `:generateContent` / `:streamGenerateContent` / `:countTokens`）
//!
//! 所有 `/v1beta/*` 错误（含鉴权、404、413、429、502）统一返回 Gemini 错误信封
//! `{ "error": { "code", "message", "status" } }`，且绝不在日志中打印原始查询串（防止 `?key=` 泄漏）。

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, State};
use axum::http::{header, Extensions, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::Response;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use crate::server::core::key_scope::{self, KeyScope};
use crate::server::core::protocol::gemini;
use crate::server::core::protocol::native::{NativeRequest, WireProtocol};
use crate::server::core::providers::catalog;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::continuation::{self, Continuation};
use crate::server::core::upstream::native::NativeBody;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors::GatewayError;
use crate::server::logging;
use crate::server::ServerState;

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{
    self, error_response, json_response, record_early_failure, sse_response_with_keepalive,
    RecordContext, RecordingStream,
};
use super::protocol::native_response;

/// 构造 Gemini 风格错误响应：`{ "error": { "code", "message", "status" } }`。
pub fn gemini_error_response(error: &GatewayError) -> Response {
    gemini_error_response_with_status(error.http_status().as_u16(), error)
}

pub fn gemini_error_response_with_status(status: u16, error: &GatewayError) -> Response {
    let body = gemini::error_body(status, &error.message);
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = json_response(body);
    *response.status_mut() = code;
    if let Some(seconds) = error.retry_after_secs.filter(|s| *s > 0) {
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

/// `GET /v1beta/models`（只读探针；未带 Key 可列出公开模型，带 Key 时按 KeyScope 过滤并校验有效性）。
pub async fn list_models(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    uri: Uri,
) -> Response {
    let scope = if super::model_access::has_gemini_credential(&headers, uri.query()) {
        let auth_result = super::model_access::authenticate_gemini(&headers, uri.query(), "");
        crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
        match auth_result {
            Ok(access) => access.scope,
            Err(error) => return gemini_error_response(&error),
        }
    } else {
        None
    };
    let catalog_body = catalog::models_response(state.store(), scope.as_ref());
    super::chat::spawn_catalog_refresh(&state);
    let models: Vec<Value> = catalog_body
        .get("data")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(gemini_model_view).collect())
        .unwrap_or_default();
    json_response(json!({ "models": models }))
}

/// `GET /v1beta/models/{*model}`（获取单个模型元数据）。
pub async fn get_model(
    State(state): State<ServerState>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
    extensions: Extensions,
    uri: Uri,
) -> Response {
    let scope = if super::model_access::has_gemini_credential(&headers, uri.query()) {
        let auth_result = super::model_access::authenticate_gemini(&headers, uri.query(), "");
        crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
        match auth_result {
            Ok(access) => access.scope,
            Err(error) => return gemini_error_response(&error),
        }
    } else {
        None
    };
    let decoded = percent_decode_path(&raw_path);
    let target = gemini::strip_models_prefix(decoded.trim_start_matches('/'));
    if target.is_empty() {
        return gemini_error_response(&GatewayError::with_status(404, "模型不存在"));
    }
    let catalog_body = catalog::models_response(state.store(), scope.as_ref());
    if let Some(found) = catalog_body
        .get("data")
        .and_then(Value::as_array)
        .and_then(|items| {
            items.iter().find(|item| {
                item.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(target))
            })
        })
    {
        return json_response(gemini_model_view(found));
    }
    gemini_error_response(&GatewayError::with_status(
        404,
        format!("模型不存在或不可用: {target}"),
    ))
}

/// `POST /v1beta/models/{*spec}`：按最后一个 `:` 拆分为 `(model, action)` 并分派。
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_model_action(
    State(state): State<ServerState>,
    Path(raw_spec): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Body,
) -> Response {
    let decoded = percent_decode_path(&raw_spec);
    let trimmed = decoded.trim_start_matches('/');
    let Some((model_part, action)) = trimmed.rsplit_once(':') else {
        return gemini_error_response(&GatewayError::with_status(
            404,
            "无效的 Gemini 端点路径，缺少动作后缀（如 :generateContent）",
        ));
    };
    let raw_model = gemini::strip_models_prefix(model_part).to_string();
    match action {
        "generateContent" | "streamGenerateContent" => {
            let stream = action == "streamGenerateContent";
            let is_sse = stream
                && query_param(uri.query(), "alt")
                    .is_some_and(|value| value.eq_ignore_ascii_case("sse"));
            let bytes = match axum::body::to_bytes(body, usize::MAX).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    return gemini_error_response(&GatewayError::bad_request(format!(
                        "读取请求体失败: {error}"
                    )));
                }
            };
            Box::pin(handle_generate(
                state,
                headers,
                raw_model,
                stream,
                is_sse,
                key_scope,
                key_identity,
                key_source,
                client_ip,
                bytes,
            ))
            .await
        }
        "countTokens" => {
            let bytes = match axum::body::to_bytes(body, super::chat::MAX_COUNT_TOKENS_BYTES).await
            {
                Ok(bytes) => bytes,
                Err(_) => {
                    return gemini_error_response(&GatewayError::with_status(
                        413,
                        "countTokens 请求体超过 32 MiB 上限",
                    ));
                }
            };
            handle_count_tokens(raw_model, key_scope, bytes)
        }
        other => gemini_error_response(&GatewayError::with_status(
            404,
            format!("不支持的 Gemini 动作 :{other}"),
        )),
    }
}

fn handle_count_tokens(
    raw_model: String,
    key_scope: Option<Extension<KeyScope>>,
    body: Bytes,
) -> Response {
    let scope = key_scope.map(|Extension(s)| s);
    if !raw_model.is_empty() && !key_scope::allows_model_or_group(scope.as_ref(), &raw_model) {
        return gemini_error_response(&GatewayError::with_status(
            404,
            format!("模型 '{raw_model}' 不在这把网关 Key 的绑定路由组或可用模型列表里"),
        ));
    }
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let Some(payload) = parsed.filter(Value::is_object) else {
        return gemini_error_response(&GatewayError::bad_request("请求体必须是 JSON 对象"));
    };
    let tokens = gemini::count_tokens_estimate(&payload);
    json_response(json!({ "totalTokens": tokens }))
}

#[allow(clippy::too_many_arguments)]
async fn handle_generate(
    state: ServerState,
    headers: HeaderMap,
    raw_model: String,
    stream: bool,
    is_sse: bool,
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    let scope = key_scope.map(|Extension(scope)| scope);
    let started_at = logging::now_ms();
    let source = pipeline::request_source(&headers, key_identity, client_ip);
    let action = if stream {
        "streamGenerateContent"
    } else {
        "generateContent"
    };
    let safe_path = format!("/v1beta/models/{raw_model}:{action}");

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let Some(raw) = parsed.filter(Value::is_object) else {
        let error = GatewayError::bad_request("请求体必须是 JSON 对象");
        record_early_failure(&state, started_at, &raw_model, "", "gemini", &source, &error);
        return gemini_error_response(&error);
    };

    let (native, mut chat_body) = match NativeRequest::prepare(WireProtocol::Gemini, raw.clone()) {
        Ok(pair) => pair,
        Err(message) => {
            let error = GatewayError::bad_request(message);
            record_early_failure(&state, started_at, &raw_model, "", "gemini", &source, &error);
            return gemini_error_response(&error);
        }
    };
    if !raw_model.is_empty() {
        if let Some(object) = chat_body.as_object_mut() {
            object.insert("model".to_string(), Value::String(raw_model.clone()));
        }
    }
    let has_messages = chat_body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty());
    if !has_messages {
        let error = GatewayError::bad_request("contents 必须包含至少一条消息");
        record_early_failure(&state, started_at, &raw_model, "", "gemini", &source, &error);
        return gemini_error_response(&error);
    }

    let client_reasoning = pipeline::client_reasoning_of(&chat_body);
    let requested_model =
        match super::request_prepare::resolve_model(&state, &mut chat_body, scope.as_ref()).await {
            Ok(model) => model,
            Err(error) => {
                record_early_failure(
                    &state,
                    started_at,
                    &raw_model,
                    &client_reasoning,
                    "gemini",
                    &source,
                    &error,
                );
                return gemini_error_response(&error);
            }
        };

    let user_agent = pipeline::user_agent_of(&headers);
    logging::verbose(
        "[Model]",
        &format!(
            "← POST {safe_path} model={} stream={stream} sse={is_sse} bytes={} ua={user_agent}",
            if requested_model.is_empty() {
                "(未指定)"
            } else {
                &requested_model
            },
            body.len(),
        ),
    );
    pipeline::write_debug_files(&body, "POST", &safe_path, &user_agent);
    let dedupe_key = pipeline::sha256_hex(&body);
    let raw_request = pipeline::capture_raw_body(&body);
    drop(body);

    let telemetry = Arc::new(RequestTelemetry::with_model_key(
        key_source.map(|Extension(source)| source),
    ));
    telemetry.capture_prompt_request(&source, &raw_model);
    let telemetry_id = telemetry.snapshot().id;
    super::request_prepare::record_started(
        state.request_stats(),
        &telemetry_id,
        started_at,
        &requested_model,
        &raw_model,
        &client_reasoning,
        "gemini",
        &source,
        false,
    )
    .await;
    telemetry.set_live_sink(pipeline::live_row_sink(
        state.request_stats(),
        telemetry_id.clone(),
        started_at,
    ));
    if let Some(token) = cancellation::register(&telemetry_id) {
        telemetry.set_cancel_token(token);
    }
    let mut guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);

    let continuation = continuation::plan().map(|max_rounds| Continuation {
        service: state.upstream().clone(),
        base_body: chat_body.clone(),
        stream,
        client_headers: headers.clone(),
        telemetry: telemetry.clone(),
        allowed_providers: scope.clone(),
        max_rounds,
    });
    let outcome = Box::pin(state.upstream().forward_native(
        ForwardRequest {
            body: chat_body,
            stream,
            dedupe_key,
            client_headers: headers,
            telemetry: telemetry.clone(),
            allowed_providers: scope,
            pinned_account: None,
            ignore_model_gate: false,
            proxy_override: None,
        },
        native,
    ))
    .await;
    let outcome = match (continuation, outcome) {
        (Some(context), Ok(ForwardOutcome::Native(response))) => {
            context
                .telemetry
                .note_attempt_notice("同协议原生转发不自动拼接续写，保留上游原始结束原因与签名");
            Ok(ForwardOutcome::Native(response))
        }
        (Some(context), Ok(ForwardOutcome::Stream { status, stream })) => Ok(
            ForwardOutcome::Stream {
                status,
                stream: context.stream(stream),
            },
        ),
        (Some(context), Ok(ForwardOutcome::Completion { body })) => Ok(
            ForwardOutcome::Completion {
                body: context.complete(body).await,
            },
        ),
        (_, result) => result,
    };

    let context = RecordContext {
        stats: state.request_stats(),
        telemetry,
        started_at,
        model: requested_model.clone(),
        client_model: raw_model,
        client_reasoning,
        client_protocol: "gemini".to_string(),
        status: 200,
        raw_request,
        raw_response: None,
        is_test: false,
        is_stream: stream,
        source,
    };

    match outcome {
        Ok(ForwardOutcome::Native(response)) => {
            if stream && !is_sse {
                let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::OK);
                let mut context = RecordContext {
                    status: i64::from(status.as_u16()),
                    ..context
                };
                match response.body {
                    NativeBody::Stream(source) => {
                        let array_stream = gemini::json_array_stream(source);
                        let recorded = RecordingStream::with_terminals(
                            array_stream,
                            context,
                            pipeline::terminal::GEMINI,
                        );
                        guard.handoff();
                        let mut result = json_stream_response(status, Box::new(recorded));
                        result.headers_mut().extend(response.headers);
                        return result;
                    }
                    NativeBody::Json(body) => {
                        let wrapped = if body.is_array() { body } else { json!([body]) };
                        context.is_stream = false;
                        context.raw_response = pipeline::capture_raw_json(&wrapped);
                        pipeline::record_entry(&context, None);
                        guard.complete();
                        let mut result = json_response(wrapped);
                        *result.status_mut() = status;
                        result.headers_mut().extend(response.headers);
                        return result;
                    }
                }
            }
            native_response::respond(response, context, &mut guard)
        }
        Ok(ForwardOutcome::Stream {
            status,
            stream: source,
        }) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext {
                status: i64::from(status.as_u16()),
                ..context
            };
            if stream {
                let sse_stream = Box::new(GeminiTransformedStream::new(source, &requested_model));
                let out_stream: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin> =
                    if is_sse {
                        sse_stream
                    } else {
                        gemini::json_array_stream(sse_stream)
                    };
                let recorded = RecordingStream::with_terminals(
                    out_stream,
                    context,
                    pipeline::terminal::GEMINI,
                );
                guard.handoff();
                return if is_sse {
                    sse_response_with_keepalive(status, Box::new(recorded), false)
                } else {
                    json_stream_response(status, Box::new(recorded))
                };
            }
            let mut collector = gemini::GeminiChatCollector::new();
            super::protocol::collect_stream(source, &context.telemetry, &mut |chunk| {
                collector.push(chunk)
            })
            .await;
            collector.finish();
            let body = collector.into_response(&requested_model);
            let context = RecordContext {
                raw_response: pipeline::capture_raw_json(&body),
                ..context
            };
            pipeline::record_entry(&context, None);
            guard.complete();
            json_response(body)
        }
        Ok(ForwardOutcome::Completion { body: chat }) => {
            let response = gemini::gemini_from_chat(&chat, &requested_model);
            let context = RecordContext {
                raw_response: pipeline::capture_raw_json(&response),
                ..context
            };
            pipeline::record_entry(&context, None);
            guard.complete();
            if stream {
                if is_sse {
                    let frame = crate::server::core::protocol::chat_frame(&response);
                    let body = futures::stream::iter(vec![Ok::<_, io::Error>(frame)]);
                    return sse_response_with_keepalive(StatusCode::OK, Box::new(body), false);
                }
                return json_response(json!([response]));
            }
            json_response(response)
        }
        Err(error) => {
            let message = error.message.clone();
            logging::console_line("[Model]", &format!("❌ {message}"));
            let response = error_response(context, &error, |status, error| {
                if let Some(response) =
                    native_response::error_response(WireProtocol::Gemini, status, error)
                {
                    return response;
                }
                gemini_error_response_with_status(status, error)
            });
            guard.complete();
            response
        }
    }
}

fn gemini_model_view(item: &Value) -> Value {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let display = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_string();
    let input_limit = item
        .get("maxInputTokens")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .unwrap_or(1_048_576);
    let output_limit = item
        .get("maxOutputTokens")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .unwrap_or(65_536);
    json!({
        "name": format!("models/{id}"),
        "baseModelId": id,
        "version": "001",
        "displayName": display,
        "description": "",
        "inputTokenLimit": input_limit,
        "outputTokenLimit": output_limit,
        "supportedGenerationMethods": ["generateContent", "streamGenerateContent", "countTokens"],
    })
}

fn json_stream_response(
    status: StatusCode,
    stream: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
) -> Response {
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

struct GeminiTransformedStream {
    source: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
    machine: gemini::GeminiStream,
    pending: VecDeque<Result<Bytes, io::Error>>,
    ended: bool,
}

impl GeminiTransformedStream {
    fn new(
        source: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
        model: &str,
    ) -> Self {
        Self {
            source,
            machine: gemini::GeminiStream::new(model),
            pending: VecDeque::new(),
            ended: false,
        }
    }
}

impl Stream for GeminiTransformedStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.as_mut().get_mut();
        loop {
            if let Some(item) = this.pending.pop_front() {
                return Poll::Ready(Some(item));
            }
            if this.ended {
                return Poll::Ready(None);
            }
            match this.source.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    for frame in this.machine.push(&chunk) {
                        this.pending.push_back(Ok(frame));
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    this.ended = true;
                    this.pending.push_back(Err(error));
                }
                Poll::Ready(None) => {
                    this.ended = true;
                    for frame in this.machine.finish() {
                        this.pending.push_back(Ok(frame));
                    }
                }
            }
        }
    }
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    let query = query?;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k.eq_ignore_ascii_case(key) {
            return Some(v.into_owned());
        }
    }
    None
}

/// 路径段百分号解码（不把 `+` 误转成空格；非法序列原样保留）。
fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
