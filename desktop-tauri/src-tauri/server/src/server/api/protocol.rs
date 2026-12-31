//! Responses 与 Anthropic 入口共用选路、鉴权和记账。
//! 原生请求与 Chat 路由投影分开保存：自定义上游协议相同时双向原生转发，
//! 其余上游沿用 Chat 转换链。只有转换链统一请求流式并在本地聚合。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::compact_routing::{self, RequestFormat};
use crate::server::core::safeguards;
use crate::server::core::title_routing;
use crate::server::core::key_scope::KeyScope;
use crate::server::core::protocol::{anthropic, responses, native::{NativeRequest, WireProtocol}};

pub(super) mod native_response;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::continuation::{self, Continuation};
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::config;
use crate::server::errors::GatewayError;
use crate::server::logging;
use crate::server::ServerState;

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{
    self, error_response, json_response, record_early_failure, sse_response, RecordContext,
};
use super::queued_sse;

/// 把请求体解析成 JSON 对象（失败给 400 + 记账）。
///
/// `client` 由调用方从请求头判好带入（早失败也要能看出「是谁发来的」，
/// 见 `record_early_failure` 的说明）。
fn parse_object(
    state: &ServerState,
    started_at: i64,
    path: &str,
    client_protocol: &str,
    body: &Bytes,
    source: &crate::server::request_stats::RequestSource,
) -> Result<Value, Response> {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let Some(payload) = parsed.filter(Value::is_object) else {
        let error = GatewayError::bad_request("请求体必须是 JSON 对象");
        record_early_failure(state, started_at, "", "", client_protocol, source, &error);
        logging::verbose("[Model]", &format!("← POST {path} 请求体不是 JSON 对象"));
        return Err(error.payload_response());
    };
    Ok(payload)
}

/// 一次转发的公共前半段：把已解析的 Chat 形态请求体交给转发层。
///
/// `telemetry` 由**调用方**创建（with_id 生成关联 id）后传入：进行中行
/// （`record_started`）要在转发开始前插入，而插入点需要 id 与模型名 ——
/// 那两样都只在 endpoint 手里，所以槽位的创建也上移到 endpoint
/// （与 `/v1/chat/completions` 的结构对齐）。
///
/// `scope` 是本次请求命中的网关 Key 的限制（R9，`None` = 不限制）：
/// **提供商**那一半进转发层（选路时按承载家过滤），**模型**那一半在调用方
/// 的 `pipeline::resolve_model` 里已经判过（见那里的说明 —— 两者分工不同：
/// 模型是入口校验，提供商是选路过滤）。
async fn forward_chat(
    state: &ServerState,
    payload: Value,
    native: NativeRequest,
    client_headers: &HeaderMap,
    stream: bool,
    dedupe_key: String,
    scope: Option<KeyScope>,
    telemetry: Arc<RequestTelemetry>,
) -> Result<ForwardOutcome, GatewayError> {
    // 自动续写的上下文（开关 `autoContinue` **默认关**，关着时不做任何 clone）。
    // 放在这条公共前半段里是有意的：两个协议入口都走这里，而此刻 `payload`
    // 已经是 **Chat 形态**（`chat_from_responses` / `chat_from_anthropic` 之后），
    // 续写要追加的 assistant / user 两个回合只在 Chat 形态上有定义 ——
    // 到下游协议那层再拼就把同一条判据写成了两份。
    let continuation = continuation::plan().map(|max_rounds| Continuation {
        service: state.upstream().clone(),
        base_body: payload.clone(),
        stream,
        client_headers: client_headers.clone(),
        telemetry: telemetry.clone(),
        allowed_providers: scope.clone(),
        max_rounds,
    });
    let outcome = state
        .upstream()
        .forward_native(ForwardRequest {
            body: payload,
            stream,
            dedupe_key,
            client_headers: client_headers.clone(),
            telemetry: telemetry.clone(),
            allowed_providers: scope,
            // 两个协议入口都不是模型测试：不钉账号，走全局优先级队列
            pinned_account: None,
            // 关闭的模型对生产请求保持「模型已在网关中关闭」（`ignore_model_gate`
            // 是模型测试的直达跳，见 `ForwardRequest` 的说明）
            ignore_model_gate: false,
            proxy_override: None,
        }, native)
        .await;
    // 续写包装：流式在下游状态机接手之前把整条流换掉（终止帧必须在
    // `ResponsesStream` / `AnthropicStream` 看到它之前就压住，否则机器会提前
    // 收尾、后续轮的内容整段被丢）；非流式则在这里把聚合体问完整。
    match (continuation, outcome) {
        (Some(context), Ok(ForwardOutcome::Native(response))) => {
            context.telemetry.note_attempt_notice("同协议原生转发不自动拼接续写，保留上游原始结束原因与签名");
            Ok(ForwardOutcome::Native(response))
        }
        (Some(context), Ok(ForwardOutcome::Stream { status, stream })) => {
            Ok(ForwardOutcome::Stream { status, stream: context.stream(stream) })
        }
        (Some(context), Ok(ForwardOutcome::Completion { body })) => {
            Ok(ForwardOutcome::Completion { body: context.complete(body).await })
        }
        (_, result) => result,
    }
}

// ─── POST /v1/responses ─────────────────────────────────────

/// 单轮内部调用的取消句柄（供 `responses_ws` 在客户端断线时主动叫停上游）。
///
/// 同时记录 `request_id` 与对应的 `CancelToken`：
///   - 响应流已交接给下游时，按 `request_id` 触发全局取消并直接置位令牌，
///     立即唤醒 `CancellableStream` 与后台上游任务；
///   - 响应尚未产出前断线时，调用方先丢弃 handler future（让 `DisconnectGuard`
///     按「客户端断开连接」正确落账），再置位令牌确保派生的后台任务同步停止。
pub(super) struct TurnCancelHandle {
    state: std::sync::Mutex<(bool, Option<String>, Option<Arc<cancellation::CancelToken>>)>,
}

impl TurnCancelHandle {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: std::sync::Mutex::new((false, None, None)),
        })
    }

    fn bind(&self, request_id: String, token: Arc<cancellation::CancelToken>) {
        let already_cancelled = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.1 = Some(request_id.clone());
            guard.2 = Some(token.clone());
            guard.0
        };
        if already_cancelled {
            let _ = cancellation::cancel(&request_id);
            token.cancel();
        }
    }

    pub(super) fn cancel(&self) {
        let (request_id, token) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0 = true;
            (guard.1.clone(), guard.2.clone())
        };
        if let Some(id) = request_id {
            let _ = cancellation::cancel(&id);
        }
        if let Some(token) = token {
            token.cancel();
        }
    }
}

/// POST /v1/responses
pub async fn responses_endpoint(
    State(state): State<ServerState>,
    headers: HeaderMap,
    // R9：中间件放进请求扩展的「命中 Key 的限制」（`None` = 不限制，见
    // `core::key_scope` 模块头）。用 `Option<Extension<_>>` 而不是裸
    // `Extension<_>` —— 后者在免鉴权模式下取不到会直接拒绝请求。
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    responses_endpoint_inner(state, headers, key_scope, key_identity, key_source, client_ip, body, None).await
}

/// 供 `responses_ws` 复用的可取消入口：在登记取消令牌时同步绑定给调用方。
pub(super) async fn responses_endpoint_cancellable(
    state: ServerState,
    headers: HeaderMap,
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
    cancel_handle: Arc<TurnCancelHandle>,
) -> Response {
    responses_endpoint_inner(
        state,
        headers,
        key_scope,
        key_identity,
        key_source,
        client_ip,
        body,
        Some(cancel_handle),
    )
    .await
}

async fn responses_endpoint_inner(
    state: ServerState,
    headers: HeaderMap,
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
    cancel_handle: Option<Arc<TurnCancelHandle>>,
) -> Response {
    let scope = key_scope.map(|Extension(scope)| scope);
    let started_at = logging::now_ms();
    // 请求来源客户端（UA 识别，见 `core::client`）：早失败路径与收尾记账共用
    let source = pipeline::request_source(&headers, key_identity, client_ip);
    // 协议兼容只看严格客户端识别，不跟随报表规则或来源声明。
    let reasoning_collapse = source.behavior_client == crate::server::core::client::CLIENT_CODEX
        && config::third_party_reasoning_collapse();
    let path = "/v1/responses";
    let raw = match parse_object(&state, started_at, path, "responses", &body, &source) {
        Ok(value) => value,
        Err(response) => return response,
    };
    // 协议翻译前识别，保留原始文本块边界。
    let compact_client = compact_routing::client_for_request(&source.behavior_client, &raw, RequestFormat::Responses);
    // 标题请求在原始体上判（Responses 的 input 数组形态），且只在不命中压缩时判。
    let special = if compact_client.is_some() {
        super::request_prepare::SpecialRoute::compact(compact_client)
    } else {
        super::request_prepare::SpecialRoute::title(title_routing::client_for_request(
            &source.behavior_client, &headers, &raw, true))
    };
    // 原始请求体留一份：回程要用它回显请求侧字段（instructions / tools / …），
    // 而下面会把 payload 改写成 Chat 形态
    let original = raw.clone();
    // 下游等级与下游模型名同一时机采集（读客户端**原始**体：reasoning.effort
    // 在协议翻译里会搬到 chat_body 的 reasoning_effort，值相同 —— 见
    // client_reasoning_of 的说明）
    let client_reasoning = pipeline::client_reasoning_of(&raw);
    let stream = raw.get("stream").and_then(Value::as_bool).unwrap_or(false);

    // Chat 投影服务选路与跨协议出口，原生请求另行保留。
    let (native, mut chat_body) = match NativeRequest::prepare(WireProtocol::Responses, raw.clone()) {
        Ok(body) => body,
        Err(message) => {
            let error = GatewayError::bad_request(message);
            record_early_failure(&state, started_at, &pipeline::model_field_text(&raw), &client_reasoning, "responses", &source, &error);
            return error.payload_response();
        }
    };
    // 空数组同样不是可用的对话：`messages_from_input` 在既无 instructions
    // 也无 input 时返回空表，放过去只会让上游用自家文案拒绝 —— 实测豆包
    // 通道回的是「messages 必须包含消息」，客户端看到的是提供商内部表述。
    let has_messages = chat_body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty());
    if !has_messages {
        let error = GatewayError::bad_request("input 必须能转换成对话消息");
        record_early_failure(&state, started_at, "", &client_reasoning, "responses", &source, &error);
        return error.payload_response();
    }

    // 模型解析走公共管道（默认模型回落 / 别名映射 / 目录校验）。
    // 第三参是这把 Key 的可用模型白名单（None = 不限制），同 /v1/chat/completions
    let requested_model = match super::request_prepare::resolve_client_model(&state, &mut chat_body, scope.as_ref(), special).await {
        Ok(model) => model,
        Err(error) => {
            record_early_failure(&state, started_at, &pipeline::model_field_text(&raw), &client_reasoning, "responses", &source, &error);
            return error.payload_response();
        }
    };
    let user_agent = pipeline::user_agent_of(&headers);
    logging::verbose(
        "[Model]",
        &format!(
            "← POST {path} model={} stream={stream} bytes={} ua={user_agent}",
            if requested_model.is_empty() { "(未指定)" } else { &requested_model },
            body.len(),
        ),
    );
    pipeline::write_debug_files(&body, "POST", path, &user_agent);
    let dedupe_key = pipeline::sha256_hex(&body);
    let raw_request = pipeline::capture_raw_body(&body);
    drop(body);

    // 上游恒走流式（理由见模块头）
    // scope 的**提供商**那一半进转发层（选路时按承载家过滤）；
    // 模型那一半已在上面判过（分工见 forward_chat 的说明）。
    // telemetry 在这里创建（不再由 forward_chat 代建）：进行中行要在
    // 转发开始前插入，见下方 record_started。
    let telemetry = Arc::new(RequestTelemetry::with_model_key(key_source.map(|Extension(source)| source)));
    telemetry.note_downstream_request_id(&headers);
    let client_model = pipeline::model_field_text(&raw);
    telemetry.capture_prompt_request(&source, &client_model);
    // 「进行中」行（与 /v1/chat/completions 同一处时点：模型解析成功、
    // 转发开始前；生命周期见 `RequestStats::record_started`）
    let telemetry_id = telemetry.snapshot().id;
    super::request_prepare::record_started(
        state.request_stats(),
        &telemetry_id,
        started_at,
        &requested_model,
        &client_model,
        &client_reasoning,
        "responses",
        &source,
        false,
    ).await;
    // 在途回写（与 /v1/chat/completions 同一处时点与理由，见
    // `pipeline::live_row_sink`）
    telemetry.set_live_sink(pipeline::live_row_sink(
        state.request_stats(),
        telemetry_id.clone(),
        started_at,
    ));
    // 手动终止的取消令牌 + 断线兜底守卫（与 /v1/chat/completions 同一处时点
    // 与同一套语义：登记后详情页可终止这条请求；handler 被 axum 取消时
    // 由守卫的 Drop 补 408 终态。三条出口见下面的 complete / handoff）
    if let Some(token) = cancellation::register(&telemetry_id) {
        if let Some(handle) = cancel_handle.as_ref() {
            handle.bind(telemetry_id.clone(), token.clone());
        }
        telemetry.set_cancel_token(token);
    }
    let guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    let context = RecordContext {
        stats: state.request_stats(),
        telemetry: telemetry.clone(),
        started_at,
        model: requested_model.clone(),
        // 下游原始名取自客户端原始请求体（转换前的 model 字段）
        client_model,
        client_reasoning,
        client_protocol: "responses".to_string(),
        status: 200,
        // 下游原始请求体：客户端发来的那一份（协议翻译前）——仅调试模式
        // 开启时采集（`capture_raw_body`）。响应侧非流式在聚合完成后补，
        // 流式由 RecordingStream 在流结束时定稿
        raw_request,
        raw_response: None,
        // 真实流量：不是模型测试（见 `RecordContext::is_test`）
        is_test: false,
        is_stream: stream,
        // 来源客户端：入口判好带进来（见 `RecordContext::client`）
        source,
    };
    // 仅 HTTP SSE 入口启用延迟抢先响应；WebSocket（cancel_handle.is_some()）绝不接入。
    let keepalive_interval = (stream && cancel_handle.is_none())
        .then(config::stream_keepalive_interval)
        .flatten();
    let prepare_fut: queued_sse::PrepareFuture<_> = Box::pin(async move {
        let outcome = Box::pin(forward_chat(
            &state,
            chat_body,
            native,
            &headers,
            stream,
            dedupe_key,
            scope,
            telemetry.clone(),
        ))
        .await;
        let outcome = Box::pin(pipeline::catpaw_output::converted_outcome(
            outcome,
            &telemetry,
            &original,
            &requested_model,
            stream,
            true,
            reasoning_collapse,
        ))
        .await;
        (outcome, guard, context, original, requested_model)
    });
    if let Some(interval) = keepalive_interval {
        return queued_sse::respond_or_queue(
            interval,
            prepare_fut,
            move |ready| finish_responses_fast(ready, true, reasoning_collapse),
            move |ready| finish_responses_late(ready, reasoning_collapse),
        )
        .await;
    }
    let ready = prepare_fut.await;
    if stream {
        return finish_responses_fast(ready, true, reasoning_collapse);
    }
    finish_responses_non_stream(ready, reasoning_collapse).await
}

type PreparedResponses = (
    Result<Result<ForwardOutcome, GatewayError>, Response>,
    DisconnectGuard,
    RecordContext,
    Value,
    String,
);

fn finish_responses_fast(
    (outcome, mut guard, context, original, requested_model): PreparedResponses,
    stream: bool,
    reasoning_collapse: bool,
) -> Response {
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(response) => {
            pipeline::record_entry(
                &RecordContext { status: i64::from(response.status().as_u16()), ..context },
                None,
            );
            guard.complete();
            return response;
        }
    };
    match outcome {
        Ok(ForwardOutcome::Native(response)) => native_response::respond(response, context, &mut guard),
        Ok(ForwardOutcome::Stream { status, stream: source }) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext { status: i64::from(status.as_u16()), ..context };
            let mut machine =
                responses::ResponsesStream::new(&requested_model, &original, reasoning_collapse);
            let transformed = pipeline::transformed_stream(
                source,
                context,
                pipeline::terminal::RESPONSES,
                move |input| match input {
                    pipeline::TransformInput::Chunk(chunk) => machine.push(chunk),
                    pipeline::TransformInput::Eof => machine.finish(),
                },
            );
            // 收尾移交给响应流（守卫不再兜底；令牌保持登记到流结束）
            guard.handoff();
            sse_response(status, transformed)
        }
        Ok(ForwardOutcome::Completion { body: chat }) => {
            // 上游走了聚合路径（本不该发生：我们恒要流式，但 CatPaw 等
            // 有状态适配器可能直接给 Completion）。照样翻译，不丢请求。
            let response = responses::responses_from_chat(
                &chat,
                &requested_model,
                &original,
                reasoning_collapse,
            );
            let context = RecordContext {
                raw_response: pipeline::capture_raw_json(&response),
                ..context
            };
            pipeline::record_entry(&context, None);
            // 记账已完成：解除断线兜底并注销取消令牌
            guard.complete();
            // 下游要流式（WS 入口恒为 true）：把聚合体补成 SSE 事件序列。
            // 直接回 JSON 的话，WS 层只看到 200 + application/json，无法区分
            // 「成功但没流」和「错误响应」，整轮结果与历史都会丢。
            if stream {
                let frames = responses::completion_events(&response);
                let body = futures::stream::iter(frames.into_iter().map(Ok::<_, std::io::Error>));
                return sse_response(StatusCode::OK, Box::new(body));
            }
            json_response(response)
        }
        Err(error) => {
            let message = error.message.clone();
            // 只在终端：`error_response` 会把同一条 message 记进请求日志
            // （见 `api::chat` 同名分支的说明）。
            logging::console_line("[Model]", &format!("❌ {message}"));
            let response = error_response(context, &error, |status, error| {
                if let Some(response) = native_response::error_response(WireProtocol::Responses, status, error) {
                    return response;
                }
                let code = anthropic::responses_error_code(status);
                let mut mapped = GatewayError::with_status(i32::from(status), error.message.clone())
                    .with_code(code)
                    .with_optional_reason(error.reason.clone());
                if let Some(seconds) = error.retry_after_secs {
                    mapped = mapped.with_retry_after_seconds(seconds);
                }
                mapped.payload_response()
            });
            // 记账已完成（含手动终止的 408）：解除兜底并注销令牌
            guard.complete();
            response
        }
    }
}

async fn finish_responses_non_stream(
    (outcome, mut guard, context, original, requested_model): PreparedResponses,
    reasoning_collapse: bool,
) -> Response {
    if let Ok(Ok(ForwardOutcome::Stream { status, stream: source })) = outcome {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
        let context = RecordContext { status: i64::from(status.as_u16()), ..context };
        // 下游要非流式：内部收流，聚合成本协议的 JSON
        let mut collector = responses::ResponsesCollector::new();
        let received =
            collect_stream(source, &context.telemetry, &mut |chunk| collector.push(chunk)).await;
        collector.finish();
        let body = collector.into_response(&requested_model, &original, reasoning_collapse && received);
        // 响应正文在记账前定稿（完整 JSON 文本；序列化失败或调试模式
        // 关着给 None，见 `capture_raw_json`）
        let context = RecordContext {
            raw_response: pipeline::capture_raw_json(&body),
            ..context
        };
        pipeline::record_entry(&context, None);
        // 记账已完成：解除断线兜底并注销取消令牌
        guard.complete();
        return json_response(body);
    }
    finish_responses_fast((outcome, guard, context, original, requested_model), false, reasoning_collapse)
}

fn finish_responses_late(
    (outcome, mut guard, context, original, requested_model): PreparedResponses,
    reasoning_collapse: bool,
) -> queued_sse::LateSseResult {
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(response) => {
            pipeline::record_entry(
                &RecordContext { status: i64::from(response.status().as_u16()), ..context },
                None,
            );
            guard.complete();
            return queued_sse::catpaw_late_result(WireProtocol::Responses, response);
        }
    };
    match outcome {
        Ok(ForwardOutcome::Native(response)) => {
            native_response::respond_late(response, context, &mut guard)
        }
        Ok(ForwardOutcome::Stream { status, stream: source }) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext { status: i64::from(status.as_u16()), ..context };
            let mut machine =
                responses::ResponsesStream::new(&requested_model, &original, reasoning_collapse);
            let transformed = pipeline::transformed_stream(
                source,
                context,
                pipeline::terminal::RESPONSES,
                move |input| match input {
                    pipeline::TransformInput::Chunk(chunk) => machine.push(chunk),
                    pipeline::TransformInput::Eof => machine.finish(),
                },
            );
            guard.handoff();
            queued_sse::LateSseResult::Stream(transformed)
        }
        Ok(ForwardOutcome::Completion { body: chat }) => {
            let response = responses::responses_from_chat(
                &chat,
                &requested_model,
                &original,
                reasoning_collapse,
            );
            let context = RecordContext {
                raw_response: pipeline::capture_raw_json(&response),
                ..context
            };
            pipeline::record_entry(&context, None);
            guard.complete();
            queued_sse::LateSseResult::Frames(responses::completion_events(&response))
        }
        Err(error) => {
            let status = i64::from(error.http_status().as_u16());
            let message = error.message.clone();
            logging::console_line("[Model]", &format!("❌ {message}"));
            pipeline::record_entry(&RecordContext { status, ..context }, Some(message.clone()));
            guard.complete();
            queued_sse::LateSseResult::ErrorFrames(queued_sse::error_frames(
                WireProtocol::Responses,
                &message,
            ))
        }
    }
}

// ─── POST /v1/messages ──────────────────────────────────────

/// POST /v1/messages
pub async fn messages_endpoint(
    State(state): State<ServerState>,
    headers: HeaderMap,
    // R9：同 responses_endpoint（`Option` + 取不到 = 不限制）
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    messages_endpoint_inner(state, headers, key_scope, key_identity, key_source, client_ip, body, false).await
}

/// POST /claude-desktop/v1/messages —— Claude Desktop 3P 专用入口：
/// 先剥离 `[1m]` 后缀并无状态解码 `claude-*-a2a-<hex>x` 安全路由 ID，必要时为内置辅助角色做
/// Key 权限内回退，其余协议翻译、选路、计费与记账完全复用 `/v1/messages`。
pub(crate) async fn claude_desktop_messages_endpoint(
    State(state): State<ServerState>,
    headers: HeaderMap,
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    messages_endpoint_inner(state, headers, key_scope, key_identity, key_source, client_ip, body, true).await
}

async fn messages_endpoint_inner(
    state: ServerState,
    mut headers: HeaderMap,
    key_scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
    desktop_mode: bool,
) -> Response {
    let scope = key_scope.map(|Extension(scope)| scope);
    let started_at = logging::now_ms();
    // 请求来源客户端（专用入口 / UA 识别，见 `core::client`）：早失败路径与收尾记账共用
    let path = if desktop_mode { "/claude-desktop/v1/messages" } else { "/v1/messages" };
    let source = pipeline::request_source_at(
        &headers,
        if desktop_mode { path } else { "" },
        key_identity,
        client_ip,
    );
    let mut raw = match parse_object(&state, started_at, path, "anthropic", &body, &source) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if desktop_mode {
        let raw_model = pipeline::model_field_text(&raw);
        if !raw_model.is_empty() {
            let store = state.store().clone();
            let scope_clone = scope.clone();
            let raw_model_owned = raw_model.clone();
            if let Ok((resolved, used_fallback)) = crate::server::core::blocking::run(move || {
                crate::server::core::claude_desktop_models::normalize_desktop_request_model(
                    &raw_model_owned,
                    &store,
                    scope_clone.as_ref(),
                )
            }).await {
                if !resolved.is_empty() && resolved != raw_model {
                    if let Some(obj) = raw.as_object_mut() {
                        obj.insert("model".to_string(), Value::String(resolved.clone()));
                    }
                    if used_fallback {
                        logging::verbose(
                            "[ClaudeDesktop]",
                            &format!("辅助模型 {raw_model} 未在当前目录中，已回退到 {resolved}"),
                        );
                    }
                }
            }
        }
    }
    let stream = raw.get("stream").and_then(Value::as_bool).unwrap_or(false);

    let compact_client = compact_routing::client_for_request(&source.behavior_client, &raw, RequestFormat::Anthropic);
    // 标题请求在原始体上判（Anthropic 的 content 块形态），只在不命中压缩时判。
    let special = if compact_client.is_some() {
        super::request_prepare::SpecialRoute::compact(compact_client)
    } else {
        super::request_prepare::SpecialRoute::title(title_routing::client_for_request(
            &source.behavior_client, &headers, &raw, false))
    };
    // Claude Code Auto mode 服务器端安全检查：默认关闭；开启且命中 dangerous_tool_use 时
    // 剥离请求体 safeguards 与 anthropic-beta 中的 dangerous-tool-use-2026-09-03，
    // 保留其余 beta 标记，待上游响应完成后再调用分类器注入 safeguard_results。
    let safeguard_plan = safeguards::prepare_request(
        &mut raw,
        &mut headers,
        state.upstream().clone(),
        scope.clone(),
    );
    // 协议翻译
    let (native, mut chat_body) = match NativeRequest::prepare(WireProtocol::Anthropic, raw.clone()) {
        Ok(body) => body,
        Err(message) => {
            let error = GatewayError::bad_request(message);
            record_early_failure(&state, started_at, &pipeline::model_field_text(&raw), "", "anthropic", &source, &error);
            return anthropic_error_response(&error);
        }
    };
    // 第三参是这把 Key 的可用模型白名单（None = 不限制），与另两条入口同源。
    // 下游等级从**翻译后的 chat 体**读：Anthropic 的 thinking/output_config →
    // reasoning_effort 是网关自己的映射（anthropic_effort），比通用并集链更准
    let client_reasoning = pipeline::client_reasoning_of(&chat_body);
    let requested_model = match super::request_prepare::resolve_client_model(&state, &mut chat_body, scope.as_ref(), special).await {
        Ok(model) => model,
        Err(error) => {
            record_early_failure(&state, started_at, &pipeline::model_field_text(&raw), &client_reasoning, "anthropic", &source, &error);
            return anthropic_error_response(&error);
        }
    };
    let user_agent = pipeline::user_agent_of(&headers);
    logging::verbose(
        "[Model]",
        &format!(
            "← POST {path} model={} stream={stream} bytes={} ua={user_agent}",
            if requested_model.is_empty() { "(未指定)" } else { &requested_model },
            body.len(),
        ),
    );
    pipeline::write_debug_files(&body, "POST", path, &user_agent);
    let dedupe_key = pipeline::sha256_hex(&body);
    let raw_request = pipeline::capture_raw_body(&body);
    drop(body);

    // scope 的**提供商**那一半进转发层（选路时按承载家过滤）；
    // 模型那一半已在上面判过（分工见 forward_chat 的说明）。
    // telemetry 在这里创建（与 responses_endpoint 同理：进行中行要在
    // 转发开始前插入）
    let telemetry = Arc::new(RequestTelemetry::with_model_key(key_source.map(|Extension(source)| source)));
    telemetry.note_downstream_request_id(&headers);
    let client_model = pipeline::model_field_text(&raw);
    telemetry.capture_prompt_request(&source, &client_model);
    // 流式 `message_start` 的输入锚点：上游 usage 要等流末尾那帧才到，先按
    // 请求体估算一个（口径同 `/v1/messages/count_tokens`，见 issue #437）。
    // 必须在这里算 —— `chat_body` 下面会被 move 进 `forward_chat`。
    let input_estimate = anthropic::estimate_tokens_for_body(&chat_body);
    // 「进行中」行（与 /v1/chat/completions 同一处时点：模型解析成功、
    // 转发开始前；生命周期见 `RequestStats::record_started`）
    let telemetry_id = telemetry.snapshot().id;
    super::request_prepare::record_started(
        state.request_stats(),
        &telemetry_id,
        started_at,
        &requested_model,
        &client_model,
        &client_reasoning,
        "anthropic",
        &source,
        false,
    ).await;
    // 在途回写（与 /v1/chat/completions 同一处时点与理由，见
    // `pipeline::live_row_sink`）
    telemetry.set_live_sink(pipeline::live_row_sink(
        state.request_stats(),
        telemetry_id.clone(),
        started_at,
    ));
    // 手动终止的取消令牌 + 断线兜底守卫（与 /v1/chat/completions 同一处时点
    // 与同一套语义：登记后详情页可终止这条请求；handler 被 axum 取消时
    // 由守卫的 Drop 补 408 终态。三条出口见下面的 complete / handoff）
    if let Some(token) = cancellation::register(&telemetry_id) {
        telemetry.set_cancel_token(token);
    }
    let guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    let context = RecordContext {
        stats: state.request_stats(),
        telemetry: telemetry.clone(),
        started_at,
        model: requested_model.clone(),
        // 下游原始名取自客户端原始请求体（转换前的 model 字段）
        client_model,
        client_reasoning,
        client_protocol: "anthropic".to_string(),
        status: 200,
        // 下游原始请求体：客户端发来的那一份（协议翻译前）——仅调试模式
        // 开启时采集（`capture_raw_body`）。响应侧非流式在聚合完成后补，
        // 流式由 RecordingStream 在流结束时定稿
        raw_request,
        raw_response: None,
        // 真实流量：不是模型测试（见 `RecordContext::is_test`）
        is_test: false,
        is_stream: stream,
        // 来源客户端：入口判好带进来（见 `RecordContext::client`）
        source,
    };
    let keepalive_interval = stream.then(config::stream_keepalive_interval).flatten();
    let prepare_fut: queued_sse::PrepareFuture<_> = Box::pin(async move {
        let outcome = Box::pin(forward_chat(
            &state,
            chat_body,
            native,
            &headers,
            stream,
            dedupe_key,
            scope,
            telemetry.clone(),
        ))
        .await;
        let outcome = match Box::pin(pipeline::catpaw_output::converted_outcome(
            outcome,
            &telemetry,
            &raw,
            &requested_model,
            stream,
            false,
            false,
        ))
        .await
        {
            Ok(outcome) => outcome,
            Err(response) => {
                return (PreparedMessages::CatPaw(response), guard, context, requested_model, None);
            }
        };
        let (prepared, safeguard_plan) = match outcome {
            Ok(ForwardOutcome::Native(mut response)) => {
                if let Some(plan) = safeguard_plan {
                    let is_ok = (200..300).contains(&response.status);
                    if is_ok && response.protocol == WireProtocol::Anthropic {
                        match &mut response.body {
                            crate::server::core::upstream::native::NativeBody::Json(body) => {
                                Box::pin(plan.inject_non_streaming(body)).await;
                            }
                            crate::server::core::upstream::native::NativeBody::Stream(_) => {
                                if let crate::server::core::upstream::native::NativeBody::Stream(source) = std::mem::replace(
                                    &mut response.body,
                                    crate::server::core::upstream::native::NativeBody::Json(Value::Null),
                                ) {
                                    response.body = crate::server::core::upstream::native::NativeBody::Stream(
                                        plan.wrap_anthropic_sse_stream(source),
                                    );
                                }
                            }
                        }
                    }
                }
                (PreparedMessages::Native(response), None)
            }
            Ok(ForwardOutcome::Stream { status, stream: source }) => {
                (PreparedMessages::Stream { status, stream: source }, safeguard_plan)
            }
            Ok(ForwardOutcome::Completion { body: chat }) => {
                let mut response = anthropic::anthropic_from_chat(&chat, &requested_model);
                if let Some(plan) = safeguard_plan {
                    Box::pin(plan.inject_non_streaming(&mut response)).await;
                }
                (PreparedMessages::Completion(response), None)
            }
            Err(error) => (PreparedMessages::Error(error), None),
        };
        (prepared, guard, context, requested_model, safeguard_plan)
    });
    if let Some(interval) = keepalive_interval {
        return queued_sse::respond_or_queue(
            interval,
            prepare_fut,
            move |ready| finish_messages_fast(ready, input_estimate),
            move |ready| finish_messages_late(ready, input_estimate),
        )
        .await;
    }
    let ready = prepare_fut.await;
    if stream {
        return finish_messages_fast(ready, input_estimate);
    }
    finish_messages_non_stream(ready).await
}

enum PreparedMessages {
    CatPaw(Response),
    Native(crate::server::core::upstream::native::NativeResponse),
    Stream { status: u16, stream: queued_sse::FrameStream },
    Completion(Value),
    Error(GatewayError),
}

type PreparedMessagesTuple = (
    PreparedMessages,
    DisconnectGuard,
    RecordContext,
    String,
    Option<safeguards::SafeguardPlan>,
);

fn finish_messages_fast(
    (prepared, mut guard, context, requested_model, safeguard_plan): PreparedMessagesTuple,
    input_estimate: i64,
) -> Response {
    match prepared {
        PreparedMessages::CatPaw(response) => {
            pipeline::record_entry(
                &RecordContext { status: i64::from(response.status().as_u16()), ..context },
                None,
            );
            guard.complete();
            response
        }
        PreparedMessages::Native(response) => native_response::respond(response, context, &mut guard),
        PreparedMessages::Stream { status, stream: source } => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext { status: i64::from(status.as_u16()), ..context };
            let mut machine = anthropic::AnthropicStream::new(&requested_model, Some(input_estimate));
            let transformed = pipeline::transformed_stream(
                source,
                context,
                pipeline::terminal::ANTHROPIC,
                move |input| match input {
                    pipeline::TransformInput::Chunk(chunk) => machine.push(chunk),
                    pipeline::TransformInput::Eof => machine.finish(),
                },
            );
            let transformed = match safeguard_plan {
                Some(plan) if status.is_success() => plan.wrap_anthropic_sse_stream(transformed),
                _ => transformed,
            };
            // 收尾移交给响应流（守卫不再兜底；令牌保持登记到流结束）
            guard.handoff();
            sse_response(status, transformed)
        }
        PreparedMessages::Completion(response) => {
            let context = RecordContext {
                raw_response: pipeline::capture_raw_json(&response),
                ..context
            };
            pipeline::record_entry(&context, None);
            // 记账已完成：解除断线兜底并注销取消令牌
            guard.complete();
            json_response(response)
        }
        PreparedMessages::Error(error) => {
            let message = error.message.clone();
            // 只在终端：`error_response` 会把同一条 message 记进请求日志
            // （见 `api::chat` 同名分支的说明）。
            logging::console_line("[Model]", &format!("❌ {message}"));
            let response = error_response(context, &error, |status, error| {
                if let Some(response) = native_response::error_response(WireProtocol::Anthropic, status, error) {
                    return response;
                }
                anthropic_error_response_with_status(status, error)
            });
            // 记账已完成（含手动终止的 408）：解除兜底并注销令牌
            guard.complete();
            response
        }
    }
}

async fn finish_messages_non_stream(
    (prepared, mut guard, context, requested_model, safeguard_plan): PreparedMessagesTuple,
) -> Response {
    if let PreparedMessages::Stream { status, stream: source } = prepared {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
        let context = RecordContext { status: i64::from(status.as_u16()), ..context };
        let mut collector = anthropic::AnthropicCollector::new();
        collect_stream(source, &context.telemetry, &mut |chunk| collector.push(chunk)).await;
        collector.finish();
        let mut body = collector.into_response(&requested_model);
        if let Some(plan) = safeguard_plan {
            if status.is_success() {
                Box::pin(plan.inject_non_streaming(&mut body)).await;
            }
        }
        // 响应正文在记账前定稿（完整 JSON 文本；序列化失败或调试模式
        // 关着给 None，见 `capture_raw_json`）
        let context = RecordContext {
            raw_response: pipeline::capture_raw_json(&body),
            ..context
        };
        pipeline::record_entry(&context, None);
        // 记账已完成：解除断线兜底并注销取消令牌
        guard.complete();
        return json_response(body);
    }
    finish_messages_fast((prepared, guard, context, requested_model, safeguard_plan), 0)
}

fn finish_messages_late(
    (prepared, mut guard, context, requested_model, safeguard_plan): PreparedMessagesTuple,
    input_estimate: i64,
) -> queued_sse::LateSseResult {
    match prepared {
        PreparedMessages::CatPaw(response) => {
            pipeline::record_entry(
                &RecordContext { status: i64::from(response.status().as_u16()), ..context },
                None,
            );
            guard.complete();
            queued_sse::catpaw_late_result(WireProtocol::Anthropic, response)
        }
        PreparedMessages::Native(response) => {
            native_response::respond_late(response, context, &mut guard)
        }
        PreparedMessages::Stream { status, stream: source } => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext { status: i64::from(status.as_u16()), ..context };
            let mut machine = anthropic::AnthropicStream::new(&requested_model, Some(input_estimate));
            let transformed = pipeline::transformed_stream(
                source,
                context,
                pipeline::terminal::ANTHROPIC,
                move |input| match input {
                    pipeline::TransformInput::Chunk(chunk) => machine.push(chunk),
                    pipeline::TransformInput::Eof => machine.finish(),
                },
            );
            let transformed = match safeguard_plan {
                Some(plan) if status.is_success() => plan.wrap_anthropic_sse_stream(transformed),
                _ => transformed,
            };
            guard.handoff();
            queued_sse::LateSseResult::Stream(transformed)
        }
        PreparedMessages::Completion(response) => {
            let context = RecordContext {
                raw_response: pipeline::capture_raw_json(&response),
                ..context
            };
            pipeline::record_entry(&context, None);
            guard.complete();
            queued_sse::LateSseResult::Frames(queued_sse::anthropic_completion_events(&response))
        }
        PreparedMessages::Error(error) => {
            let status = i64::from(error.http_status().as_u16());
            let message = error.message.clone();
            logging::console_line("[Model]", &format!("❌ {message}"));
            pipeline::record_entry(&RecordContext { status, ..context }, Some(message.clone()));
            guard.complete();
            queued_sse::LateSseResult::ErrorFrames(queued_sse::error_frames(
                WireProtocol::Anthropic,
                &message,
            ))
        }
    }
}

/// 把一条转发流收干（非流式聚合用）。
///
/// 上游流已经过 `ReasoningCoalescer`，所以这里拿到的字节就是标准 Chat SSE。
pub(super) async fn collect_stream(
    mut source: Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    telemetry: &RequestTelemetry,
    sink: &mut impl FnMut(&[u8]),
) -> bool {
    use futures::StreamExt;
    let mut timing = crate::server::core::upstream::stream_timing::StreamTimingTracker::new();
    while let Some(item) = source.next().await {
        match item {
            Ok(chunk) => {
                if !chunk.is_empty() {
                    telemetry.note_transport_frame();
                }
                if let Some(at) = timing.feed(&chunk) {
                    telemetry.note_first_content(at);
                }
                sink(&chunk);
            }
            // 部分内容保留，但接收失败不能用于推断最终回答阶段。
            Err(error) => {
                telemetry.commit_stream_timing(timing.finish());
                logging::verbose("[Model]", &format!("聚合时上游中断: {error}"));
                return false;
            }
        }
    }
    telemetry.commit_stream_timing(timing.finish());
    true
}

/// Anthropic 形态的错误响应（`{type:"error", error:{type, message}}`）
fn anthropic_error_response(error: &GatewayError) -> Response {
    anthropic_error_response_with_status(error.http_status().as_u16(), error)
}

fn anthropic_error_response_with_status(status: u16, error: &GatewayError) -> Response {
    let kind = anthropic::error_kind_for_status(status);
    let mut detail = serde_json::Map::new();
    detail.insert("type".to_string(), json!(kind));
    detail.insert("message".to_string(), json!(error.message));
    let retry_after = error.retry_after_secs.filter(|seconds| *seconds > 0);
    if let Some(reason) = &error.reason {
        detail.insert("reason".to_string(), json!(reason));
        if let Some(seconds) = retry_after {
            detail.insert("retry_after".to_string(), json!(seconds));
        }
    }
    let body = json!({
        "type": "error",
        "error": Value::Object(detail),
    });
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = json_response(body);
    *response.status_mut() = code;
    if let Some(seconds) = retry_after {
        if let Ok(value) = axum::http::HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
        }
    }
    response
}