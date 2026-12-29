use std::collections::HashMap;

use serde_json::{json, Value};

use crate::server::config;
use crate::server::core::custom_providers;
use crate::server::core::providers::adapter::UpstreamErrorClass;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::super as upstream;
use super::account_send::{send_for_account, AccountSendArgs};
use super::budget::RetryBudget;
use super::custom_stateful::{attempt_custom, attempt_stateful};
use super::deliver::{deliver_response, DeliverArgs};
use super::helpers::{cap_cleared, limit_model_label, model_of};
use upstream::connections::ConnectionGuard;
use upstream::payload::{ProviderContext, SendBody};
use upstream::{account_label, cancellation, rotate, ForwardOutcome, InFlightGuard, UpstreamService, MAX_ROUTE_ATTEMPTS};

/// 账号循环：每一轮从候选池里按全局优先级选一个账号，用它所属家的适配器发一次。
///
/// 按 `is_stateful` 分流（架构文档 §4.2.1）：
///   - 无状态（workbuddy / 小浣熊 / AutoClaw）→ 下面这段「构造请求 → 发送 →
///     按分类动作」；
pub(super) async fn attempt_queue(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    provider_ids: &[&str],
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<ForwardOutcome, GatewayError> {
    let model = model_of(ctx.body);
    let model_label = if model.is_empty() { "(默认)".to_string() } else { model.clone() };
    // 限额冷却键的解析器：把请求名解析成**各家上游真名**（见 `routing::CooldownKeys`）。
    // 建一次、整条请求共用 —— 选路、429 记账、成功清理三处读的必须是同一个键，
    // 否则冷却会写在一个名字上、查在另一个名字上。
    let cooldown_keys = rotate::CooldownKeys::new(&model);
    // 会话粘性键（`route_state::conversation_key`）：优先取请求里的**显式会话
    // 标识**（trace 头 / `prompt_cache_key` / Claude Code 的 `metadata.user_id`
    // 等），都没有才回落到「模型 + 首条用户消息」的进程内哈希。空串 = 既没有
    // 标识、也没有可用的会话特征（无 messages），粘性自动不生效。整个请求周期
    // 只用这一个键 —— 429 顺延的后续选路查的是同一个会话，粘住的账号失败后
    // 同样顺延（粘性不等于无条件）。
    let conv_key = upstream::route_state::RouteState::conversation_key(ctx.client_headers, &ctx.body);
    let sticky_generation = service.route.sticky_generation();
    let sticky = upstream::error_policy_finish::StickyContext {
        key: &conv_key,
        model: &model,
        generation: sticky_generation,
    };
    let sticky_source = upstream::route_state::RouteState::conversation_source(ctx.client_headers, &ctx.body);
    if !conv_key.is_empty() {
        let mut decision = json!({
            "sessionId": upstream::route_sticky::entry_id(&conv_key, &model), "sessionSource": sticky_source,
            "strategy": ctx.routing.settings.strategy.as_str(), "sticky": ctx.routing.settings.sticky.as_str(),
            "scope": ctx.routing.scope, "configSnapshot": ctx.routing.json(),
        });
        if ctx.routing.settings.sticky.ttl_ms().is_some() { decision["stickyId"] = decision["sessionId"].clone(); }
        if let Some(group) = &ctx.routing.group {
            decision["blocked"] = json!(ctx.routing.group_projection.blocked.iter().take(12).collect::<Vec<_>>());
            decision["blockedTotal"] = ctx.routing.group_projection.blocked.len().into();
            decision["groupId"] = group.id.clone().into();
        }
        ctx.telemetry.set_route_decision(decision);
    }
    let mut conversation_ids = None;
    let mut tried_ids: Vec<String> = Vec::new();
    // ── 两份独立的预算（见 config::RetrySettings）─────────────────────
    //   - `budget`：同一个账号上还能**原地重发**几次。整份请求共用一份，
    //     由 `send_with_retry` 逐次扣减 —— 于是它天然花在「第一个真正发出去的
    //     账号」上，这正是「同一账号重试 N 次」该有的样子。
    //   - `switches_left`：这份请求还能**换几个账号**。换一次扣一次，由下面
    //     两条顺延路径扣（会话式失败 / 普通错误）。
    //
    // 两者互不抵扣：原地重发用尽不吃掉换号额度，换号也不重置重发预算 ——
    // 「先在当前账号试几次，实在不行再换号」这条直觉因此成立。
    //
    // 第二档按**账号**计、不分家：换到同一家的下一个账号，与换到另一家，
    // 都算一次换号。旧实现按提供商分段（同一家名下共用一份、只有跨家才重开），
    // 结果是「能换几个账号」根本没人管 —— 某家囤了 9 个账号时一次请求会一路
    // 试到第 10 个，而用户填的那个数字要等跨家才生效。
    let mut budget = RetryBudget::from_snapshot(ctx.error_policy.clone());
    let switch_total = ctx.error_policy.settings.switches as usize;
    let mut switches_left = switch_total;
    let mut decision = ctx.telemetry.route_decision().unwrap_or_else(|| json!({}));
    decision["errorPolicyConfig"] = json!({ "revision": config::error_policy::revision(&ctx.error_policy),
        "resends": budget.total, "switches": switch_total, "waitBudgetSeconds": ctx.error_policy.settings.wait_budget_seconds });
    ctx.telemetry.set_route_decision(decision);
    // ── 系统提示词的降级标记（对应参考项目的 `degradedApplied`）────────
    // `true` = **降级期已生效**：进入本请求时降级期已经开着（状态机在别的请求
    // 里被触发过），或本请求撞了内容拦截后由下面「动作 0」置位。置位后不再重复
    // 触发 —— 一次请求最多补救一次。
    //
    // 这里只读「降级期开着没有」，**不**再并进模式判定：模式现在可以**按家**
    // 不同（`config::KEY_PROMPT_PROVIDERS`），而此刻还没选到哪一家。真正决定
    // 「这一家要不要换成中性提示词」的是 `PromptChoice::text_for`（那家的模式
    // 不可降级时它照样返回自己的文本），下面「动作 0」的重试条件同理按**当次
    // 承载家**判定。
    let degraded = crate::server::core::degrade::active();
    // 各家的发送体：某一家即将发送前按作用范围决定一次，换到**同一家同池**的
    // 另一个账号时复用（不重复处理、不重复统计）。键带账号的池（Cline 的账号
    // 记录有 `free`/`pass`）：发送名跟着实际承载的账号所在池走
    // （`wire_target_for_provider`），跨池账号的发送名不同，各算一份。
    // 勾选的家用处理副本，未勾选的用原始 body。
    //
    // 键的第三维是**降级标记**：内容拦截后本请求会换中性提示词（见「动作 0」），
    // 那一份发送体是另一份副本，键不同就自然落进另一条缓存项 —— 不必手工失效
    // 缓存，也不会把「降级前那份」错发给后面的账号。
    //
    // 值里同时带着**该家实际收到的上游模型名**（`SendBody::wire_model`）——
    // 它是限额冷却的键，与发出去的字节同源（见 `payload::SendBody`）。
    // 缓存因此不只省一次脱敏：429 记账与成功清理都从这里取真名，不必再解析一遍。
    let mut send_cache: HashMap<(&'static str, String, String, bool), SendBody<'_>> = HashMap::new();
    let mut last_error = None;
    let mut context_failover_floor: Option<u64> = None;

    // 标签是必需的：下面「429 降级到下一个账号」发生在**内层发送循环**里，
    // 裸 `continue` 会回到内层（用同一个账号再发一次，正好是要避免的事）。
    // `continue 'accounts` 才表达「换队列里的下一个账号」。
    'accounts: for _ in 0..=MAX_ROUTE_ATTEMPTS {
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(upstream::replay_guard::blocked_error));
        }
        // ── 手动终止：每一轮选路之前先看令牌 ────────────────────────
        // 覆盖「回到循环」的所有时刻：去重排队、退避睡眠、换号顺延、上游
        // 响应之后的下一轮。更细的等待点（等响应头、退避）由 `send_with_retry`
        // 各自 select 令牌，这里兜住其余（含会话式 / 自定义家的两轮之间）。
        // 此刻没有在途尝试需要定稿（上一轮的两个出口都已记过明细），直接返回。
        if ctx.telemetry.is_cancelled() {
            return Err(cancellation::cancelled_error());
        }
        let mut target = match upstream::account_admission::select(
            service, provider_ids, &cooldown_keys, &tried_ids, ctx.pinned_account,
            &conv_key, &ctx.routing, context_failover_floor, connections, ctx.telemetry,
        ).await {
            Ok(target) => target,
            Err(error) => {
                if let Some(snapshot) = error.route_snapshot() {
                    ctx.telemetry.set_route_decision(snapshot.clone());
                }
                return Err(error);
            }
        };
        if let Some(override_proxy) = ctx.proxy_override {
            target.proxy = override_proxy.resolved().cloned();
            target.proxy_notice = None;
        } else if target.proxy_notice.is_some()
        {
            return Err(GatewayError::with_status(400,
                "指定账号的代理不可用；未回退直连、系统代理或其他账号")
                .with_code("account_proxy_unavailable"));
        }
        let direct = match ctx.proxy_override {
            Some(override_proxy) => override_proxy.is_direct(),
            None => target.account.as_ref().is_some_and(|account| {
                crate::server::core::proxies::is_direct_config(account.get("proxy"))
            }),
        };
        let egress_direct = match ctx.proxy_override {
            Some(override_proxy) => override_proxy.is_direct(),
            None => direct || (target.proxy.is_none()
                && !crate::server::core::custom_providers::is_custom_provider_id(&target.provider)
                && crate::server::core::providers::kind_from_id(&target.provider)
                    .is_some_and(|kind| !crate::server::core::providers::adapter::adapter_for(kind).system_proxy_when_unset())),
        };
        crate::server::core::plugin_host::account_egress::select(
            &target.provider, target.account_id.as_deref().unwrap_or(""), target.proxy.as_ref(), egress_direct,
        );
        // 决策快照挂进 telemetry（最后一次为准：请求日志的「路由回放」显示
        // 的是最终承载那次选路的完整排序 —— 与 attempts 明细的换号链互补，
        // 那边回答「试了谁」，这边回答「当时为什么这么排」）。
        if let Some(mut decision) = target.decision.clone() {
            decision["sessionSource"] = Value::String(sticky_source.to_string());
            ctx.telemetry.set_route_decision(decision);
        }
        if let Some(model) = &ctx.direct_model {
            if let Some(account) = target.account.as_mut() { account["routingModel"] = model.clone().into(); }
        }
        if let Some(outcome) = upstream::vision_compat::before_target(service, ctx, &target, slot, connections).await? {
            return Ok(outcome);
        }
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(upstream::replay_guard::blocked_error));
        }
        let attempt_key = target.attempt_key().unwrap_or_default();
        let selected_model = target.account.as_ref().and_then(crate::server::core::routing_groups::candidate_cache_model)
            .map(str::to_string).unwrap_or_else(|| model.clone());
        budget.model = selected_model.clone();
        // ── 自定义提供商的分流（第二阶段；与下面的 is_stateful 同形状）──
        // 位置在 `kind_from_id` 之前：custom id **不进** `ProviderKind`
        // （「不认识就是不认识」的全仓口径，见 `custom_providers` 的模块头），
        // 它有自己的「一次发送」（`providers::custom::forward`）。选路是共用的
        // —— 自定义账号就在全局队列里（`RouteTarget.provider` 对它就是
        // custom id，`provider_of` 天然兼容），分派只替换发送动作。
        if custom_providers::is_custom_provider_id(&target.provider) {
            let failed_target = target.clone();
            let custom_account_id = target.account_id.clone();
            match attempt_custom(service, ctx, target, slot, connections, degraded, &mut budget).await {
                Ok(outcome) => {
                    if let Some(account_id) = custom_account_id.as_deref() {
                        let clear_model = failed_target.account.as_ref()
                            .map(|account| cooldown_keys.for_account(account))
                            .unwrap_or_else(|| cooldown_keys.for_provider(&failed_target.provider));
                        service.route.sticky_bind(
                            &conv_key, &model, &attempt_key, sticky_source,
                            ctx.routing.api_key_id.as_deref(), ctx.routing.api_key_name.as_deref(),
                            logging::now_ms(), ctx.routing.settings.sticky.ttl_ms().unwrap_or(0), sticky_generation,
                        );
                        service.route.backoff_clear(account_id);
                        service.route.sink_clear_scoped(account_id, &failed_target.provider, &clear_model);
                    }
                    return Ok(outcome);
                },
                Err(error) => {
                    if error.code.as_deref() == Some("privacy_blocked") { return Err(error); }
                    if upstream::vision_compat::handles_error(ctx, &error) { return Err(error); }
                    // 手动终止优先（与无状态路径同一判定与理由）：不把已受理的
                    // 终止当成「这一轮失败」去顺延下一个账号
                    if ctx.telemetry.is_cancelled() {
                        ctx.telemetry.finish_last_attempt(
                            Some(cancellation::MANUAL_TERMINATED_STATUS),
                            Some(cancellation::MANUAL_TERMINATED),
                        );
                        return Err(cancellation::cancelled_error());
                    }
                    let mut error = error;
                    if upstream::error_policy_finish::finish_failure(service, ctx, provider_ids, &cooldown_keys,
                        &failed_target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky) {
                        note_context_failover(&mut context_failover_floor, &failed_target, &cooldown_keys, &error);
                        last_error = Some(error); continue 'accounts;
                    }
                    ctx.telemetry.record_capture_error(&error, budget.used().max(tried_ids.len()), true);
                    return Err(error);

                }
            }
        }
        if ctx.embeddings {
            return Err(GatewayError::bad_request(format!(
                "提供商「{}」不支持 Embeddings 嵌入接口",
                target.provider
            ))
            .with_code("embeddings_unsupported_provider"));
        }
        if ctx.rerank {
            return Err(GatewayError::bad_request(format!(
                "提供商「{}」不支持 Rerank 重排接口",
                target.provider
            ))
            .with_code("rerank_unsupported_provider"));
        }
        if ctx.decision.is_some() {
            return Err(GatewayError::bad_request(format!(
                "提供商「{}」不支持决策评估（Decisions / System One）接口",
                target.provider
            ))
            .with_code("decision_unsupported_provider"));
        }
        if ctx.tts {
            return Err(GatewayError::with_status(
                501,
                "该提供商尚未声明语音合成能力（TTS），请改用自定义提供商的 Speech 协议",
            )
            .with_code("tts_not_supported"));
        }
        if ctx.transcription {
            return Err(GatewayError::with_status(
                501,
                "该提供商尚未声明语音转写能力（ASR），请改用自定义提供商的 Transcription 协议",
            )
            .with_code("transcription_not_supported"));
        }
        // 查表与租约登记原子完成；切换期间等待新执行体，不消耗上游重试预算。
        let ready = crate::server::core::providers::adapter::adapter_by_id_ready(&target.provider);
        let adapter_handle = if let Some(token) = ctx.telemetry.cancel_token() {
            tokio::select! {
                biased;
                _ = token.cancelled() => return Err(cancellation::cancelled_error()),
                result = ready => result?,
            }
        } else { ready.await? }.ok_or_else(|| {
            GatewayError::with_status(
                503,
                format!("账号所属提供商「{}」未知，无法转发", target.provider),
            )
        })?;
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(upstream::replay_guard::blocked_error));
        }
        let adapter = adapter_handle.as_ref();
        let provider_id = adapter.provider_id();
        let subscription_native = ctx.native.filter(|native| ctx.images.is_none()
            && !ctx.tts
            && !ctx.transcription
            && crate::server::core::providers::subscriptions::native_protocol(provider_id) == Some(native.protocol));
        // 没有「按家重置预算」这一步了：两份预算都在循环外开好、整份请求共用
        // （理由见上面的注释）。`provider_id` 仍然要取 —— 下面的发送体缓存、
        // 日志与遥测记账都用它。
        // 会话式通道只服务「一次对话请求就是一个会话轮次」的家；生图请求走
        // 图片通道（`build_image_request_async`），不能被会话式分支截走。
        // 豆包工作两者都声明（会话式对话 + 对话流里的生图任务），漏了这半个
        // 判据时生图体会被当成对话体发进 `conversation`，插件按对话协议解析
        // 立刻报「messages 必须包含消息」——症状与账号无关，换个账号也一样。
        if adapter.forwards_response() && ctx.images.is_none() || adapter.forwards_images() && ctx.images.is_some() {
            // 会话式转发（CatPaw）内部没有轮换，但**队列的兜底仍然生效**：
            // 它失败了就把它记入已尝试、回到循环挑下一个账号 —— 可能已经换了一家。
            // 没有下一个可用账号时，把这个错误原样透传（它的文案最贴近真实原因）。
            let stateful_account_id = target.account_id.clone();
            let failed_target = target.clone();
            match attempt_stateful(
                service,
                ctx,
                provider_id,
                adapter,
                target,
                slot,
                connections,
                degraded,
                &mut budget,
            )
            .await
            {
                Ok(outcome) => {
                    if let Some(account_id) = stateful_account_id.as_deref() {
                        let clear_model = failed_target.account.as_ref()
                            .map(|account| cooldown_keys.for_account(account))
                            .unwrap_or_else(|| cooldown_keys.for_provider(provider_id));
                        service.route.sticky_bind(
                            &conv_key, &model, &attempt_key, sticky_source,
                            ctx.routing.api_key_id.as_deref(), ctx.routing.api_key_name.as_deref(),
                            logging::now_ms(), ctx.routing.settings.sticky.ttl_ms().unwrap_or(0), sticky_generation,
                        );
                        service.route.backoff_clear(account_id);
                        service.route.sink_clear_scoped(account_id, provider_id, &clear_model);
                        cap_cleared(
                            service,
                            &failed_target,
                            &clear_model,
                            &limit_model_label(&model, &clear_model),
                            &Value::Null,
                            provider_id,
                        ).await;
                    }
                    return Ok(crate::server::core::plugin_host::hold_adapter(outcome, adapter_handle));
                },
                Err(error) => {
                    if error.code.as_deref() == Some("privacy_blocked") { return Err(error); }
                    // 手动终止优先（与无状态 / 自定义两条路径同一判定与理由）：
                    // 会话式这一轮已经结束，但用户要的是终止 —— 不把它当成
                    // 普通失败去顺延下一个账号（那会把终止拖成另一轮转发）
                    if ctx.telemetry.is_cancelled() {
                        ctx.telemetry.finish_last_attempt(
                            Some(cancellation::MANUAL_TERMINATED_STATUS),
                            Some(cancellation::MANUAL_TERMINATED),
                        );
                        return Err(cancellation::cancelled_error());
                    }
                    if matches!(error.code.as_deref(), Some("plugin_busy" | "gateway_busy" | "account_busy" | "account_queue_full" | "gateway_shutting_down" | "plugin_resource_limit"
                        | "plugin_protocol_error" | "plugin_trap" | "plugin_response_started" | "web_tools_invalid_request")) {
                        upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                        return Err(error);
                    }
                    if upstream::vision_compat::handles_error(ctx, &error) { return Err(error); }
                    if matches!(error.conversation_class, Some(UpstreamErrorClass::TokenExpired { .. }))
                        && !adapter.supports_refresh()
                    {
                        if let Some(account_id) = stateful_account_id.as_deref() {
                            if !crate::server::core::blocking::in_place(|| service.store.needs_relogin(account_id)) {
                                crate::server::core::blocking::in_place(|| service.store.set_needs_relogin(
                                    account_id,
                                    Some("上游拒绝了这个登录态（会话已失效）"),
                                ));
                            }
                        }
                    }
                    if stateful_account_id.is_some() && !ctx.telemetry.replay_guard().blocked() {
                        if !tried_ids.contains(&attempt_key) {
                            tried_ids.push(attempt_key.clone());
                        }
                    }
                    let mut error = error;
                    if upstream::error_policy_finish::finish_failure(service, ctx, provider_ids, &cooldown_keys,
                        &failed_target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky) {
                        note_context_failover(&mut context_failover_floor, &failed_target, &cooldown_keys, &error);
                        last_error = Some(error); continue 'accounts;
                    }
                    ctx.telemetry.record_capture_error(&error, budget.used().max(tried_ids.len()), true);
                    return Err(error);

                }
            }
        }
        // 没有账号记录（选路回落到默认登录态）时，只有声明了环境变量旁路的
        // provider 才能继续 —— 否则下一步 session_for 会去「该 provider 的
        // 当前账号」里找，找不到就是 401。提前拦住能把原因说清楚。
        if target.account_id.is_none() && !adapter.allows_anonymous_default_session() {
            return Err(GatewayError::with_status(
                503,
                "没有可用账号，无账号可转发：请在账号页添加并启用账号",
            ));
        }
        let mut session = match rotate::session_for(service, provider_id, target.account_id.as_deref()).await {
            Ok(session) => session,
            Err(error) => {
                if ctx.telemetry.replay_guard().blocked() { return Err(error); }
                // ── 默认登录态的兜底（Agent2API W3-T4）──────────────────
                // `session_for(None)` 只认「auth 层认识的默认登录态」：workbuddy 是
                // `WORKBUDDY_TOKEN` 环境变量 + 账号文件派生的当前账号。小浣熊的
                // 旁路凭证（`RACCOON_TOKEN`）不在那一层，而它的**账号文件里可能
                // 一条记录都没有**（脚本/CI 用户的常规用法）—— 那种情况下
                // 上面的调用必然 401。
                //
                // 兜底只对**自己声明了匿名默认会话**的 provider 生效
                // （`allows_anonymous_default_session`），且仅在没有指定账号时：
                // 适配器给出的 token 单独构成一个最小会话（只有 Authorization
                // 需要它），不覆盖 workbuddy 那条已经能拿到完整会话的路径 ——
                // 所以既有行为逐字不变。
                if target.account_id.is_none() && adapter.allows_anonymous_default_session() {
                    match adapter.ensure_access_token(&service.store, "").await {
                        Ok(token) if !token.is_empty() => json!({
                            "auth": {
                                "accessToken": token,
                                "tokenType": "Bearer",
                            },
                        }),
                        // 适配器也拿不到凭证：返回**原始错误**（它比 401「请先登录」
                        // 更贴近真实原因，例如环境变量为空、auth.json 缺失）
                        _ => return Err(error),
                    }
                } else {
                    return Err(error);
                }
            }
        };
        // ── 凭证可用性（架构文档 §4.2 的 ensure_access_token）──────────
        // 显式选中的账号在这里补一次「临期主动刷新」：改造前只有默认登录态
        // 走 get_current_session 时才刷新，多账号链路上一个即将过期的 token
        // 会直接打到上游吃 401。刷新结果由适配器回写 store，随后重取会话。
        //
        // **失败不致命**：ensure 报错（例如该账号的刷新正被另一处进行中，
        // auth 层给 409）时沿用 store 里现有的 token 继续发 —— 真正的 token
        // 失效由 401 → refresh_access_token 那条路径兜底，这里提前报错
        // 反而会让一个本来能成功的请求失败。
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(upstream::replay_guard::blocked_error));
        }
        if let Some(account_id) = target.account_id.clone() {
            match adapter.ensure_access_token(&service.store, &account_id).await {
                Ok(_) => {
                    // 刷新可能已回写：重取会话，让头里的 token 是最新的
                    if let Ok(fresh) =
                        rotate::session_for(service, provider_id, Some(&account_id)).await
                    {
                        session = fresh;
                    }
                }
                Err(error) if ctx.telemetry.replay_guard().blocked() => {
                    upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                    return Err(error);
                }
                Err(error) if crate::server::core::providers::subscriptions::contains(provider_id) => {
                    let name = account_label(target.account.as_ref(), &account_id, &session);
                    ctx.telemetry.note_attempt(Some(&account_id), &name, provider_id);
                    ctx.telemetry.note_attempt_started(provider_id, &name);
                    ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                    return Err(error);
                }
                Err(error) => logging::verbose(
                    "[Upstream]",
                    &format!(
                        "账号 {account_id} 的凭证准备失败（沿用现有 token）: {}",
                        error.message
                    ),
                ),
            }
        }
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(upstream::replay_guard::blocked_error));
        }
        // ── 旁路记账：本 provider + 本账号是这一轮的实际承载者 ──────────
        // 账号展示名算一次、两处用（`note_attempt` 的 account_name 与
        // `note_attempt_started` 的 account）：弹层里「这一轮谁在承载」与
        // 报表的账号列因此不可能对不上。
        let attempt_account = account_label(
            target.account.as_ref(),
            target.account_id.as_deref().unwrap_or(""),
            &session,
        );
        ctx.telemetry.note_quota_channel(target.account.as_ref());
        ctx.telemetry.note_attempt(
            target.account_id.as_deref(),
            &attempt_account,
            provider_id,
        );
        // 尝试明细的「起头」：本轮的承载者定了，结果稍后由下面两个出口补上
        // （成功出口 / 失败出口）。与 note_attempt 必须成对且在它之后 ——
        // 明细的条数因此恒等于 attempts，前端「共 N 次尝试」与链长对得上。
        // 放在这里而不是 send_with_retry 里：函数内那层退避重试（同账号重发）
        // **不算一次新尝试**（口径见 TelemetrySnapshot::attempts 的说明），
        // 若在循环里起头就会多出几条「同名同账号」的重复项。
        ctx.telemetry.note_attempt_started(provider_id, &attempt_account);
        ctx.telemetry.note_attempt_proxy(target.proxy.as_ref(), target.proxy.is_none() && !direct);
        // 代理回退提示：选路时记下的「代理不可用、本次直连」跟着这一轮走
        // （改造前它是一行运行日志，见 `with_proxy_notice`）
        if let Some(notice) = target.proxy_notice.as_deref() {
            ctx.telemetry.note_attempt_notice(notice);
        }

        let Some(sent) = send_for_account(AccountSendArgs {
            service,
            ctx,
            provider_ids,
            provider_id,
            adapter,
            target: &mut target,
            session: &mut session,
            model: &model,
            model_label: &model_label,
            direct,
            conv_key: &conv_key,
            sticky_source,
            sticky_generation,
            selected_model: &selected_model,
            attempt_key: &attempt_key,
            subscription_native,
            cooldown_keys: &cooldown_keys,
            sticky,
            conversation_ids: &mut conversation_ids,
            tried_ids: &mut tried_ids,
            budget: &mut budget,
            switches_left: &mut switches_left,
            switch_total,
            degraded,
            send_cache: &mut send_cache,
            last_error: &mut last_error,
        })
        .await?
        else {
            if let Some(error) = last_error.as_ref() {
                note_context_failover(&mut context_failover_floor, &target, &cooldown_keys, error);
            }
            continue 'accounts;
        };
        let response = sent.response;
        let wire_model = sent.wire_model;
        let response_protocol = sent.response_protocol;
        let antigravity_session = sent.antigravity_session;
        let native_tools = sent.native_tools;
        let started_at = sent.started_at;

        // 请求成功：该账号对该模型的限额标记（如有）已失效，清除。
        // 键是**上游真名**（与写入侧、判定侧同一个键，见 `routing::CooldownKeys`）。
        cap_cleared(
            service,
            &target,
            &wire_model,
            &limit_model_label(&model, &wire_model),
            &session,
            provider_id,
        ).await;
        logging::verbose(
            "[Upstream]",
            &format!(
                "上游响应 HTTP {}（{}ms）",
                response.status().as_u16(),
                logging::now_ms() - started_at
            ),
        );

        let response = match response {
            upstream::images::ImageResponse::Complete(body) => {
                return Ok(ForwardOutcome::Completion { body });
            }
            upstream::images::ImageResponse::Live(response) => response,
        };

        match deliver_response(DeliverArgs {
            service,
            ctx,
            provider_ids,
            provider_id,
            adapter_handle,
            target: &target,
            response,
            model: &model,
            wire_model: &wire_model,
            response_protocol,
            subscription_native: subscription_native.is_some(),
            antigravity_session: &antigravity_session,
            native_tools,
            cooldown_keys: &cooldown_keys,
            sticky,
            tried_ids: &mut tried_ids,
            budget: &budget,
            switches_left: &mut switches_left,
            switch_total,
            last_error: &mut last_error,
            slot,
            connections,
        })
        .await?
        {
            Some(outcome) => return Ok(outcome),
            None => {
                if let Some(error) = last_error.as_ref() {
                    note_context_failover(&mut context_failover_floor, &target, &cooldown_keys, error);
                }
                continue 'accounts;
            }
        }
    }
    Err(GatewayError::with_status(500, "上游转发重试次数超限"))
}

fn note_context_failover(
    floor: &mut Option<u64>,
    target: &upstream::RouteTarget,
    keys: &rotate::CooldownKeys<'_>,
    error: &GatewayError,
) {
    if !error.routing_error.as_ref().is_some_and(|decision| decision.context_length_exceeded) {
        return;
    }
    let failed_cap = rotate::declared_max_input_tokens_for_target(target, keys).unwrap_or(0);
    *floor = Some(floor.map_or(failed_cap, |prev| prev.max(failed_cap)));
}
