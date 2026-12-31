//! 对话链路路由（对照 server.mjs 466-560、956-961 行逐条实现）。
//!
//!   POST /v1/chat/completions   protected（Node 版这条查 API Key）
//!   GET  /v1/models             public（Node 版这条**不查** API Key ——
//!                               它是只读探针，客户端启动时常在配 key 之前调用）
//!
//! 另外两条协议入口（`/v1/responses`、`/v1/messages`）在 `api::protocol` 里，
//! 它们与本文件共用 `api::pipeline` 的公共管道（模型解析 / 记账 / 响应构造），
//! 差异只在出入口的协议翻译（见 `core::protocol` 模块头）。
//!
//! ── handleModelRequest 的处理顺序（照抄，别调整）──────────────
//!   ① body 必须是 JSON 对象（400「请求体必须是 JSON 对象」）
//!   ② 必须有 messages 数组（400「缺少 messages 数组」）
//!   ③ verbose 日志：method/path/model/stream/msgs/bytes/ua
//!   ④ 调试落盘 {config_dir}/debug/last-request.json + .meta.txt（失败不影响请求）
//!   ⑤ 模型校验：未指定 → defaultModel → 目录 isDefault → 首项；
//!      点名的模型不在目录 → 400（带相近模型提示）
//!   ⑥ rememberRequestModel（默认值已填充完毕）
//!   ⑦ 转发：流式透传 / 非流式聚合
//!
//! ── 错误中途写出 ────────────────────────────────────────────
//! 转发失败时：headers 还没发出 → errorPayload（OpenAI 风格 + 429 的 reset_at）；
//! headers 已发出（流式已开始）→ 由响应流自身报错终止连接（Node 版是补写
//! `data: {"error":...}` + `data: [DONE]`，Rust 侧的等价语义见 forward 模块注释）。
//!
//! ── 内容处理（指纹脱敏）的接入位置 ──────────────────────────
//! 本文件**不做内容处理**：请求体按客户端原样交给转发层，去重键也取自原始
//! 请求体。处理发生在**某一家 provider 即将发送前**，是否处理由配置开关
//! `sanitizeBlacklistFingerprints` 决定（见 `core::upstream::payload` 的
//! `send_body`）—— 开关关着时无论首选还是故障转移，拿到的都是未修改的请求体。
//!
//! ── 请求记账（本切片接入）──────────────────────────────────
//! 本文件是 `RequestStats::record` 的**唯一调用方**（见 `record_entry`）：
//! 无论成功 / 最终失败 / 客户端中断，一次用户请求**只记一条** ——
//! 429 自动换账号属于同一次请求，不额外记账。
//! 流式分支把记账交给 `RecordingStream`（收尾发生在 handler 返回之后），
//! 非流式与转发前失败则在原地记账。usage 由 `core::upstream` 的旁路槽提供。
//!
//! ── 公共管道已抽到 `api::pipeline`（三协议共用）──────────────
//! 模型解析、记账、响应构造、调试落盘这四件事现在住在那里面，本文件只保留
//! 「Chat 协议专属」的部分：messages 数组的校验、OpenAI 风格的错误体。
//! 这样 `/v1/responses` 与 `/v1/messages` 能共用同一份口径，不会漂移。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::server::config;
use crate::server::core::compact_routing::{self, RequestFormat};
use crate::server::core::protocol::native::WireProtocol;
use crate::server::core::title_routing;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::continuation::{self, Continuation};
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors::GatewayError;
use crate::server::http::raw_json;
use crate::server::logging;
use crate::server::ServerState;

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{
    self, json_response, model_field_text, record_early_failure, record_entry, sse_response,
    write_debug_files, RecordContext, RecordingStream,
};
use super::queued_sse;

/// POST /v1/chat/completions
pub async fn chat_completions(
    State(state): State<ServerState>,
    headers: HeaderMap,
    // R9：中间件放进请求扩展的「命中 Key 的限制」。`Option` 是刻意的 ——
    // 免鉴权模式、环境变量 Key、转发链路之外的管理调用都没有它，
    // 而「取不到 = 不限制」正是本需求的语义（见 `core::key_scope` 模块头）。
    // axum 对 `Option<Extension<T>>` 有专门实现：取不到就是 `None`，不会像
    // 裸 `Extension<T>` 那样直接拒绝请求（那会把整个免鉴权模式打回 500）。
    key_scope: Option<Extension<crate::server::core::key_scope::KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    let scope = key_scope.map(|Extension(scope)| scope);
    // 请求开始时刻（请求统计用）。放在最前面：它要覆盖 body 解析与选路的耗时
    let started_at = logging::now_ms();
    // 请求来源客户端（UA 识别，见 `core::client`）：在 headers 被 move 进转发层
    // 之前先判好，早失败路径与收尾记账共用同一个值
    let request_source = pipeline::request_source(&headers, key_identity, client_ip);
    // ① body 必须是 JSON 对象（数组/标量/null 都算非法）
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let Some(mut payload) = parsed.filter(Value::is_object) else {
        let error = GatewayError::bad_request("请求体必须是 JSON 对象");
        record_early_failure(&state, started_at, "", "", "chat_completions", &request_source, &error);
        return error.payload_response();
    };
    // ② messages 必须是数组
    if !payload
        .get("messages")
        .map(Value::is_array)
        .unwrap_or(false)
    {
        let error = GatewayError::bad_request("缺少 messages 数组");
        let model = model_field_text(&payload);
        let reasoning = pipeline::client_reasoning_of(&payload);
        record_early_failure(&state, started_at, &model, &reasoning, "chat_completions", &request_source, &error);
        return error.payload_response();
    }

    let method = "POST";
    let path = "/v1/chat/completions";
    let stream = payload.get("stream").map(|value| value == &Value::Bool(true)).unwrap_or(false);
    let message_count = payload
        .get("messages")
        .and_then(Value::as_array)
        .map(|items| items.len())
        .unwrap_or(0);
    let user_agent = pipeline::user_agent_of(&headers);
    let body_len = body.len();
    let dedupe_key = pipeline::sha256_hex(&body);
    let raw_request = pipeline::capture_raw_body(&body);

    // ③ 调试落盘：保存最近一次入站请求体，供重放分析（覆盖写）
    write_debug_files(&body, method, path, &user_agent);
    drop(body);

    // ④ 模型路由走公共管道（默认模型回落 / 别名映射 / 目录校验，
    //    与另外两条协议入口逐条同源）。下游原始请求名在改写前取一次：
    //    请求日志的「下游模型」显示的是客户端发来的名字，不是解析后的。
    //    第三参是这把 Key 的可用模型白名单（None = 不限制）
    let client_model = model_field_text(&payload);
    // 下游等级与下游模型名同一时机采集（payload 被就地改写前；改写只动 model，
    // 两边前后一致，见 client_reasoning_of 的说明）
    let client_reasoning = pipeline::client_reasoning_of(&payload);
    let compact_client = compact_routing::client_for_request(&request_source.behavior_client, &payload, RequestFormat::Chat);
    // 标题请求只在不命中压缩时判：两者都是「把这条请求换成便宜模型」，同时命中会互相覆盖。
    let special = if compact_client.is_some() {
        super::request_prepare::SpecialRoute::compact(compact_client)
    } else {
        super::request_prepare::SpecialRoute::title(title_routing::client_for_request(
            &request_source.behavior_client, &headers, &payload, false))
    };
    let requested_model = match super::request_prepare::resolve_client_model(&state, &mut payload, scope.as_ref(), special).await {
        Ok(model) => model,
        Err(error) => {
            record_early_failure(
                &state,
                started_at,
                &model_field_text(&payload),
                &client_reasoning,
                "chat_completions",
                &request_source,
                &error,
            );
            return error.payload_response();
        }
    };
    logging::verbose(
        "[Model]",
        &format!(
            "← {method} {path} model={} stream={stream} msgs={message_count} bytes={} ua={user_agent}",
            if requested_model.is_empty() { "(未指定)" } else { &requested_model },
            body_len,
        ),
    );

    // 原始请求的去重键已在模型改写前计算。
    let telemetry = Arc::new(RequestTelemetry::with_model_key(key_source.map(|Extension(source)| source)));
    telemetry.note_downstream_request_id(&headers);
    telemetry.capture_prompt_request(&request_source, &client_model);
    // 「进行中」行：模型解析已成功、转发即将开始 —— 先插一条 status=0 的明细，
    // 让请求日志在响应还没跑完时就能看到这条请求（收尾时由 `record` 的 UPDATE
    // 补全终态字段，生命周期见 `RequestStats::record_started`）。早失败路径
    // （record_early_failure）没有 id，不插。id 取 telemetry 里刚生成的那个
    // —— 它与调试报文、收尾记账用的是同一个。
    let telemetry_id = telemetry.snapshot().id;
    super::request_prepare::record_started(
            state.request_stats(),
            &telemetry_id,
            started_at,
            &requested_model,
            &client_model,
            &client_reasoning,
            "chat_completions",
            &request_source,
            false,
        ).await;
    // ── 手动终止的取消令牌（本次新增）────────────────────────────
    // 登记在进程级注册表里（键 = 上面这个 id），详情页的「终止请求」按它
    // 找到这条在途请求；转发链的每个等待点 select 它。注销见
    // `DisconnectGuard` 的两条出口（普通路径 / 流式路径的 settle）。
    if let Some(token) = cancellation::register(&telemetry_id) {
        telemetry.set_cancel_token(token);
    }
    // ── 断线兜底守卫（本次新增）──────────────────────────────────
    // 客户端在响应产生前断开时 axum 会直接取消 handler，收尾记账走不到 ——
    // 守卫的 Drop 补一条 408 终态（详见 `DisconnectGuard` 的说明）。
    // 正常路径必须显式调 `complete()` / `handoff()`，见下面的三个出口。
    let guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    // 在途回写：选路一定就把「谁在承载」、发送体一定稿就把「上游真名」写进这条
    // 进行中行（连同尝试链、首响、脱敏命中）—— 列表页 1 秒轮询，于是这些读数在
    // 转发期间就能看到，不必等收尾。接线在这里、core 只持有闭包，理由见
    // `pipeline::live_row_sink`
    telemetry.set_live_sink(pipeline::live_row_sink(
        state.request_stats(),
        telemetry_id,
        started_at,
    ));
    // 自动续写的上下文（开关 `autoContinue` **默认关**）。关着时这里连一份 clone
    // 都不做 —— `plan()` 先问开关，再决定要不要复制请求体/请求头/白名单。
    // 判据、多轮拼接与用量合并口径都在 `core::upstream::continuation`。
    let upstream = state.upstream().clone();
    let continuation = continuation::plan().map(|max_rounds| Continuation {
        service: upstream.clone(),
        base_body: payload.clone(),
        stream,
        client_headers: headers.clone(),
        telemetry: telemetry.clone(),
        allowed_providers: scope.clone(),
        max_rounds,
    });
    let context = RecordContext {
        stats: state.request_stats(),
        telemetry: telemetry.clone(),
        started_at,
        model: requested_model,
        client_model,
        client_reasoning,
        client_protocol: "chat_completions".to_string(),
        status: 200,
        raw_request,
        raw_response: None,
        // 转发主链路：不是模型测试（见 `RecordContext::is_test`）
        is_test: false,
        is_stream: stream,
        // 来源客户端：入口判好带进来（见 `RecordContext::client`）
        source: request_source,
    };
    let prepare_fut = async move {
        let outcome = upstream
            .forward(ForwardRequest {
                body: payload,
                stream,
                dedupe_key,
                client_headers: headers,
                telemetry: telemetry.clone(),
                // 提供商白名单进转发层（选路时按承载家过滤）；模型白名单已经在
                // `resolve_model` 里判过（见那里的说明，两者分工不同）
                allowed_providers: scope,
                // 转发主链路不钉账号：谁承载由全局优先级队列决定
                pinned_account: None,
                // 关闭的模型对生产请求保持「模型已在网关中关闭」（`ignore_model_gate`
                // 是模型测试的直达跳，见 `ForwardRequest` 的说明）
                ignore_model_gate: false,
                proxy_override: None,
            })
            .await;
        // 续写与 CatPaw 输出观察统一在收尾前装配，保证快路径与延迟 SSE 路径同口径。
        let prepared = match outcome {
            Ok(ForwardOutcome::Stream { status, stream: source }) => {
                let source = match &continuation {
                    Some(ctx) => ctx.stream(source),
                    None => source,
                };
                let source = pipeline::catpaw_output::observe_stream(source, &telemetry);
                Ok(ForwardOutcome::Stream { status, stream: source })
            }
            Ok(ForwardOutcome::Completion { body }) => {
                let body = match continuation {
                    Some(ctx) => ctx.complete(body).await,
                    None => body,
                };
                Ok(ForwardOutcome::Completion { body })
            }
            other => other,
        };
        (prepared, guard, context)
    };
    if stream {
        if let Some(interval) = config::stream_keepalive_interval() {
            return queued_sse::respond_or_queue(
                interval,
                prepare_fut,
                finish_chat_fast,
                finish_chat_late,
            )
            .await;
        }
    }
    finish_chat_fast(prepare_fut.await)
}

fn finish_chat_fast(
    (outcome, mut guard, context): (
        Result<ForwardOutcome, GatewayError>,
        DisconnectGuard,
        RecordContext,
    ),
) -> Response {
    match outcome {
        Ok(ForwardOutcome::Native(response)) => {
            let context = RecordContext { is_stream: false, ..context };
            super::protocol::native_response::respond(response, context, &mut guard)
        }
        Ok(ForwardOutcome::Stream { status, stream: source }) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext {
                status: i64::from(status.as_u16()),
                is_stream: true,
                ..context
            };
            // 收尾帧特征取 Chat 的：客户端读到 `data: [DONE]` 就停是常态写法，
            // 那时连接会被立刻关掉、`Drop` 不会被拉到 EOF（见 `RecordingStream`）
            // 收尾移交给响应流：守卫不再兜底（流的 Drop 有自己的 settle），
            // 取消令牌保持登记到流结束（长流仍可被「终止请求」终止）
            guard.handoff();
            sse_response(
                status,
                Box::new(RecordingStream::with_terminals(
                    source,
                    context,
                    pipeline::terminal::CHAT,
                )),
            )
            .into_response()
        }
        Ok(ForwardOutcome::Completion { body }) => {
            // 响应正文在记账前抄一份（完整 JSON 文本；序列化失败或调试模式
            // 关着给 None，那一侧少存一份正文不影响明细）
            let raw_response = pipeline::capture_raw_json(&body);
            let response = pipeline::catpaw_output::json_response(body, &context.telemetry);
            let context = RecordContext {
                status: i64::from(response.status().as_u16()),
                raw_response,
                is_stream: false,
                ..context
            };
            record_entry(&context, None);
            // 记账已完成：解除断线兜底并注销取消令牌（请求不再在途）
            guard.complete();
            response
        }
        Err(error) => {
            // headers 还没发出（流式还没开始）→ 直接给 OpenAI 风格错误。
            // 这行只在终端：同一条 message 紧接着由 `record_entry` 的
            // fallback_error 记进请求日志的「错误」列（含被 Key 白名单拒绝、
            // 模型不可用这类网关自己的判定）—— 运行日志页不再为每一次失败的
            // 请求写一行。
            logging::console_line("[Model]", &format!("❌ {}", error.message));
            let status = i64::from(error.http_status().as_u16());
            let message = error.message.clone();
            let context = RecordContext {
                status,
                raw_response: None,
                is_stream: false,
                ..context
            };
            record_entry(&context, Some(message));
            // 记账已完成（含手动终止的 408）：解除兜底并注销令牌
            guard.complete();
            error.payload_response()
        }
    }
}

fn finish_chat_late(
    (outcome, mut guard, context): (
        Result<ForwardOutcome, GatewayError>,
        DisconnectGuard,
        RecordContext,
    ),
) -> queued_sse::LateSseResult {
    match outcome {
        Ok(ForwardOutcome::Native(response)) => {
            super::protocol::native_response::respond_late(response, context, &mut guard)
        }
        Ok(ForwardOutcome::Stream { status, stream: source }) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let context = RecordContext {
                status: i64::from(status.as_u16()),
                is_stream: true,
                ..context
            };
            guard.handoff();
            queued_sse::LateSseResult::Stream(Box::new(RecordingStream::with_terminals(
                source,
                context,
                pipeline::terminal::CHAT,
            )))
        }
        Ok(ForwardOutcome::Completion { body }) => {
            let raw_response = pipeline::capture_raw_json(&body);
            let response = pipeline::catpaw_output::json_response(body.clone(), &context.telemetry);
            let status = response.status();
            let context = RecordContext {
                status: i64::from(status.as_u16()),
                raw_response,
                is_stream: false,
                ..context
            };
            record_entry(&context, None);
            guard.complete();
            if status.is_success() {
                queued_sse::LateSseResult::Frames(queued_sse::chat_completion_events(&body))
            } else {
                let message = if status == StatusCode::BAD_GATEWAY {
                    queued_sse::CATPAW_UNCONFIRMED_MESSAGE
                } else {
                    "响应生成失败"
                };
                queued_sse::LateSseResult::ErrorFrames(queued_sse::error_frames(
                    WireProtocol::Chat,
                    message,
                ))
            }
        }
        Err(error) => {
            logging::console_line("[Model]", &format!("❌ {}", error.message));
            let status = i64::from(error.http_status().as_u16());
            let message = error.message.clone();
            let context = RecordContext {
                status,
                raw_response: None,
                is_stream: false,
                ..context
            };
            record_entry(&context, Some(message.clone()));
            guard.complete();
            queued_sse::LateSseResult::ErrorFrames(queued_sse::error_frames(
                WireProtocol::Chat,
                &message,
            ))
        }
    }
}

/// GET /v1/models —— 免鉴权（Node 版这条没调 checkApiKey）。
///
/// 响应体来自**聚合模型目录**（Agent2API 改造 §4.4）：合并「当前有可用账号」
/// 的各 provider 清单，同名去重（保留注册表顺序靠前的那家），OpenAI 响应结构不变。
/// 对只有 workbuddy 一家且有账号的用户，输出与改造前逐字段相同
/// （见 `core::providers::catalog` 模块头）。
///
/// 聚合查询需要账号存储判断「哪几家可用」，所以这里用 `state.store()` ——
/// 句柄是 `Clone` 的轻量 Arc，且绝不在持锁时做网络请求（这是本项目的硬约束，
/// 聚合层只调 `accounts_for_provider` 做一次文件读取）。
///
/// `/v1/models` 不消耗模型额度，未携带 Key 时可读取公开清单。
/// 携带 Key 时必须有效，列表按同一份鉴权结果的白名单过滤。
pub async fn list_models(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let scope = if headers.contains_key("x-api-key") || headers.contains_key(axum::http::header::AUTHORIZATION) {
        let auth_result = super::model_access::authenticate(&headers, "");
        crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
        match auth_result {
            Ok(access) => access.scope,
            Err(error) => return error.payload_response(),
        }
    } else { None };
    let body = crate::server::core::providers::catalog::models_response(state.store(), scope.as_ref());
    // 异步刷新模型目录，不阻塞响应（对照 Node 的 `void refreshModelCatalog()`）
    spawn_catalog_refresh(&state);
    let body = if crate::server::core::hermes_models::is_hermes_user_agent(&headers) {
        crate::server::core::hermes_models::hermes_models_view(&body)
    } else {
        body
    };
    // Anthropic 客户端（Claude Code / Claude Desktop）走同一路径，但它们
    // 只认 Anthropic 原生的列表形态（`type:"model"` + `display_name` +
    // 顶层 `has_more`/`first_id`/`last_id`），拿到 OpenAI 的
    // `{object:"list"}` 会解析不出任何模型。判据用 `anthropic-version` 头
    // ——那是 Anthropic SDK 必带的，OpenAI 客户端不会发。
    //
    // ── 为什么不拆成 /anthropic/v1/models ───────────────────────
    // Claude Code 的网关发现是**直接打 `{ANTHROPIC_BASE_URL}/v1/models`**
    // 的（它自己拼路径，不会加前缀），拆路径等于让发现永远失败。
    // 按请求头分流是这里唯一可行的做法。
    if headers.contains_key("anthropic-version") || headers.contains_key("x-api-key") {
        return json_response(anthropic_models_view(&body));
    }
    raw_json(body)
}

/// GET /claude-desktop/v1/models —— Claude Desktop 3P 专用模型发现入口。
/// 与 `/v1/models` 共用可选 Key 鉴权与 `KeyScope` 过滤，并将非 Claude 角色模型无状态编码为
/// Claude Desktop 认可的安全路由 ID，避免触发客户端 fail-all 校验拒收整组模型。
pub async fn list_claude_desktop_models(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let scope = if headers.contains_key("x-api-key") || headers.contains_key(axum::http::header::AUTHORIZATION) {
        let auth_result = super::model_access::authenticate(&headers, "");
        crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
        match auth_result {
            Ok(access) => access.scope,
            Err(error) => return error.payload_response(),
        }
    } else { None };
    let body = crate::server::core::providers::catalog::models_response(state.store(), scope.as_ref());
    spawn_catalog_refresh(&state);
    json_response(crate::server::core::claude_desktop_models::desktop_models_view(&body))
}

/// GET /hermes/v1/models —— Hermes Agent 专用模型发现入口。
/// 与 `/v1/models` 共用可选 Key 鉴权与 `KeyScope` 过滤，将带供应商定向条目转换为
/// 无空格 `<safe_provider>/<model>` 并去掉被覆盖的重复裸名条目。
pub async fn list_hermes_models(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let scope = if headers.contains_key("x-api-key") || headers.contains_key(axum::http::header::AUTHORIZATION) {
        let auth_result = super::model_access::authenticate(&headers, "");
        crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
        match auth_result {
            Ok(access) => access.scope,
            Err(error) => return error.payload_response(),
        }
    } else { None };
    let body = crate::server::core::providers::catalog::models_response(state.store(), scope.as_ref());
    spawn_catalog_refresh(&state);
    let view = crate::server::core::hermes_models::hermes_models_view(&body);
    if headers.contains_key("anthropic-version") || headers.contains_key("x-api-key") {
        return json_response(anthropic_models_view(&view));
    }
    raw_json(view)
}

/// 把聚合目录的 OpenAI 形态转成 Anthropic 原生列表形态。
///
/// 字段对应关系（Anthropic 官方 List Models 响应）：
///   `data[].id`            ← 原 `id`
///   `data[].type`          ← 固定 `"model"`
///   `data[].display_name`  ← 原 `name`（缺省回落 id）
///   `data[].created_at`    ← 原 `created`（Unix 秒转 ISO；缺省给当前时刻）
///   顶层 `has_more` / `first_id` / `last_id` 由列表首尾算出
///
/// 额外字段（`maxInputTokens` 等）**保留**：Anthropic 的客户端会忽略不认识的
/// 键，而本项目的其它前端（模型管理页）需要它们。
fn anthropic_models_view(body: &Value) -> Value {
    let empty: Vec<Value> = Vec::new();
    let items = body.get("data").and_then(Value::as_array).unwrap_or(&empty);
    let mut data: Vec<Value> = Vec::with_capacity(items.len());
    for item in items {
        // 注意取值函数：这里要的是**成员值本身**，不是 `model_field_text`
        // ——那个函数读的是请求体的 `model` 字段，传一个裸字符串进去只会得到空串
        let text_of = crate::server::core::protocol::string_value;
        let id = item.get("id").map(text_of).unwrap_or_default();
        let display = {
            let name = item.get("name").map(text_of).unwrap_or_default();
            if name.is_empty() { id.clone() } else { name }
        };
        let mut entry = match item.as_object() {
            Some(map) => map.clone(),
            None => serde_json::Map::new(),
        };
        entry.insert("id".to_string(), Value::String(id.clone()));
        entry.insert("type".to_string(), Value::String("model".to_string()));
        entry.insert("display_name".to_string(), Value::String(display));
        // created_at：Anthropic 用 ISO-8601 字符串；本地目录没有创建时间，
        // 用「目录最近刷新时刻」代替（比编一个假日期诚实），拿不到就省略
        if let Some(refreshed) = body.pointer("/meta/lastRefreshedAt").and_then(Value::as_i64) {
            if refreshed > 0 {
                if let Some(utc) = chrono::DateTime::from_timestamp_millis(refreshed) {
                    entry.insert(
                        "created_at".to_string(),
                        Value::String(utc.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
                    );
                }
            }
        }
        data.push(Value::Object(entry));
    }
    let first = data.first().and_then(|item| item.get("id")).cloned().unwrap_or(Value::Null);
    let last = data.last().and_then(|item| item.get("id")).cloned().unwrap_or(Value::Null);
    json!({
        "data": data,
        "has_more": false,
        "first_id": first,
        "last_id": last,
    })
}

/// `count_tokens` 的请求体上限。
///
/// 客户端发来的是它准备发给 `/v1/messages` 的同一份请求：整段上下文，长上下文
/// 加 base64 图片时有好几 MB。上限取太小会把这类客户端打成 413，所以与管理面
/// 的 [`crate::server::http::MAX_BODY_SIZE`] 同为 32 MiB；但它不转发上游，没有谁
/// 替它表达上限，这个数只能由网关自己给（挂在路由上，见 `gateway_router`）。
pub const MAX_COUNT_TOKENS_BYTES: usize = 32 * 1024 * 1024;

/// POST /v1/messages/count_tokens
///
/// Anthropic 的官方契约里这是**独立端点**（Claude Code 启动时会探它）。
/// 真正的分词只有上游知道，而本项目六家上游都没有对应的 tokenizer 接口 ——
/// 所以这里给一个**估算**并如实标注 `estimated: true`：
/// 按「字符数 ÷ 3.5」估（中英混排的经验值，与 Anthropic 官方「约 3.5 字符
/// 一个 token」的量级一致）。
///
/// 估算系数与流式 `message_start` 的输入锚点**共用**同一个函数
/// （`protocol::anthropic::estimate_tokens_for_text`）：客户端会拿这两个数字
/// 互相印证，对不上反而引出新的疑问（见 issue #437）。
///
/// ── 为什么不直接 404 ────────────────────────────────────────
/// Claude Code 在网关模式下会调它做上下文预算；404 会让它按「网关不支持」
/// 处理（行为随版本变化，可能是降级也可能是报错）。给一个量级正确的估算，
/// 比让它拿到 404 更接近「能用」。宁可数字粗略，也不要让整条链断掉。
pub async fn count_tokens(State(state): State<ServerState>, body: Bytes) -> Response {
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let Some(payload) = parsed.filter(Value::is_object) else {
        let error = GatewayError::bad_request("请求体必须是 JSON 对象");
        return error.payload_response();
    };
    // 复用 Anthropic → Chat 的转换来统计：这样「工具定义 / 图片块 / system」
    // 的文本都被算进去，口径与真正转发时一致（转换失败则按原始 JSON 估）
    let text = match crate::server::core::protocol::anthropic::chat_from_anthropic(&payload) {
        Ok(chat) => serde_json::to_string(&chat).unwrap_or_default(),
        Err(_) => serde_json::to_string(&payload).unwrap_or_default(),
    };
    let tokens = crate::server::core::protocol::anthropic::estimate_tokens_for_text(&text);
    let _ = state;
    json_response(json!({
        "input_tokens": tokens,
        "estimated": true,
    }))
}

/// 起一个后台任务刷新模型目录（不阻塞当前响应）。
///
/// 刷新走**适配器注册表**（`providers::adapter::refresh_implemented`）：
/// 每个已实现的 provider 自己决定去哪儿拉清单（workbuddy 是 /v3/config），
/// 本函数不认识任何一家。W3 加上小浣熊适配器后这里一行都不用改。
///
/// 必须用 `crate::spawn_task` 而不是 `tokio::spawn`：
/// 本函数在 axum handler 里调用（运行时上下文已成立），但显式选择项目里
/// 统一的 spawn 入口，避免以后有人把它挪到非 Tokio 上下文时 panic
/// （release 是 panic=abort，那会带走整个进程）。
pub fn spawn_catalog_refresh(state: &ServerState) {
    if !config::scheduled_settings().model_refresh.enabled {
        return;
    }
    let store = state.store().clone();
    crate::spawn_task(async move {
        let mut request = crate::server::core::maintenance::Request::full(crate::server::core::maintenance::MODEL, false);
        request.source = "passive";
        if let Err(error) = crate::server::core::maintenance::execute(&store, request).await {
            crate::server::logging::verbose("[Maintenance]", &error);
        }
    });
}