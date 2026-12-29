use serde_json::Value;

use crate::server::core::protocol::strip_internal_fields;
use crate::server::core::providers::adapter::ProviderAdapter;
use crate::server::core::providers::custom::forward as custom_forward;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::super as upstream;
use super::budget::{RetryBudget, MAX_ROTATE_EXIT_RETRIES};
use super::helpers::{attach_slot, cap_cleared, frame_policy_of, limit_model_label, model_of};
use upstream::connections::ConnectionGuard;
use upstream::payload::{send_body, ProviderContext};
use upstream::{account_label, describe_proxy, ForwardOutcome, InFlightGuard, RouteTarget, UpstreamService};

/// **自定义提供商**的一次转发（第二阶段；与 [`attempt_stateful`] 同形状）。
///
/// ── 共用与不共用的部分（与有状态路径逐条对照）───────────────
/// ```text
///   共用：账号选路（全局队列里选出的 `target` 由调用方传入）、telemetry 记账、
///         429 冷却标记（在调用方的 Err 分支做）、在途槽位与连接计数的移交
///   不共用：「一次发送」的实现 —— 走 `providers::custom::forward`
///          （自定义家没有适配器，也不进 ProviderKind，见 mod.rs 的模块头）
/// ```
///
/// ── 与有状态路径的两处差别（都是刻意的）──────────────────────
///   1. **没有环境变量旁路**：自定义家的凭证只来自账号记录，`account_id`
///      为空直接报 503（判据与文案在 `custom::forward` 内部，这里不再预判
///      —— 报错点离原因最近，文案才不会漂移）；
///   2. **不调 `ensure_access_token`**：自定义账号的凭证是用户填的 apiKey，
///      没有「临期主动刷新」的概念 —— 读凭证就是读记录（`custom_credential_by_id`）。
///
/// ── 发送体与冷却键（为什么这里不调 `wire_target_for_provider`）──
/// `send_body` 对自定义 id 会原样放行（那套改写只认 modelRules 的映射表），
/// 所以「alias → 上游真名」与「思考等级注入」发生在 `custom::forward` 内部
/// （数据源是提供商记录上的 `models` / `mappings`）。冷却键在调用方的 Err
/// 分支用 `custom_forward::cooldown_model` 解析 —— 与发送名同一纯函数、同一
/// 结果，两次调用不会分叉（见那个函数的说明）。
///
/// ── 轮询出网档（`core::proxy_rotate`）的 429 补救 ─────────────
/// 这条路径是**唯一**会把「429」再拆一层的地方：轮询档（目前只有 OpenCode Zen
/// 免费档）下的 429 说的是「这个出口 IP 的免费额度用完了」，不是「这台账号不行」
/// —— 换一个出口重发往往就过。所以本函数在轮询档上最多原地换
/// [`MAX_ROTATE_EXIT_RETRIES`] 个出口，换出口的次数与原因记进本轮的尝试明细
/// （`note_attempt_retry`，与「动作 0 换提示词」同一记账形态：同一个账号、同一条
/// 明细，不另起一轮）；换满仍 429 才把错误交给调用方，走既有的「按模型冷却 +
/// 顺延下一个账号」。别的档、别的错误码一律不换出口（理由见函数内注释）。
///
/// 明细记账的定稿粒度与无状态路径对齐：成功时记**上游真实状态码**（流式在
/// `ForwardOutcome::Stream.status`、聚合完成恒为 200 —— 非 2xx 在 forward
pub(in super::super) async fn attempt_custom(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    target: RouteTarget,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
    degraded: bool,
    budget: &mut RetryBudget,
) -> Result<ForwardOutcome, GatewayError> {
    if ctx.telemetry.replay_guard().blocked() { return Err(upstream::replay_guard::blocked_error()); }
    let provider_id = target.provider.clone();
    // 旁路记账：本 provider + 本账号是这一轮的实际承载者（attempts +1）。
    // 账号展示名的兜底链与有状态路径同（账号名 → 账号 id）；没有会话对象可传。
    let attempt_account = account_label(
        target.account.as_ref(),
        target.account_id.as_deref().unwrap_or(""),
        &Value::Null,
    );
    ctx.telemetry.note_quota_channel(target.account.as_ref());
    ctx.telemetry
        .note_attempt(target.account_id.as_deref(), &attempt_account, &provider_id);
    let system_proxy_when_unset = match ctx.proxy_override {
        Some(override_proxy) => override_proxy.is_system_proxy(),
        None => {
            target.proxy.is_none()
                && !crate::server::core::proxies::is_direct_config(
                    target.account.as_ref().and_then(|account| account.get("proxy")),
                )
        }
    };
    ctx.telemetry
        .note_attempt_started(&provider_id, &attempt_account);
    ctx.telemetry.note_attempt_proxy(target.proxy.as_ref(), system_proxy_when_unset);
    if let Some(notice) = target.proxy_notice.as_deref() {
        ctx.telemetry.note_attempt_notice(notice);
    }
    let started_at = logging::now_ms();
    // 内容处理（系统提示词 + 脱敏）与内置家同一时机：凭证已就绪、这一家
    // **即将发送**。`send_body` 对自定义 id 是零改写（它的模型名改写只认
    // modelRules），处理结果就是「提示词/脱敏后的客户端请求体」—— 自定义
    // 语义的改写（映射 alias → 真名、思考等级）在 forward 里做。
    let native = if ctx.images.is_none() && !ctx.embeddings && !ctx.tts && !ctx.transcription && !ctx.rerank && ctx.decision.is_none() && upstream::native_payload::eligible(ctx, &provider_id, target.account.as_ref())? { ctx.native } else { None };
    let send = match match native {
        Some(native) => upstream::native_payload::prepare(ctx, native, &provider_id, target.account.as_ref(), degraded),
        None => send_body(ctx, &provider_id, target.account.as_ref(), degraded).await,
    } {
        Ok(send) => send,
        Err(error) => {
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
    };
    // 「上游模型」列以**真名**为准：send_body 对自定义 id 是零改写（它记的
    // 是请求名），真名的解析与改写发生在 forward 内部 —— 这里按同源解析
    // 覆盖一次（note_upstream_model 是覆盖式，最后一次为准；空串被内部过滤）。
    let wire_model = if ctx.routing.group.is_some() || ctx.direct_model.is_some() { send.wire_model.clone() } else { custom_forward::cooldown_model(&provider_id, &model_of(ctx.body)) };
    ctx.telemetry.note_upstream_model(&wire_model);
    logging::verbose(
        "[Upstream]",
        &format!(
            "自定义转发 model={} stream={} account={} priority={} 出口={} provider={provider_id}",
            limit_model_label(&model_of(ctx.body), &custom_forward::cooldown_model(&provider_id, &model_of(ctx.body))),
            ctx.stream,
            target.account_id.as_deref().unwrap_or("-"),
            target
                .priority
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            describe_proxy(target.proxy.as_ref(), system_proxy_when_unset),
        ),
    );
    // ── 轮询档的 429 补救：换下一个出口原地重发 ────────────────────
    // OpenCode Zen 免费档的 429 是**按 IP** 判的（这个出口的免费额度用完，
    // 见 `core::proxy_rotate` 的模块头）——换一个出口往往就过了，而按「账号
    // 被限额」处理会白白把这台账号冷却掉。所以这里在轮询档上最多原地换
    // [`MAX_ROTATE_EXIT_RETRIES`] 个出口；都 429 才把错误交给调用方，走既有的
    // 「按模型冷却 + 顺延下一个账号」。
    //
    // 只对 429（`is_quota_limit`）动手：连接错误 / 5xx / 4xx 与出口无关，
    // 换出口只是白花一次往返（那类失败由调用方顺延下一个账号兜底）。
    let mut proxy = target.proxy.clone();
    let mut rotate_left = if custom_forward::is_rotate_account(target.account.as_ref()) {
        MAX_ROTATE_EXIT_RETRIES
    } else {
        0
    };
    let mut last_error = None;
    loop {
        if ctx.telemetry.replay_guard().blocked() {
            let error = last_error.unwrap_or_else(upstream::replay_guard::blocked_error);
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
        let direct_model = ctx.direct_model.as_ref().map(|_| model_of(ctx.body));
        let route_model = direct_model.as_deref()
            .or_else(|| ctx.routing.group.as_ref().map(|group| group.model.as_str()));
        let route_binding = if ctx.direct_model.is_none() && ctx.routing.group.is_some() {
            target
                .account
                .as_ref()
                .and_then(crate::server::core::routing_groups::candidate_custom_binding)
        } else {
            None
        };
        let attempt = if let Some(operation) = ctx.images {
            Box::pin(custom_forward::forward_images(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                operation,
                route_model,
                proxy.clone(),
                system_proxy_when_unset,
                ctx.telemetry,
            ))
            .await
        } else if ctx.embeddings {
            Box::pin(custom_forward::forward_embeddings(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                route_model,
                proxy.clone(),
                system_proxy_when_unset,
                ctx.telemetry,
            ))
            .await
        } else if ctx.tts {
            Box::pin(custom_forward::forward_tts(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                route_model,
                proxy.clone(),
                system_proxy_when_unset,
                ctx.telemetry,
            ))
            .await
        } else if ctx.transcription {
            Box::pin(custom_forward::forward_transcription(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                route_model,
                proxy.clone(),
                system_proxy_when_unset,
                ctx.telemetry,
            ))
            .await
        } else if ctx.rerank {
            Box::pin(custom_forward::forward_rerank(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                route_model,
                proxy.clone(),
                system_proxy_when_unset,
                ctx.telemetry,
            ))
            .await
        } else if let Some(decision_protocol) = ctx.decision {
            Box::pin(custom_forward::forward_decisions(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                decision_protocol,
                route_model,
                proxy.clone(),
                system_proxy_when_unset,
                ctx.telemetry,
            ))
            .await
        } else {
            Box::pin(custom_forward::forward(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                native.map(|native| native.protocol),
                ctx.client_headers,
                route_model,
                route_binding.as_ref(),
                proxy.clone(),
                system_proxy_when_unset,
                ctx.stream,
                ctx.telemetry,
                slot,
                connections,
            ))
            .await
        };
        match attempt
        {
            Ok(outcome) => {
                // 成功：明细记**上游真实状态码**（流式在 outcome 里、聚合恒 200）。
                // 限额标记的清理对自定义家是空操作 —— 它们的冷却由调用方的 429
                // 分支写入，成功清理走 `cap_cleared` 的同一条路径（这里与有状态
                // 路径一样在 outcome 到手后调用，见 attempt_stateful 的说明）。
                let status = match &outcome {
                    ForwardOutcome::Stream { status, .. } => i64::from(*status),
                    ForwardOutcome::Completion { .. } => 200,
                    ForwardOutcome::Native(response) => i64::from(response.status),
                };
                cap_cleared(
                    service,
                    &target,
                    &wire_model,
                    &limit_model_label(&model_of(ctx.body), &wire_model),
                    &Value::Null,
                    &provider_id,
                ).await;
                logging::verbose(
                    "[Upstream]",
                    &format!("自定义转发完成: HTTP {status}（{}ms）", logging::now_ms() - started_at),
                );
                ctx.telemetry.finish_last_attempt(Some(status), None);
                return Ok(outcome);
            }
            Err(mut error) => {
                if ctx.telemetry.replay_guard().blocked() || ctx.telemetry.response_started() {
                    ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    return Err(error);
                }
                let decision = upstream::error_policy::for_error_with(&budget.policy, &provider_id, &wire_model, &error, false);
                upstream::error_policy::attach(&mut error, &decision);
                upstream::error_policy::note(ctx.telemetry, &decision, None);
                if decision.hard_stop {
                    ctx.telemetry.record_capture_error(&error, budget.used(), true);
                    ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    return Err(error);
                }
                // 换出口重发（同一账号、同一条尝试明细：明细里追加一条内部重试，
                // 与「动作 0 换提示词重试」同一记账形态，见 `note_attempt_retry`）。
                if rotate_left > 0 && error.is_quota_limit() && decision.retries() && budget.can_wait_for(&decision, decision.retry_delay(0)) {
                    if let Some(account_id) = target.account_id.as_deref() {
                        let store = service.store.clone();
                        let account_id = account_id.to_string();
                        let next = crate::server::core::blocking::run(move || store.next_rotate_proxy(&account_id)).await;
                        if ctx.telemetry.replay_guard().blocked() {
                            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                            return Err(error);
                        }
                        match next? {
                            Ok(Some(next)) => {
                                let delay = decision.retry_delay(0);
                                if !budget.take_retry_for(&decision, delay) { return Err(error); }
                                rotate_left -= 1;
                                let reason = format!(
                                    "轮询换出口重试（下一个 {label}）：上游 {status} 表示该出口已用完额度",
                                    label = describe_proxy(Some(&next), false),
                                    status = error.status_code,
                                );
                                logging::verbose("[Upstream]", &format!("🔁 {reason}"));
                                ctx.telemetry.note_attempt_retry(
                                    &reason,
                                    Some(i64::from(error.status_code)),
                                    delay,
                                    Some(&error.message),
                                );
                                upstream::error_policy_send::sleep_or_cancel(ctx.telemetry, delay).await;
                                proxy = Some(next);
                                last_error = Some(error);
                                continue;
                            }
                            // 不是轮询档（理论上不会走到：上面已按它开门）——
                            // 按原错误收尾，不制造第二条消息
                            Ok(None) => {}
                            // 是轮询档但一条候选都取不出来（池空了 / 全被禁用）：
                            // 原错误更有信息量（上游为什么拒），换出口那件事
                            // 如实记一句到明细里，便于排障时区分两种成因
                            Err(reason) => {
                                ctx.telemetry.note_attempt_retry(&reason, None, 0, None);
                            }
                        }
                    }
                }
                if decision.retries() {
                    let delay = decision.retry_delay(0);
                    if budget.take_retry_for(&decision, delay) {
                        ctx.telemetry.record_capture_error(&error, budget.used().saturating_sub(1), false);
                        ctx.telemetry.note_attempt_retry("按统一错误规则在原账号重发", Some(i64::from(error.status_code)), delay, Some(&error.message));
                        upstream::error_policy_send::sleep_or_cancel(ctx.telemetry, delay).await;
                        last_error = Some(error);
                        continue;
                    }
                    upstream::error_policy::note(ctx.telemetry, &decision, Some("重发次数或累计等待已用尽，不缩短上游恢复时间"));
                }
                ctx.telemetry.record_capture_error(&error, budget.used(), budget.used() > 0);
                // 只在终端：这条错误会作为 GatewayError 抛回入口（或由调用方的
                // Err 分支顺延），由 `api::chat` / `api::protocol` 记进请求日志。
                logging::console_line(
                    "[CustomProvider]",
                    &format!("❌ {}", error.message),
                );
                ctx.telemetry
                    .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error);
            }
        }
    }
}

/// **有状态 provider** 的一次转发（架构文档 §4.2.1；`is_stateful` 为 true 的家走这条）。
///
/// ── 共用与不共用的部分（与无状态路径逐条对照）───────────────
/// ```text
///   共用：账号选路（全局队列里选出的 `target` 由调用方传入）、telemetry 记账、
///         成功后的限额标记清理、在途槽位（SlotHoldingStream）
///   不共用：build_chat_request / send_chat_request / classify_error 的三档动作
/// ```
///
/// ── 为什么这里**没有**账号轮换循环（核对结论，W5-T-d4）────────
/// 无状态路径的选路是个 `loop`：401/429 之后换下一个账号重发，依赖「上游给出
/// 可轮换的错误信号」。而 CatPaw 的原项目**没有任何轮换链路**：
///   - `catpaw-local-proxy` 全仓没有 429 判定（`grep -rn "429" *.mjs` 零命中），
///     也没有限额码解析；
///   - 账号是「用户在账号页选中的那一个」（`account-store.mjs` 的
///     `getCurrentCredentials`），切换账号只作废旧 conversation
///     （`account-routes.mjs` 的 `notifySwitch` → `clearClientToolSessions()`），
///     没有「失败 → 换人重试」的路径；
///   - 「会话正在执行中，无法创建新轮次」**不是**账号级限额：那是同一条
///     conversation 在上游仍 running，原实现的动作是 `turn/stop` + 自愈重开
///     （本项目的 `conversation::submit_round_with_self_heal`），与换账号无关。
/// 本函数内部对上游错误**不换账号不重试**（CatPaw 没有轮换信号）；
/// 外层按 `classify_conversation_error` 分类（默认 Fatal），限额先记账，
/// 再按账号队列顺延（见 `attempt_queue`）。
/// 选路仍然共用 —— 全局队列选到 CatPaw 的账号时才进入本函数。
///
/// ── 在途槽位（去重队列）─────────────────────────────────────
/// 无状态路径把槽位交给 `ForwardStream`；本路径的标准 Chat 流同样交由
/// `ForwardStream`，原生透传流（`Native`）则由 [`SlotHoldingStream`] 持槽，
/// 「槽位占到响应体发完」的语义在各形态上一致。
/// 账号级连接计数（`connections`）与它同一处理：成功转为流式时一同移交给流。
pub(in super::super) async fn attempt_stateful(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    provider_id: &str,
    adapter: &dyn ProviderAdapter,
    target: RouteTarget,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
    degraded: bool,
    budget: &mut RetryBudget,
) -> Result<ForwardOutcome, GatewayError> {
    if ctx.telemetry.replay_guard().blocked() { return Err(upstream::replay_guard::blocked_error()); }
    let model = model_of(ctx.body);
    // 没有账号记录（走默认登录态）时，只有声明了环境变量旁路的 provider 能继续
    // —— 与无状态路径同一判据与文案（`allows_anonymous_default_session`）
    if target.account_id.is_none() && !adapter.allows_anonymous_default_session() {
        return Err(GatewayError::with_status(
            503,
            format!(
                "{} 没有可用账号，无账号可转发：请在账号页添加并启用账号",
                adapter.label()
            ),
        ));
    }
    // 取凭证。失败**不致命**：真正的凭证问题会由 `forward_conversation` 内部
    // 给出更准的文案（例如「auth.json 缺失，请先在 CatPaw 桌面端登录」），
    // 这里提前报错反而会把「适配器其实能拿到凭证」的请求挡掉。注意 CatPaw
    // 没有刷新机制（§9.1）：`ensure_access_token` 只做存在性校验。
    if let Some(account_id) = target.account_id.clone() {
        if let Err(error) = adapter.ensure_access_token(&service.store, &account_id).await {
            if ctx.telemetry.replay_guard().blocked() { return Err(error); }
            if crate::server::core::providers::is_scoped_runtime_provider(provider_id)
                || adapter.forwards_response() && !adapter.is_stateful() {
                let name = account_label(target.account.as_ref(), &account_id, &Value::Null);
                ctx.telemetry.note_attempt(Some(&account_id), &name, provider_id);
                ctx.telemetry.note_attempt_started(provider_id, &name);
                ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error); // FULL CAS/来源/出口失败不能沿用旧凭证再发送。
            }
            logging::verbose(
                "[Upstream]",
                &format!(
                    "账号 {account_id} 的凭证准备失败（继续尝试转发）: {}",
                    error.message
                ),
            );
        }
    }
    // ── 内容处理：凭证已就绪、这一家**即将发送**，此刻才决定发送体 ────────
    // 与无状态路径同一时机与同一判据：选路失败（503/401）的请求走不到这里，
    // 不会产生一次「已转发的处理」；未勾选的家拿到的是客户端原始请求体。
    // `degraded` 由调用方（账号循环）给出：本路径**没有**就地补救（有状态
    // provider 一次转发就是一个会话轮次，没有「换提示词重发」这一步），
    // 但降级期内（状态机已生效）首发的提示词也要跟着换。
    let send = send_body(ctx, provider_id, target.account.as_ref(), degraded).await?;
    // 工具失败标记由实际出站桥接消费，不能提前清掉。
    let web_tools = crate::server::config::web_tools::enabled() && adapter.list_models().iter()
        .any(|model| upstream::web_tools::Profile::from_model(model).is_some());
    let stripped = if provider_id == crate::server::core::providers::claude_subscription::ID || web_tools {
        std::borrow::Cow::Borrowed(send.body.as_ref())
    } else { strip_internal_fields(&send.body) };
    let body: &serde_json::Value = &stripped;
    // 这一家实际收到的上游模型名 = 限额冷却键（与字节同源，见 `SendBody`）
    let wire_model = &send.wire_model;
    if ctx.telemetry.replay_guard().blocked() { return Err(upstream::replay_guard::blocked_error()); }
    // 旁路记账：本 provider + 本账号是这一轮的实际承载者（attempts +1）。
    // 账号展示名的兜底链与无状态路径同（账号名 → 会话昵称 → 账号 id）；
    // 这里没有会话对象可传（会话还没建），用公开形态的名字。
    // 算一次、两处用，理由同无状态路径。
    let attempt_account = account_label(
        target.account.as_ref(),
        target.account_id.as_deref().unwrap_or(""),
        &Value::Null,
    );
    ctx.telemetry.note_quota_channel(target.account.as_ref());
    ctx.telemetry
        .note_attempt(target.account_id.as_deref(), &attempt_account, provider_id);
    // 尝试明细的起头：与 note_attempt 配对（同上一条注释的说明）。
    // 本路径的定稿在下面 match 的两个分支里 —— 有状态 provider 没有账号轮换，
    // 所以一轮就是一条明细，链路至多一项（`provider_loop` 的 `'accounts` 循环
    // 仍可能在外层顺延到下一个账号，那会走本函数第二次调用）。
    let system_proxy = match ctx.proxy_override {
        Some(override_proxy) => override_proxy.is_system_proxy(),
        None => {
            target.proxy.is_none()
                && !crate::server::core::proxies::is_direct_config(
                    target.account.as_ref().and_then(|account| account.get("proxy")),
                )
        }
    };
    ctx.telemetry.note_attempt_started(provider_id, &attempt_account);
    ctx.telemetry.note_attempt_proxy(target.proxy.as_ref(), system_proxy);
    ctx.telemetry.note_upstream_model(wire_model);
    ctx.telemetry.note_upstream_reasoning(send.wire_reasoning.clone());
    if let Some(notice) = target.proxy_notice.as_deref() {
        ctx.telemetry.note_attempt_notice(notice);
    }
    let started_at = logging::now_ms();
    logging::verbose(
        "[Upstream]",
        &format!(
            "会话式转发 model={} stream={} account={} priority={} 出口={} provider={provider_id}",
            limit_model_label(&model, wire_model),
            ctx.stream,
            target.account_id.as_deref().unwrap_or("-"),
            target
                .priority
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            describe_proxy(target.proxy.as_ref(), system_proxy),
        ),
    );
    let forwarded = if ctx.tts {
        // 插件契约里还没有语音合成方法：与其把文本请求塞进对话通道让上游报错，
        // 不如在这里明确回 501，用户能一眼看出是插件能力缺口。
        Err(GatewayError::with_status(
            501,
            "该提供商的插件尚未声明语音合成能力（TTS），请改用自定义提供商的 Speech 协议",
        )
        .with_code("tts_not_supported"))
    } else if ctx.transcription {
        Err(GatewayError::with_status(
            501,
            "该提供商的插件尚未声明语音转写能力（ASR），请改用自定义提供商的 Transcription 协议",
        )
        .with_code("transcription_not_supported"))
    } else if let Some(operation) = ctx.images {
        adapter.forward_images(target.account_id.as_deref().unwrap_or(""), body,
            ctx.client_headers, target.proxy.clone(), operation, ctx.telemetry).await
    } else if let Some(native) = ctx.native.filter(|native| {
        crate::server::core::plugin_host::script::native::protocol(provider_id, wire_model) == Some(native.protocol)
            && native.protocol != crate::server::core::protocol::native::WireProtocol::Chat
    }) {
        let prepared = match upstream::native_payload::prepare(ctx, native, provider_id, target.account.as_ref(), degraded) {
            Ok(prepared) => prepared,
            Err(error) => {
                ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error);
            }
        };
        crate::server::core::plugin_host::script::native::forward(provider_id,
            target.account_id.as_deref().unwrap_or(""), prepared.body.into_owned(), ctx.client_headers,
            target.proxy.clone(), native.protocol, &model, ctx.stream, ctx.telemetry).await
    } else if ctx.native.is_some_and(|native| native.requires_native()) {
        Err(GatewayError::bad_request("当前账号所选模型无法承接此原生协议请求")
            .with_code("account_model_unavailable"))
    } else {
        upstream::plugin_forward::forward(
            adapter, &service.store, target.account_id.as_deref().unwrap_or(""), body,
            ctx.client_headers, target.proxy.clone(), ctx.stream, ctx.telemetry, budget,
        ).await
    };
    match forwarded {
        Ok(outcome) => {
            // 收到响应流还不能证明成功；提前写账号也会作废该流的条件冷却来源。
            let awaiting_workbuddy_stream = provider_id == "workbuddy"
                && crate::server::core::plugin_host::wasm::owns(provider_id)
                && matches!(&outcome, ForwardOutcome::Stream { .. });
            if !awaiting_workbuddy_stream {
                cap_cleared(
                    service,
                    &target,
                    wire_model,
                    &limit_model_label(&model, wire_model),
                    &Value::Null,
                    provider_id,
                ).await;
            }
            logging::verbose(
                "[Upstream]",
                &format!("会话式转发完成（{}ms）", logging::now_ms() - started_at),
            );
            // 明细定稿：这条路径的成功标志是「outcome 拿到了」（会话式转发的
            // 状态码由协议层自定，取不到上游 HTTP 码），所以 status 给 None、
            // 不带错误 —— 前端把它渲染成「成功」（无状态码）。
            ctx.telemetry.finish_last_attempt(None, None);
            // 会话适配器只收到上游真名；客户端别名由外层可信请求体恢复。
            // 插件路径返回的 Chat SSE 统一经由 `ForwardStream` 做 reasoning 合并、保活换行剥除
            // 与 model 回写（包括 DeepSeek 网页等有状态插件，避免逐词分片在客户端碎成多段），
            // 与无状态路径及非流式聚合同口径；`Native` 透传流仍落到下方的 `attach_slot`。
            let response_policy = frame_policy_of(adapter, &model, wire_model, ctx.routing.group.is_some());
            let outcome = match outcome {
                ForwardOutcome::Stream { status, stream } => {
                    return Ok(ForwardOutcome::Stream {
                        status,
                        stream: Box::new(upstream::ForwardStream::from_translated(
                            Box::pin(stream), slot.take(), connections.handoff(),
                            ctx.telemetry.clone(),
                            response_policy,
                        )),
                    });
                }
                ForwardOutcome::Completion { mut body } if response_policy.rewrite.is_some() => {
                    if let Some(current) = body.get_mut("model").filter(|value| value.as_str() != Some(model.as_str())) {
                        *current = Value::String(model);
                    }
                    ForwardOutcome::Completion { body }
                }
                other => other,
            };
            Ok(attach_slot(outcome, slot, connections))
        }
        // 内部原样返回错误；分类、限额冷却与换账号由外层 attempt_queue 处理。
        Err(error) => {
            // 只在终端：这条错误会作为 GatewayError 抛回入口，由 `api::chat` /
            // `api::protocol` 记进请求日志（明细的 error 也是同一条文案）。
            logging::console_line("[Upstream]", &format!("❌ {}", error.message));
            // 明细定稿：状态码取网关错误的（有状态路径的错误由适配器定档，
            // 502/500/上游码都可能），错误摘要用同一条文案 —— 与列表里
            // 「错误」列显示的是同一个根因。
            ctx.telemetry
                .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            Err(error)
        }
    }
}
