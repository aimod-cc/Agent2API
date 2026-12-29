use serde_json::{json, Value};

use crate::server::core::providers::adapter::{ProviderAdapter, UpstreamErrorClass, UpstreamResponse};
use crate::server::errors::{parse_quota_reset_at, GatewayError};
use crate::server::logging;

use super::super as upstream;
use super::budget::RetryBudget;
use super::helpers::frame_policy_of;
use upstream::connections::ConnectionGuard;
use upstream::payload::ProviderContext;
use upstream::{refusal, rotate, ForwardOutcome, InFlightGuard, RouteTarget, UpstreamService};

pub(super) struct DeliverArgs<'a, 'b> {
    pub(super) service: &'a UpstreamService,
    pub(super) ctx: &'a ProviderContext<'b>,
    pub(super) provider_ids: &'a [&'a str],
    pub(super) provider_id: &'static str,
    pub(super) adapter_handle: std::sync::Arc<dyn ProviderAdapter>,
    pub(super) target: &'a RouteTarget,
    pub(super) response: reqwest::Response,
    pub(super) model: &'a str,
    pub(super) wire_model: &'a str,
    pub(super) response_protocol: UpstreamResponse,
    pub(super) subscription_native: bool,
    pub(super) antigravity_session: &'a str,
    pub(super) native_tools: Vec<String>,
    pub(super) cooldown_keys: &'a rotate::CooldownKeys<'a>,
    pub(super) sticky: upstream::error_policy_finish::StickyContext<'a>,
    pub(super) tried_ids: &'a mut Vec<String>,
    pub(super) budget: &'a RetryBudget,
    pub(super) switches_left: &'a mut usize,
    pub(super) switch_total: usize,
    pub(super) last_error: &'a mut Option<GatewayError>,
    pub(super) slot: &'a mut Option<InFlightGuard>,
    pub(super) connections: &'a mut ConnectionGuard,
}

pub(super) async fn deliver_response(
    args: DeliverArgs<'_, '_>,
) -> Result<Option<ForwardOutcome>, GatewayError> {
    let service = args.service;
    let ctx = args.ctx;
    let provider_ids = args.provider_ids;
    let provider_id = args.provider_id;
    let adapter_handle = args.adapter_handle;
    let adapter = adapter_handle.as_ref();
    let target = args.target;
    let response = args.response;
    let model = args.model.to_string();
    let wire_model = args.wire_model.to_string();
    let response_protocol = args.response_protocol;
    let subscription_native = args.subscription_native;
    let antigravity_session = args.antigravity_session;
    let native_tools = args.native_tools;
    let cooldown_keys = args.cooldown_keys;
    let sticky = args.sticky;
    let tried_ids = args.tried_ids;
    let budget = args.budget;
    let switches_left = args.switches_left;
    let switch_total = args.switch_total;
    let last_error = args.last_error;
    let slot = args.slot;
    let connections = args.connections;

    // ── 调试模式：响应头到手（必须在 consume response 之前）──────────
    // 状态码与响应头在这里定稿；响应体由后续的流 / 聚合函数逐段补进同一个
    // 采集器（见 `ForwardStream` / `aggregate_sse_completion`）。
    ctx.telemetry.note_upstream_request_id(response.headers());
    if let Some(capture) = ctx.telemetry.capture() {
        capture.attach_response(response.status().as_u16(), response.headers());
    }

    // ── 流内拒绝门控（只有声明了的家才走，见 `upstream::refusal`）──────
    // 有些上游把内容审核拒绝包成一次**正常答复**：HTTP 200、SSE 干净收尾，
    // 正文却是一句固定拒绝话术（实现在终帧带 `finish_reason`）。只看 HTTP
    // 状态这就是**假成功** —— 编排层不换家，客户端把套话当答案（真实现象：
    // ZCode 的 agentic 请求打到 OfficeAce 条条如此）。
    //
    // 位置在响应头记账之后、任何字节下发之前：预读一小段（有界，见
    // `refusal` 模块头），够判定就判，不够就原样放行。**没声明 `finish_reason`
    // 的家一个字节都不碰**（`stream_refusal_finishes` 默认空 ⇒ 短路）。
    //
    // 判成拒答时：不罚账号（这是内容问题，不是账号问题），但**该换家**——
    // 队列里还有别的账号/家就顺延，只剩这一家时给客户端一句**可读错误**，
    // 而不是把那句上游套话当成答案发出去。
    //
    // 三种形态收进 `Gate`：`Live` 是未消费的 `Response`（未声明的家 / 非 200
    // 走这条，一个字节不改）；`Held` 是预读产物（已消费 `Response`，用预读的
    // 字节 + 剩余流重建）。用枚举而不是 `Option`，是为了让 `response` 在**恰好
    // 一支**里被移动 —— 否则借用检查器无法证明「None 那支没被移走」。
    let refusal_finishes = adapter.stream_refusal_finishes();
    // 正文拒绝标记（见 `ProviderAdapter::stream_refusal_markers`）：有些上游把
    // **配额耗尽**写成一次 200 + 正常正文，`finish_reason` 干脆不存在 ——
    // 只看状态码与 `finish_reason` 会把它当成一次成功答复（账号不冷却、不换家）。
    let refusal_markers = adapter.stream_refusal_markers();
    let gate = if (!refusal_finishes.is_empty() || !refusal_markers.is_empty())
        && response_protocol == crate::server::core::providers::adapter::UpstreamResponse::Chat
        && response.status().is_success()
    {
        let head = refusal::hold_head(response).await;
        // 两条判据汇成一个三元组 `(给明细的文案, 是不是配额型, 给客户端标签)`：
        //   · 配额型（**正文标记**命中）⇒ **罚账号**（冷却到正文里的窗口重置时刻）+ 换家；
        //   · 内容型（`finish_reason` 命中）⇒ 不罚账号（内容问题，换谁都会拒）+ 换家。
        let refusal_hit =
            match refusal::matched_refusal_marker(&head.buffered, refusal_markers) {
                Some(marker) => Some((
                    format!("上游以正文拒绝本次答复（命中标记「{marker}」）：本次答复不采纳"),
                    true,
                    "命中正文配额标记".to_string(),
                )),
                None => head
                    .finish_reason
                    .as_deref()
                    .filter(|finish| refusal::is_refusal(refusal_finishes, finish))
                    .map(|finish| {
                        (
                            format!("上游拒答（finish_reason={finish}，疑似内容策略拦截）：本次答复不采纳"),
                            false,
                            format!("finish_reason={finish}"),
                        )
                    }),
            };
        if let Some((message, is_quota, _refusal_label)) = refusal_hit {
            if let Some(capture) = ctx.telemetry.capture() {
                capture.push(&head.buffered);
            }
            let reset = if is_quota { parse_quota_reset_at(&String::from_utf8_lossy(&head.buffered)) } else { 0 };
            let class = if is_quota {
                UpstreamErrorClass::QuotaLimited { status: 429, message: message.clone(), upstream_code: None,
                    reset_at: (reset > 0).then_some(reset) }
            } else { UpstreamErrorClass::ContentBlocked { status: 502, message: message.clone(), upstream_code: None } };
            let body = json!({ "code": if is_quota { "quota_exhausted" } else { "content_blocked" }, "message": message });
            let decision = upstream::error_policy::decide_with(&budget.policy, provider_id, &wire_model, &class,
                if is_quota { 429 } else { 502 }, &body, false, false);
            let mut error = upstream::error_policy::classified_error(&class, &body);
            upstream::error_policy::attach(&mut error, &decision);
            ctx.telemetry.record_capture_error(&error, budget.used(), false);
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            if upstream::error_policy_finish::finish_failure(service, ctx, provider_ids, &cooldown_keys,
                target, &mut error, tried_ids, switches_left, switch_total, sticky) {
                *last_error = Some(error); return Ok(None);
            }
            ctx.telemetry.record_capture_error(&error, budget.used().max(tried_ids.len()), true);
            return Err(error);
        }
        Gate::Held(head)
    } else if response_protocol == crate::server::core::providers::adapter::UpstreamResponse::Responses
        && response.status().is_success()
        && upstream::native::is_event_stream_response(response.headers())
    {
        match upstream::native::check_responses_start(response, adapter, ctx.telemetry).await {
            Ok(checked) => Gate::ResponsesChecked(checked),
            Err(failure) => {
                let status = u16::try_from(failure.error.status_code).unwrap_or(502);
                let decision = upstream::error_policy::decide_with(
                    &budget.policy,
                    provider_id,
                    &wire_model,
                    &failure.class,
                    status,
                    &failure.body,
                    false,
                    false,
                );
                let mut error = failure.error;
                upstream::error_policy::attach(&mut error, &decision);
                ctx.telemetry.record_capture_error(&error, budget.used(), false);
                ctx.telemetry.finish_last_attempt(
                    Some(i64::from(error.status_code)),
                    Some(&error.message),
                );
                if upstream::error_policy_finish::finish_failure(
                    service,
                    ctx,
                    provider_ids,
                    &cooldown_keys,
                    target,
                    &mut error,
                    tried_ids,
                    switches_left,
                    switch_total,
                    sticky,
                ) {
                    *last_error = Some(error);
                    return Ok(None);
                }
                ctx.telemetry.record_capture_error(&error, budget.used().max(tried_ids.len()), true);
                return Err(error);
            }
        }
    } else {
        Gate::Live(response)
    };

    let outcome = deliver_gate(
        ctx, adapter_handle, gate, model, wire_model, response_protocol, subscription_native,
        antigravity_session, native_tools, slot, connections,
    ).await?;
    Ok(Some(outcome))
}

#[allow(clippy::too_many_arguments)]
async fn deliver_gate(
    ctx: &ProviderContext<'_>,
    adapter_handle: std::sync::Arc<dyn ProviderAdapter>,
    gate: Gate,
    model: String,
    wire_model: String,
    response_protocol: UpstreamResponse,
    subscription_native: bool,
    antigravity_session: &str,
    native_tools: Vec<String>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<ForwardOutcome, GatewayError> {
    let adapter = adapter_handle.as_ref();
    let mut response_policy = frame_policy_of(adapter, &model, &wire_model, ctx.routing.group.is_some());
    response_policy.native_tools = native_tools;
    // ── 上游响应协议（适配器在构造请求时一并给出）──────────────────
    // 绝大多数上游说 chat SSE（`ForwardStream` / 聚合器的默认输入）；
    // 三条例外各有一台翻译状态机（见 `upstream::translate` 的模块头）：
    //   - ZCode 的活动套餐通道说 Anthropic SSE；
    //   - Command Code 说 NDJSON（`application/x-ndjson`，**HTTP 恒 200**、
    //     错误在流内），那家返回的 200 不代表这一轮生成成功 —— 成败由
    //     翻译状态机折出的错误帧表达，与另外两处出口共用同一套下行语义；
    //   - Antigravity 说 Gemini v1internal SSE（`data: {"response":{…}}`
    //     信封，字段路径是 Gemini 方言）——上游状态码仍是成败判据，
    //     翻译机只折字节形态（流内错误另走错误帧）。
    // 翻译在**两处出口之前**做，于是流式与非流式共用同一条下行语义：
    // reasoning 合并、usage 提取、model 回写、取消处理全都不需要第二套。
    // 说 chat 的家（含自定义家）跳过这一整段，直接走下面的原生路径。
    //
    // 门控只在 Chat 协议上生效（上面那个 `response_protocol` 判定），所以
    // 走到翻译分支时 `gate` 必是 `Live`、`response` 仍是未消费的活体。
    if subscription_native
        && response_protocol == crate::server::core::providers::adapter::UpstreamResponse::Responses {
        return match gate {
            Gate::ResponsesChecked(checked) => upstream::native::receive_checked(
                checked,
                crate::server::core::protocol::native::WireProtocol::Responses,
                &model,
                ctx.stream,
                ctx.telemetry.clone(),
                slot,
                connections,
            )
            .await
            .map(ForwardOutcome::Native),
            Gate::Live(response) => upstream::native::receive(
                response,
                crate::server::core::protocol::native::WireProtocol::Responses,
                &model,
                ctx.stream,
                upstream::native::StreamStart::Immediate,
                ctx.telemetry.clone(),
                slot,
                connections,
            )
            .await
            .map(ForwardOutcome::Native),
            Gate::Held(_) => Err(GatewayError::with_status(
                500,
                "原生 Responses 响应进入了错误的处理通道",
            )),
        };
    }
    if response_protocol
        != crate::server::core::providers::adapter::UpstreamResponse::Chat
    {
        use crate::server::core::providers::adapter::UpstreamResponse;
        let (status, translated): (
            u16,
            futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
        ) = match (response_protocol, gate) {
            (UpstreamResponse::Responses, Gate::ResponsesChecked(checked)) => (
                checked.status,
                Box::pin(
                    upstream::responses_translate::ResponsesToChatStream::from_stream(
                        checked.source,
                        &wire_model,
                        ctx.telemetry,
                    ),
                ),
            ),
            (protocol, Gate::Live(response)) => {
                // 状态码要在 consume response 之前取（与 chat 路径同一时机）
                let status = response.status().as_u16();
                let stream: futures::stream::BoxStream<
                    'static,
                    Result<bytes::Bytes, std::io::Error>,
                > = match protocol {
                    UpstreamResponse::Responses => Box::pin(
                        upstream::responses_translate::ResponsesToChatStream::new(
                            response,
                            &wire_model,
                            ctx.telemetry,
                        ),
                    ),
            UpstreamResponse::Anthropic => Box::pin(
                upstream::translate::AnthropicToChatStream::new(
                    response,
                    &wire_model,
                    ctx.telemetry,
                ),
            ),
            UpstreamResponse::AiSdkNdjson => Box::pin(
                upstream::translate::AiSdkNdjsonToChatStream::new(
                    response,
                    &wire_model,
                    ctx.telemetry,
                ),
            ),
            UpstreamResponse::AntigravityGemini => Box::pin(
                upstream::translate::AntigravityToChatStream::new(
                    response,
                    &wire_model,
                    &antigravity_session,
                    ctx.telemetry,
                ),
            ),
            // 智谱清言：SSE 帧混着增量与收尾全文快照，翻译机按帧语义差分
            // （见那台的模块头）
            UpstreamResponse::ChatglmSnapshot => {
                Box::pin(upstream::translate::ChatglmToChatStream::new(
                    response,
                    &wire_model,
                    ctx.telemetry,
                ))
            }
            // 外层 `if` 已排除它，这一支只为 match 的穷尽性存在，**不可能
            // 走到**。真走到说明分派被改坏了：报内部错误而不是 panic
            // （release 是 `panic=abort`，一处 panic 带走整个网关）。
                    UpstreamResponse::Chat | UpstreamResponse::Images(_) => {
                        return Err(GatewayError::with_status(
                            500,
                            "内部错误：Chat 协议不该进入上游响应翻译分派",
                        ))
                    }
                };
                (status, stream)
            }
            _ => {
                return Err(GatewayError::with_status(
                    500,
                    "内部错误：非 Chat 通道不应进入拒绝门控",
                ));
            }
        };
        if ctx.stream {
            return Ok(crate::server::core::plugin_host::hold_adapter(ForwardOutcome::Stream {
                status,
                stream: Box::new(upstream::ForwardStream::from_translated(
                    translated,
                    slot.take(),
                    connections.handoff(),
                    ctx.telemetry.clone(),
                    response_policy.clone(),
                )),
            }, adapter_handle));
        }
        let aggregated = upstream::aggregate::aggregate_frame_stream(
            translated,
            ctx.telemetry.clone(),
            response_policy.clone(),
        )
        .await?;
        return Ok(ForwardOutcome::Completion {
            body: aggregated.body,
        });
    }

    // Chat 协议：按门控形态分流（见上面 `Gate` 的说明）。两个分支都直接
    // `return`，所以这里是一个「穷尽后不可达」的 match。
    match gate {
        Gate::Live(response) => {
            if ctx.stream {
                return Ok(crate::server::core::plugin_host::hold_adapter(ForwardOutcome::Stream {
                    status: response.status().as_u16(),
                    // 槽位交给流：流跑完 / 客户端断开 / 流被 drop 时才放行等待者；
                    // 连接计数同样移交（`handoff` 转移所有权，本栈帧的凭证随即失效，
                    // 避免同一账号被两份凭证各算一次）
                    stream: Box::new(upstream::ForwardStream::new(
                        response,
                        slot.take(),
                        connections.handoff(),
                        ctx.telemetry.clone(),
                        response_policy.clone(),
                    )),
                }, adapter_handle));
            }
            let aggregated = upstream::aggregate::aggregate_sse_completion(
                response,
                ctx.telemetry.clone(),
                response_policy.clone(),
            )
            .await?;
            log_aggregated(&aggregated);
            return Ok(ForwardOutcome::Completion { body: aggregated.body });
        }
        Gate::Held(head) => {
            let status = head.status;
            let capture = ctx.telemetry.capture();
            let source = head.into_stream(capture);
            if ctx.stream {
                return Ok(crate::server::core::plugin_host::hold_adapter(ForwardOutcome::Stream {
                    status,
                    stream: Box::new(upstream::ForwardStream::from_translated(
                        source,
                        slot.take(),
                        connections.handoff(),
                        ctx.telemetry.clone(),
                        response_policy.clone(),
                    )),
                }, adapter_handle));
            }
            let aggregated = upstream::aggregate::aggregate_frame_stream(
                source,
                ctx.telemetry.clone(),
                response_policy.clone(),
            )
            .await?;
            log_aggregated(&aggregated);
            return Ok(ForwardOutcome::Completion { body: aggregated.body });
        }
        Gate::ResponsesChecked(_) => {
            return Err(GatewayError::with_status(
                500,
                "内部错误：Chat 通道不应进入 Responses 预读门控",
            ));
        }
    }
}

/// 门控后的响应形态：`Live` = 未消费的 `Response`（原样直通）；
/// `Held` = Chat 拒绝预读产物；`ResponsesChecked` = Responses 首段限流预读产物。
enum Gate {
    Live(reqwest::Response),
    Held(refusal::HeldHead),
    ResponsesChecked(upstream::native::CheckedResponsesStream),
}

/// 聚合完成的日志（门控两分支共用，措辞只有一处）。
pub(in super::super) fn log_aggregated(aggregated: &upstream::aggregate::AggregatedCompletion) {
    let choice = aggregated.body.get("choices").and_then(|value| value.get(0));
    let content_chars = choice
        .and_then(|choice| choice.pointer("/message/content"))
        .and_then(Value::as_str)
        .map(|text| text.chars().count())
        .unwrap_or(0);
    let finish = choice
        .and_then(|choice| choice.get("finish_reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    logging::verbose(
        "[Upstream]",
        &format!(
            "聚合完成: chunks={} content={content_chars} 字符 finish={finish}",
            aggregated.chunk_count
        ),
    );
}

/// 会话式路径的限额记账：把适配器分类出的**恢复时刻原样**带到存储层。
///
/// ── 为什么单独成函数 ──────────────────────────────────────────
/// 只为「恢复时刻不许在半路被丢掉」这一条可断言（见 tests 的
/// `stateful_quota_bookkeeping_keeps_the_adapter_reset_at`）。改造前这段是内联
/// 的 `for` 循环，`mark_account_limited` 的 `reset_at` 实参写死 `None`：适配器
/// 那半边算对了（CodeArts 认得出福利日池耗尽 ⇒ 下一个北京零点，见
/// `providers::codearts::daily_pool_reset_at`；会话式的家里谁给得出恢复时刻都
/// 是同一形状），却被编排层丢在函数参数上，落回存储层的「缺失即 10 分钟」兜底
/// 冷却（`account_store::store_admin::mark_rate_limited`）。
///
/// 这类缺陷不报错，症状是**同一个已耗尽的账号按兜底常量的节拍被重新撞**：日池
/// 要等第二天才有额度，而冷却每 10 分钟到期一次 ⇒ 实测官方 2.9.9 上两小时白撞
/// 8 次（每次 0.2–0.3 秒、被拒不计费、整条请求仍 200 —— 只看响应看不出来，
/// 判据在 requests.attempt_details 的尝试链）。
/// 无状态分支从一开始就是透传 `*reset_at` 的（见本文件「动作 1」），两条路径
/// 到这里才是同一语义。
///
/// ── 入参形状：吃整份分类结果，不吃拆散的字段 ──────────────────
/// `reset_at` 是四个字段里唯一「丢了也没人报错」的那个（状态码丢了客户端会看到
/// 错的响应、文案丢了日志会空，都有可见后果）。把 `class` 整个传进来、在函数
/// 内部 destructure，调用方就没有「漏带一个字段」这个可犯的错误形状。
///
/// 非 `QuotaLimited` 直接返回 —— 记账闸门由调用方的 `if let` 判定，这里是
/// 二次防御：别的路径误用本函数时不该落冷却。
#[cfg(test)]
pub(super) fn mark_conversation_limited(
    service: &UpstreamService,
    account_id: &str,
    group: &[String],
    class: &UpstreamErrorClass,
    message: &str,
) {
    let UpstreamErrorClass::QuotaLimited { status, upstream_code, reset_at, .. } = class else {
        return;
    };
    for name in group {
        rotate::mark_account_limited(
            service,
            account_id,
            name,
            i32::from(*status),
            *upstream_code,
            *reset_at,
            message,
        );
    }
}
