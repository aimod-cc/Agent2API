use std::collections::HashMap;

use serde_json::{json, Value};

use crate::server::core::protocol::strip_internal_fields;
use crate::server::core::providers::adapter::{ProviderAdapter, UpstreamErrorClass, UpstreamResponse};
use crate::server::core::providers::readiness;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::super as upstream;
use super::budget::{defer_to_next_account, take_switch, RetryBudget};
use super::helpers::model_of;
use upstream::payload::{send_body, ProviderContext, SendBody};
use upstream::request::TransportRequest;
use upstream::{cancellation, describe_proxy, rotate, RouteTarget, UpstreamService};

pub(super) struct AccountSendSuccess {
    pub(super) response: upstream::images::ImageResponse,
    pub(super) wire_model: String,
    pub(super) response_protocol: UpstreamResponse,
    pub(super) antigravity_session: String,
    pub(super) native_tools: Vec<String>,
    pub(super) started_at: i64,
}

pub(super) struct AccountSendArgs<'a, 'b> {
    pub(super) service: &'a UpstreamService,
    pub(super) ctx: &'b ProviderContext<'b>,
    pub(super) provider_ids: &'a [&'a str],
    pub(super) provider_id: &'static str,
    pub(super) adapter: &'a dyn ProviderAdapter,
    pub(super) target: &'a mut RouteTarget,
    pub(super) session: &'a mut Value,
    pub(super) model: &'a str,
    pub(super) model_label: &'a str,
    pub(super) direct: bool,
    pub(super) conv_key: &'a str,
    pub(super) sticky_source: &'a str,
    pub(super) sticky_generation: u64,
    pub(super) selected_model: &'a str,
    pub(super) attempt_key: &'a str,
    pub(super) subscription_native: Option<&'a crate::server::core::protocol::native::NativeRequest>,
    pub(super) cooldown_keys: &'a rotate::CooldownKeys<'a>,
    pub(super) sticky: upstream::error_policy_finish::StickyContext<'a>,
    pub(super) conversation_ids: &'a mut Option<upstream::conversation_ids::ConversationIds>,
    pub(super) tried_ids: &'a mut Vec<String>,
    pub(super) budget: &'a mut RetryBudget,
    pub(super) switches_left: &'a mut usize,
    pub(super) switch_total: usize,
    pub(super) degraded: bool,
    pub(super) send_cache: &'a mut HashMap<(&'static str, String, String, bool), SendBody<'b>>,
    pub(super) last_error: &'a mut Option<GatewayError>,
}

pub(super) async fn send_for_account<'a, 'b>(
    args: AccountSendArgs<'a, 'b>,
) -> Result<Option<AccountSendSuccess>, GatewayError> {
    let service = args.service;
    let ctx = args.ctx;
    let provider_ids = args.provider_ids;
    let provider_id = args.provider_id;
    let adapter = args.adapter;
    let target = args.target;
    let session = args.session;
    let model = args.model;
    let model_label = args.model_label;
    let direct = args.direct;
    let conv_key = args.conv_key;
    let sticky_source = args.sticky_source;
    let sticky_generation = args.sticky_generation;
    let selected_model = args.selected_model.to_string();
    let attempt_key = args.attempt_key.to_string();
    let subscription_native = args.subscription_native;
    let cooldown_keys = args.cooldown_keys;
    let sticky = args.sticky;
    let conversation_ids = args.conversation_ids;
    let tried_ids = args.tried_ids;
    let budget = args.budget;
    let switches_left = args.switches_left;
    let switch_total = args.switch_total;
    let degraded = args.degraded;
    let send_cache = args.send_cache;
    let last_error = args.last_error;

    // ── 内容处理：凭证已就绪、这一家**即将发送**，此刻才决定发送体 ────
    // 位置在选路/凭证之后：没有可用账号（上面的 503/401 提前返回）的请求
    // 走不到这里，不会产生一次「已转发的处理」统计。账号的池进缓存键，
    // 让发送名随实际承载的账号走（同池换账号复用，跨池各算一份）。
    //
    // **发送体在下面那层发送循环里取**（不是在这里取一次就固定）：内容拦截
    // 后的补救是「换中性提示词再发一次」，那一份要靠 `degraded` 翻转后重新
    // 计算（见「动作 0」）。池名在这里算一次，循环里只借用。
    let account_pool = target
        .account
        .as_ref()
        .and_then(|account| account.get("pool"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    // ── 一次账号内的发送链：最多三次（首次 + 内容拦截补救一次 + 401 刷新重试一次）──
    // 为什么把刷新重试并进同一个循环：重试**自己也可能是** 429
    // （额度确实用尽）。若把它当成独立分支直接返回，就会把一条限额错误
    // 当成终态发给客户端 —— 而正确的动作是「标记冷却 + 降级到下一个账号」。
    // 并进同一循环后，两次发送的错误走同一套分类处理。
    //
    // 同一层还承载「内容拦截 → 换中性提示词重试一次」（动作 0）：它同样是
    // 「不换账号、就地再发一次」，只是换了 body 而不是凭证。两个 `continue`
    // 各自有一个一次性开关（`degraded` / `refreshed`），所以迭代次数有上界
    // ——不存在「一直重发」的路径。
    let started_at = logging::now_ms();
    let mut refreshed = false;
    // 第三个元素是上游响应的协议（适配器在构造请求时给出）：chat 之外
    // 还要在下面套一层响应翻译，见 `UpstreamResponse` 的说明。第四个元素是
    // Antigravity 请求信封里的会话键（签名缓存兜底档的写入键，issue #291；
    // 其余家是空串 —— 提取见循环内唯一那条成功 break）
    let mut native_tools;
    loop {
        if ctx.telemetry.replay_guard().blocked() {
            let error = last_error.take().unwrap_or_else(upstream::replay_guard::blocked_error);
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
        // 发送体在这一轮发送前取一次（同一家同池同降级状态下复用缓存项）：
        // 借用在本次迭代内有效，`continue`（401 刷新 / 内容拦截补救）时
        // 重新取 —— 于是「换了 body 的那次重试」拿到的一定是新的一份。
        //
        // ── 为什么不再用 `or_insert_with`（插件架构改动）───────────
        // `send_body` 现在是 async（要问插件家「这个思考档位怎么翻译」），
        // 而 `or_insert_with` 的闭包不能 await。改成「先查、miss 时 await
        // 生成、再插入」—— 语义等价，代价是 miss 那次多一次哈希查找。
        let cache_key = (provider_id, account_pool.clone(), selected_model.clone(), degraded);
        if !send_cache.contains_key(&cache_key) {
            let built = if let Some(native) = subscription_native {
                let mut prepared = match upstream::native_payload::prepare(ctx, native, provider_id, target.account.as_ref(), degraded) {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                        return Err(error);
                    }
                };
                if ctx.direct_model.is_none() {
                    let requested = model_of(ctx.body);
                    let candidate = target
                        .account
                        .as_ref()
                        .and_then(crate::server::core::routing_groups::candidate_model);
                    let wire = match candidate {
                        Some(model) => crate::server::core::providers::catalog::direct_wire_target_for_provider(
                            model,
                            provider_id,
                        ),
                        None => crate::server::core::providers::catalog::wire_target_for_provider(
                            &requested,
                            provider_id,
                            target.account.as_ref(),
                        ),
                    };
                    prepared.wire_model = wire.model;
                    prepared.body.to_mut()["model"] = json!(prepared.wire_model);
                    prepared.wire_reasoning = upstream::payload::apply_reasoning(
                        &mut prepared.body, provider_id, &requested, &prepared.wire_model, wire.reasoning.as_deref(),
                    ).await;
                }
                prepared
            } else {
                match send_body(ctx, provider_id, target.account.as_ref(), degraded).await {
                    Ok(send) => send,
                    Err(error) => {
                        ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                        return Err(error);
                    }
                }
            };
            send_cache.insert(cache_key.clone(), built);
        }
        let send = match send_cache.get(&cache_key) {
            Some(send) => send,
            None => {
                // 上面刚插过；走到这里说明缓存被并发清空了（不该发生）。
                // 报错比 panic 安全（release 是 panic=abort）。
                return Err(GatewayError::with_status(
                    500,
                    "发送体缓存异常：插入后立刻读不到",
                ));
            }
        };
        // 协议转换所需的内部字段仅交给本体转换器，最终发送体再统一清理。
        let stripped = if crate::server::core::providers::subscriptions::native_protocol(provider_id).is_some() {
            std::borrow::Cow::Borrowed(send.body.as_ref())
        } else { strip_internal_fields(&send.body) };
        let body: &serde_json::Value = &stripped;
        // 这一家实际收到的上游模型名 = 它的限额冷却键（与字节同源，见 `SendBody`）。
        // 随发送体一起取（发送体换了，真名也随之重算），成功时随返回值交给
        // 循环外（`cap_cleared` 要读它）—— 所以它是 break 的第二个元素。
        let wire_model = send.wire_model.clone();
        ctx.telemetry.note_upstream_model(&wire_model);
        ctx.telemetry.note_upstream_reasoning(send.wire_reasoning.clone());
        // 构造请求计划**可能失败**（适配器自己的校验，例如小浣熊账号缺
        // accessToken → 401）。这里显式处理而不是用 `?` 直接抛出：
        // 上面的 `note_attempt_started` 已经为这一轮起了头，直接返回会让
        // 那条明细永远停在「无状态码、无错误」的悬空态（前端的重试面板
        // 会把它渲染成「无结果记录」）—— 明明有一个明确的失败原因。
        // 所以先给明细定稿，再把错误抛出：明细条数与 attempts 的一一对应
        // 在此也成立（那是本字段的全部前提，见模块头）。
        // 走异步伴生方法：内置家直接转调同步实现（零成本），插件家走 RPC。
        // 见 `ProviderAdapter::build_chat_request_async` 的说明。
        if ctx.images.is_none() {
            if let Some(override_proxy) = ctx.proxy_override {
                session["proxy"] = match override_proxy {
                    upstream::ProxyOverride::Proxy(proxy) => json!({
                        "protocol": proxy.protocol, "host": proxy.host, "port": proxy.port,
                        "username": proxy.username, "password": proxy.password, "nonDirect": proxy.non_direct,
                    }),
                    upstream::ProxyOverride::Direct => json!({ "source": "direct" }),
                    upstream::ProxyOverride::SystemProxy => Value::Null,
                };
                session["proxyError"] = Value::Null;
            }
        }
        let route_body = if ctx.images.is_none() {
            let (adapted, decision) = crate::server::core::service_tier::apply_to_route_body(
                provider_id,
                session,
                body,
                ctx.client_headers,
            );
            ctx.telemetry.record_service_tier_decision(&decision);
            Some(adapted)
        } else {
            None
        };
        let effective_body = route_body.as_ref().unwrap_or(body);
        let planned = if let Some(operation) = ctx.images {
            adapter.build_image_request_async(session, effective_body, ctx.client_headers, operation).await
        } else if subscription_native.is_some() {
            crate::server::core::providers::subscriptions::build_native_request(provider_id, session, effective_body, ctx.client_headers)
        } else {
            adapter.build_chat_request_async(session, effective_body, ctx.client_headers).await
        };
        let mut plan = match planned {
            Ok(plan) => plan,
            Err(error) => {
                ctx.telemetry.finish_last_attempt(
                    Some(i64::from(error.status_code)),
                    Some(&error.message),
                );
                upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                // ── 构造期的**本地**失败：这一家还没出本机就发不出去 ──────
                // 判据是状态码而不是文案（556，见 `readiness` 模块头）：适配器
                // 在**构造请求时**发现本地前置条件不成立（当前唯一用户是 ZCode
                // 活动套餐缺验证码令牌），一次上游往返都没发生。
                //
                // 改造前这里一律 `return Err`，于是这种失败会**终止整份请求**
                // —— 生产上的形状是 `attempts=1`、明细里只有这一家、503，而同一
                // 个模型名在别几家都能答。换号顺延本来就不该只看「发出去之后
                // 上游怎么回」：既然本地就判定不可用，队列里的下一家有机会。
                //
                // 其余构造期错误（400 缺模型名 / 转换失败、401 账号缺凭证、
                // 500 内部坏了）继续**直接终止**：那些是「这份请求本身坏了」，
                // 换个账号发的是同一份坏请求，换满预算只会把一次 400 变成四条
                // 400，并把真实原因埋进顺延链里。
                let account_unavailable = error.code.as_deref().is_some_and(|code| {
                    matches!(code, "account_model_unavailable" | "account_model_permissions_unknown")
                });
                if i32::from(readiness::LOCAL_PRECONDITION_STATUS) != error.status_code {
                    if account_unavailable || error.status_code == 501 {
                        let mut error = error;
                        if upstream::error_policy_finish::finish_failure(service, ctx, provider_ids, &cooldown_keys,
                            target, &mut error, tried_ids, switches_left, switch_total, sticky) {
                            *last_error = Some(error); return Ok(None);
                        }
                        return Err(error);
                    }
                    return Err(error);
                }
                if ctx.telemetry.replay_guard().blocked() { return Err(error); }
                if defer_to_next_account(
                    service,
                    provider_ids,
                    &cooldown_keys,
                    tried_ids,
                    target,
                    session,
                    provider_id,
                    &model,
                    "在本机就发不出去",
                    error.status_code,
                    switches_left,
                    switch_total,
                    ctx.pinned_account,
                    &ctx.routing,
                ) {
                    *last_error = Some(error);
                    return Ok(None);
                }
                return Err(error);
            }
        };
        ctx.telemetry.note_upstream_protocol(match plan.response {
            crate::server::core::providers::adapter::UpstreamResponse::Chat => "chat_completions",
            crate::server::core::providers::adapter::UpstreamResponse::Responses => "responses",
            crate::server::core::providers::adapter::UpstreamResponse::Anthropic => "anthropic",
            crate::server::core::providers::adapter::UpstreamResponse::AiSdkNdjson => "ai_sdk_ndjson",
            crate::server::core::providers::adapter::UpstreamResponse::AntigravityGemini => "gemini",
            crate::server::core::providers::adapter::UpstreamResponse::ChatglmSnapshot => "chatglm_snapshot",
            crate::server::core::providers::adapter::UpstreamResponse::Images(crate::server::core::providers::images::ImageResponseKind::Openai) => match ctx.images {
                Some(crate::server::core::providers::images::ImageOperation::Edit) => "images_edits",
                Some(crate::server::core::providers::images::ImageOperation::Generate) => "images_generations",
                None => "images",
            },
            crate::server::core::providers::adapter::UpstreamResponse::Images(crate::server::core::providers::images::ImageResponseKind::Gemini) => "gemini",
            crate::server::core::providers::adapter::UpstreamResponse::Images(_) => "proprietary",
        });
        if crate::server::core::providers::subscriptions::native_protocol(provider_id).is_some() {
            plan.body = strip_internal_fields(&plan.body).into_owned();
        }
        if plan.policy.respect_model_cooldown {
            let reset = target.account_id.as_deref().map(|account_id| {
                rotate::account_limit_reset_at(service, account_id, &wire_model)
            }).unwrap_or(0);
            if reset > logging::now_ms() {
                let error = upstream::retry_after::with_reset(
                    GatewayError::with_status(429, format!(
                        "上游要求等待，当前账号对模型 {wire_model} 仍在冷却期，{} 后可重试；未向上游重复发送",
                        crate::server::errors::format_reset_at_text(reset),
                    )).with_code("model_cooling_down"),
                    Some(reset),
                );
                ctx.telemetry.finish_last_attempt(Some(429), Some(&error.message));
                upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                if !tried_ids.contains(&attempt_key) {
                    tried_ids.push(attempt_key.clone());
                }
                if ctx.telemetry.replay_guard().blocked() { return Err(error); }
                if target.account_id.as_deref().is_some_and(|id| rotate::allows_route_skip(service, id))
                    && rotate::pick_next_account(service, provider_ids, &cooldown_keys,
                        tried_ids, ctx.pinned_account, &ctx.routing).is_some()
                    && take_switch(switches_left, switch_total)
                {
                    *last_error = Some(error);
                    return Ok(None);
                }
                return Err(error);
            }
        }
        if plan.policy.stable_conversation {
            if conversation_ids.is_none() {
                *conversation_ids = Some(match upstream::conversation_ids::resolve(ctx.client_headers, ctx.body) {
                    Ok(ids) => ids,
                    Err(error) => {
                        ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                        return Err(error);
                    }
                });
            }
            if let Some(ids) = conversation_ids.as_ref() { ids.apply(&mut plan.headers); }
        }
        let user_agent = crate::server::core::user_agent::override_value(
            provider_id,
            session.get("userAgent").and_then(Value::as_str).unwrap_or(""),
        );
        crate::server::core::user_agent::apply(&mut plan.headers, user_agent);
        native_tools = if plan.policy.repair_native_tools {
            upstream::native_tools::declared_tools(&plan.body)
        } else { Vec::new() };
        if ctx.images.is_none() {
            let reasoning = plan.reasoning.clone().unwrap_or_else(|| {
                upstream::payload::outbound_reasoning_of(provider_id, &plan.body)
                    .or_else(|| send.wire_reasoning.clone())
            });
            ctx.telemetry.note_upstream_reasoning(reasoning);
        }
        // 序列化失败只可能是内部数据坏了（适配器给出的 body 里含不可序列化的
        // 值），按 500 收敛。同样要先给明细定稿（理由同上一条）。
        let payload = match serde_json::to_string(&plan.body) {
            Ok(payload) => payload,
            Err(error) => {
                let gateway = GatewayError::new(format!("请求体序列化失败: {error}"));
                ctx.telemetry.finish_last_attempt(
                    Some(i64::from(gateway.status_code)),
                    Some(&gateway.message),
                );
                return Err(gateway);
            }
        };
        logging::verbose(
            "[Upstream]",
            &format!(
                "POST {} model={} stream={} uid={} priority={} 出口={} msgs={} provider={provider_id}",
                plan.url,
                model_label,
                ctx.stream,
                session
                    .get("account")
                    .and_then(|account| account.get("uid"))
                    .and_then(Value::as_str)
                    .unwrap_or("-"),
                target
                    .priority
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                describe_proxy(target.proxy.as_ref(), target.proxy.is_none() && !direct),
                ctx.body
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(|items| items.len().to_string())
                    .unwrap_or_else(|| "?".to_string()),
            ),
        );
        let transport = TransportRequest {
            url: plan.url,
            headers: plan.headers,
            payload,
            proxy: target.proxy.clone(),
            // 显式指定直连或指定代理时不跟随系统代理；默认（系统代理模式）跟随系统代理
            system_proxy_when_unset: target.proxy.is_none()
                && !direct
                && adapter.system_proxy_when_unset(),
        };
        // ── 调试模式：抓一份即将发出去的原始报文 ──────────────────
        // 位置在 `build_chat_request` 之后（URL / 头 / body 都已定稿）。
        // 每次尝试前刷新一次（退避重试与 401 刷新重试都会走到这里），
        // 于是留下的是**最终生效**的那一次往返。开关关着时 `capture`
        // 为 None，这一段完全不执行（零开销）。
        let capture = ctx.telemetry.capture();
        if let Some(capture) = capture.as_deref() {
            capture.reset_request(&transport.url, provider_id, &transport.headers, &plan.body);
        }
        if ctx.telemetry.replay_guard().blocked() {
            let error = last_error.take().unwrap_or_else(upstream::replay_guard::blocked_error);
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
        budget.model = wire_model.clone();
        match upstream::error_policy_send::send_with_retry(
            adapter,
            &transport,
            budget,
            capture.as_deref(),
            ctx.telemetry,
            match plan.response {
                crate::server::core::providers::adapter::UpstreamResponse::Images(kind) => Some(kind),
                _ => None,
            },
            plan.policy.network.as_ref(),
        )
        .await
        {
            Ok(response) => {
                // 成功出口：这一轮的结果是「成功 + 状态码」，明细在这里定稿。
                // 失败出口在下面（`Err(failure)` 那一支的开头）—— 两个出口
                // 各记一次，一次起头对应恰好一次定稿。
                //
                // 状态码取**上游返回的那个**（不是下发给客户端的）：明细要
                // 回答「上游怎么回的」，而客户端的 200 在流式响应头阶段就
                // 发出去了，之后还可能断流失败 —— 那属于另一列（状态）的
                // 口径，见 `RequestEntry::is_success` 的说明。
                ctx.telemetry
                    .finish_last_attempt(Some(i64::from(response.status().as_u16())), None);
                // ── 路由状态的成功钩子（route_state.rs）───────────────
                // 熔断恢复计数 / 清退避 / 放出垫底 / 绑粘性。粘性只在
                // 「配置开着且有会话键」时绑 —— Turn / Off 档 ttl 为 None。
                // 绑定无条件覆盖：会话换到新账号（前一个失败顺延过来）
                // 时，粘的必须是现在这个能干活的。
                let route_settings = ctx.routing.settings;
                if let Some(account_id) = target.account_id.as_deref() {
                    // 熔断开关与恢复阈值统一以错误策略快照为准，与失败记账侧同源。
                    let policy = &ctx.error_policy.settings;
                    if policy.breaker {
                        service
                            .route
                            .breaker_success(account_id, policy.breaker_successes as i64);
                    }
                    service.route.backoff_clear(account_id);
                    service.route.sink_clear_scoped(account_id, provider_id, &wire_model);
                    // 这次转发成功 = 账号的登录态**此刻确实可用**：清掉可能
                    // 存在的「需要重新登录」标记（用户可能已经在别处重新登录
                    // 过，或者之前那次 401 是上游抖动）。
                    //
                    // 为什么在成功出口清、而不是等重新登录流程清：无续期家
                    // （Loomy）没有「刷新成功」这个信号可用，一次成功的真实
                    // 转发就是最强的反证。不清的后果是账号被永久钉在
                    // 「需要重新登录」上，用户明明已经重新登录、账号也能用，
                    // 界面却一直红着。
                    // CodeArts 的临时访问凭据仍可能有效，转发成功不代表刷新授权恢复。
                    if adapter.provider_id() != "codearts"
                        && !crate::server::core::providers::subscriptions::contains(provider_id)
                        && target.account.as_ref()
                        .is_some_and(|account| account.get("needsRelogin").and_then(Value::as_bool) == Some(true)) {
                        crate::server::core::blocking::in_place(|| service.store.set_needs_relogin(account_id, None));
                        logging::log(
                            "[Upstream]",
                            &format!("账号 {account_id} 转发成功，已清除「需要重新登录」标记"),
                        );
                    }
                }
                if let (Some(_ttl), true, Some(_)) = (
                    route_settings.sticky.ttl_ms(),
                    !conv_key.is_empty(),
                    target.account_id.as_deref(),
                ) {
                    service.route.sticky_bind(
                        &conv_key, &model, &attempt_key, sticky_source,
                        ctx.routing.api_key_id.as_deref(), ctx.routing.api_key_name.as_deref(),
                        logging::now_ms(), route_settings.sticky.ttl_ms().unwrap_or(0),
                        sticky_generation,
                    );
                }
                // Antigravity 的会话键随信封带出（签名缓存兜底档的写入键，
                // issue #291）：只有本家的信封有 `request.sessionId`，其余
                // 家给空串。`plan.body` 在这里仍归 plan 所有，取指针即可。
                let antigravity_session = if plan.response
                    == crate::server::core::providers::adapter::UpstreamResponse::AntigravityGemini
                {
                    plan.body
                        .pointer("/request/sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                } else {
                    String::new()
                };
                return Ok(Some(AccountSendSuccess { response, wire_model, response_protocol: plan.response, antigravity_session, native_tools, started_at }));
            }
            Err(failure) => {
                if ctx.telemetry.replay_guard().blocked() {
                    ctx.telemetry.finish_last_attempt(Some(i64::from(failure.error.status_code)), Some(&failure.error.message));
                    if !ctx.telemetry.is_cancelled() {
                        upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                    }
                    return Err(failure.error);
                }
                // ── 手动终止优先于一切重试动作 ────────────────────────
                // 用户已经点了「终止请求」：换号 / 退避 / 刷新凭证都没有
                // 意义。判定放在分类动作之前 —— 否则一次「恰好同时发生」
                // 的上游错误会按 Fatal 走换号顺延，把已受理的终止拖到下一轮
                // （下一轮虽然也会被循环顶拦下，但白跑一次选路与发送）。
                // 本轮明细在这里定稿（与下面那条定稿出口互斥：直接 return）。
                if ctx.telemetry.is_cancelled() {
                    ctx.telemetry.finish_last_attempt(
                        Some(cancellation::MANUAL_TERMINATED_STATUS),
                        Some(cancellation::MANUAL_TERMINATED),
                    );
                    return Err(cancellation::cancelled_error());
                }
                if upstream::vision_compat::handles_error(ctx, &failure.error) {
                    ctx.telemetry.finish_last_attempt(Some(i64::from(failure.error.status_code)), Some(&failure.error.message));
                    return Err(failure.error);
                }
                if let Some(account_id) = target.account_id.as_deref() {
                    let cooldown_until = if !failure.policy.suspend_account && failure.stop {
                        failure.policy.account_cooldown_until
                    } else {
                        None
                    };
                    upstream::error_policy_finish::persist_account_action(
                        &service.store,
                        account_id,
                        failure.policy.suspend_account,
                        cooldown_until,
                        &failure.policy.reason,
                    );
                }
                if ctx.telemetry.replay_guard().blocked() || failure.stop {
                    ctx.telemetry.finish_last_attempt(
                        Some(i64::from(failure.error.status_code)),
                        Some(&failure.error.message),
                    );
                    if !ctx.telemetry.is_cancelled() {
                        upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                    }
                    return Err(failure.error);
                }
                // ── 动作 2：token 失效 → 刷新后同一账号重试一次 ──────
                // 只在「首次失败 + 是 token 失效 + 还没刷新过」时走。
                // 刷新失败、或重试再失败（此时 `refreshed` 已为 true）
                // 都落到下面同一套分类处理，不会空转。
                //
                // 注意这一段在**明细记账之前**：401 刷新重试属于同一轮
                // （同一个账号、同一条明细），换的是凭证不是账号，所以它
                // 不该产生新明细、也不该在这一刻把这一轮定成失败 ——
                // 重试若成功，这一轮的结局就是成功（`break response` 那条
                // 出口会记上）。这也与 `attempts` 的口径一致：那一轮只 +1。
                let host_rule = failure.error.routing_error.clone().unwrap_or_else(|| {
                    upstream::error_policy::for_error_with(&budget.policy, provider_id, &wire_model, &failure.error, failure.stop)
                });
                if host_rule.refreshes()
                    && adapter.supports_refresh()
                    && budget.can_wait_for(&host_rule, host_rule.retry_delay(0))
                    && !refreshed
                    && !ctx.telemetry.replay_guard().blocked()
                {
                    refreshed = true;
                    let account_id = target.account_id.clone().unwrap_or_default();
                    // 401 刷新重试也是「本轮内部的一次重试」（换凭证不换账号），
                    // 与退避重试同一落点 —— 请求日志的重试链因此能回答
                    // 「这一轮重试过没有、为什么」，运行日志不再写这一行。
                    logging::console_line(
                        "[Upstream]",
                        &format!(
                            "token 被上游拒绝（401），尝试刷新后重试一次（账号 {account_id}）"
                        ),
                    );
                    let refresh_before = crate::server::core::blocking::in_place(|| {
                        service.store.credential_stamp(&account_id)
                    });
                    let refresh = adapter.refresh_access_token(&service.store, &account_id);
                    let refresh_result = if let Some(cancel) = ctx.telemetry.cancel_token() {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(cancellation::cancelled_error()),
                            result = refresh => result,
                        }
                    } else { refresh.await };
                    if refresh_result.is_ok()
                    {
                        crate::server::core::blocking::in_place(|| {
                            crate::server::core::credential_maintenance::note_refresh_success(
                                &service.store,
                                &account_id,
                            );
                        });
                        if ctx.telemetry.replay_guard().blocked() {
                            ctx.telemetry.finish_last_attempt(Some(i64::from(failure.error.status_code)), Some(&failure.error.message));
                            return Err(failure.error);
                        }
                        // 刷新已回写 store：重取会话（内含新 accessToken）再发一次
                        if let Ok(fresh) = rotate::session_for(
                            service, provider_id, target.account_id.as_deref(),
                        ).await {
                            let delay = host_rule.retry_delay(0);
                            if !budget.take_retry_for(&host_rule, delay) {
                                upstream::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                                return Err(failure.error);
                            }
                            ctx.telemetry.note_attempt_retry("登录凭证已刷新，在原账号重试一次", Some(401), delay, Some(&failure.error.message));
                            upstream::error_policy_send::sleep_or_cancel(ctx.telemetry, delay).await;
                            *session = fresh;
                            *last_error = Some(failure.error);
                            continue;
                        }
                    } else if let Err(refresh_error) = &refresh_result {
                        let marked = crate::server::core::blocking::in_place(|| {
                            crate::server::core::credential_maintenance::note_refresh_failure_for(
                                &service.store,
                                Some(provider_id),
                                &account_id,
                                refresh_before,
                                refresh_error,
                            )
                        });
                        // 刷新**失败**：这是「401 了、也试过续期、但没救回来」的
                        // 唯一解释点。以前这里什么都不写，用户只看到一条 401，
                        // 无从判断到底是「没续期」还是「续期也失败」——
                        // 而那正是排查「token 过期不自动续期」时的第一个问题。
                        // 用 log（不是 verbose）：它只在真发生 401 时才出现，
                        // 频率低、信息价值高，不会像每请求路径那样刷屏。
                        logging::log(
                            "[Upstream]",
                            &if marked {
                                format!(
                                    "账号 {account_id} 的凭证续期失败（已标记为需要重新登录），本次 401 无法通过重试恢复"
                                )
                            } else {
                                format!(
                                    "账号 {account_id} 的凭证续期失败，本次 401 无法通过重试恢复\
                                     （请检查该账号的 refreshToken 是否仍有效）"
                                )
                            },
                        );
                    }
                }
                // ── 动作 2b：凭证**真的失效** → 给账号落「需要重新登录」 ──
                //
                // ── 判据为什么是「刷新没救回来」而不是「收到 401」──────
                // 401 本身不代表登录态已死：有续期的家靠刷新就能自愈（上面
                // 动作 2 已经试过）。只有**没有续期手段**的家（Loomy 这类，
                // `supports_refresh() == false`）在 401 / 业务码 020002 时才是
                // 真的没救 —— 它们连 `refresh_access_token` 都没实现，动作 2
                // 那一支根本不会执行，于是错误只能原样透传给客户端。
                // 对这类家，收到 `TokenExpired` 就是「上游明确说这个 session
                // 不认了」，这正是唯一可靠、可验证的失效判据（比起按登录时刻
                // 估一个到期时间，它不会误杀仍然可用的账号）。
                //
                // 为什么标在**这一层**而不是插件里：`classify` 只有 status 与
                // body，拿不到账号 id；而账号库是网关的事实。标记落在记录上，
                // 界面读 `needsRelogin`（`store_view::public_account` 统一注入），
                // 凭证维护也会跳过它，不再白打上游。
                if matches!(failure.class, UpstreamErrorClass::TokenExpired { .. })
                    && !adapter.supports_refresh()
                {
                    if let Some(account_id) = target.account_id.clone() {
                        // 只在该账号尚未被标记时写一次：401 会随每次请求重复
                        // 出现，每轮都写一遍等于把账号表当日志写。`set_needs_relogin`
                        // 本身是幂等的，这里的判据只是省掉重复的写盘。
                        if !crate::server::core::blocking::in_place(|| service.store.needs_relogin(&account_id)) {
                            crate::server::core::blocking::in_place(|| service.store.set_needs_relogin(
                                &account_id,
                                Some("上游拒绝了这个登录态（会话已失效）"),
                            ));
                            logging::log(
                                "[Upstream]",
                                &format!(
                                    "账号 {account_id} 的登录态已被上游注销（该家无续期手段），\
                                     已标记为「需要重新登录」"
                                ),
                            );
                        }
                    }
                }
                // ── 这一轮的结局已定（不会再重发同一个账号）→ 记明细 ────
                // 位置在动作 1 / 动作 3 之前：那两段会 `continue 'accounts`
                // （开下一轮、追加新明细）或 `return Err`（整体收尾），
                // 两条路之后都读不到这一轮的 `failure` 了。
                // 一次 `note_attempt_started` 对应恰好一次这里（成功则由
                // 下面 `break response` 那条出口记），所以明细条数恒等于
                // attempts，不存在重复覆盖。
                ctx.telemetry.finish_last_attempt(
                    Some(i64::from(failure.error.status_code)),
                    Some(&failure.error.message),
                );
                let mut error = failure.error;
                if upstream::error_policy_finish::finish_failure(service, ctx, provider_ids, &cooldown_keys,
                    target, &mut error, tried_ids, switches_left, switch_total, sticky) {
                    *last_error = Some(error); return Ok(None);
                }
                ctx.telemetry.record_capture_error(&error, budget.used().max(tried_ids.len()), true);
                return Err(error);

            }
        }
    }
}
