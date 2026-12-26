//! 并发请求单分支执行、首包探测与胜出成功钩子。

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use crate::server::core::custom_providers;
use crate::server::core::protocol::strip_internal_fields;
use crate::server::core::providers::adapter::{
    adapter_by_id_ready, UpstreamErrorClass, UpstreamResponse,
};
use crate::server::core::providers::readiness;
use crate::server::errors::{parse_quota_reset_at, GatewayError};
use crate::server::logging;

use super::cancellation::{self, CancelToken};
use super::connections::ConnectionGuard;
use super::error_policy_finish::StickyContext;
use super::payload::{send_body, ProviderContext, SendBody};
use super::provider_loop::{
    attempt_custom, attempt_stateful, cap_cleared, frame_policy_of, limit_model_label,
    log_aggregated, model_of, RetryBudget,
};
use super::request::TransportRequest;
use super::usage::RequestTelemetry;
use super::{
    account_label, describe_proxy, refusal, rotate, ForwardOutcome, RouteTarget, UpstreamService,
};

/// 单个并发分支成功就绪后的返回载荷。
pub(super) struct ParallelTargetSuccess {
    pub outcome: ForwardOutcome,
    pub target: RouteTarget,
    pub provider_id: String,
    pub wire_model: String,
    pub branch_telemetry: Arc<RequestTelemetry>,
    pub branch_connections: ConnectionGuard,
    pub is_custom: bool,
    pub is_stateful: bool,
    #[allow(dead_code)]
    pub adapter_supports_refresh: bool,
}

/// 在独立分支遥测与独立连接凭证下，向单个候选目标发起一次完整请求（不内部换号）。
///
/// 并发期间不提前执行 `sticky_bind` / `backoff_clear` / `breaker_success` 等成功钩子，
/// 防止未胜出或被取消的分支污染会话粘滞与账号健康状态；确认胜出后由调度器统一落账。
pub(super) async fn execute_single_target_for_parallel(
    service: &UpstreamService,
    parent_ctx: &ProviderContext<'_>,
    target: RouteTarget,
    branch_telemetry: Arc<RequestTelemetry>,
    branch_cancel: Arc<CancelToken>,
    mut branch_connections: ConnectionGuard,
    degraded: bool,
) -> Result<ParallelTargetSuccess, GatewayError> {
    let mut ctx = parent_ctx.clone();
    ctx.telemetry = &branch_telemetry;

    let model = model_of(ctx.body);
    let model_label = if model.is_empty() { "(默认)".to_string() } else { model.clone() };
    let selected_model = target
        .account
        .as_ref()
        .and_then(crate::server::core::routing_groups::candidate_model)
        .map(str::to_string)
        .unwrap_or_else(|| model.clone());

    if let Some(decision) = target.decision.clone() {
        branch_telemetry.set_route_decision(decision);
    }
    if target.proxy_notice.is_some() && ctx.proxy_override.is_none() {
        return Err(GatewayError::with_status(
            400,
            "指定账号的代理不可用；未回退直连、系统代理或其他账号",
        )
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
        &target.provider,
        target.account_id.as_deref().unwrap_or(""),
        target.proxy.as_ref(),
        egress_direct,
    );

    // 并发分支不做原地睡眠重发，快速失败交由并发窗口立即补位。
    let mut budget = RetryBudget::zero_resends(ctx.error_policy.clone());
    budget.model = selected_model.clone();
    let mut no_slot = None;

    // 1. 自定义提供商路径
    if custom_providers::is_custom_provider_id(&target.provider) {
        let provider_id = target.provider.clone();
        let outcome = attempt_custom(
            service,
            &ctx,
            target.clone(),
            &mut no_slot,
            &mut branch_connections,
            degraded,
            &mut budget,
        )
        .await?;
        let outcome = peek_ready_outcome(outcome, &branch_cancel).await?;
        let wire_model = branch_telemetry.snapshot().upstream_model;
        return Ok(ParallelTargetSuccess {
            outcome,
            target,
            provider_id,
            wire_model,
            branch_telemetry,
            branch_connections,
            is_custom: true,
            is_stateful: false,
            adapter_supports_refresh: false,
        });
    }

    // 2. 获取适配器租约
    let ready = adapter_by_id_ready(&target.provider);
    let adapter_handle = tokio::select! {
        biased;
        _ = branch_cancel.cancelled() => return Err(cancellation::cancelled_error()),
        result = ready => result?,
    }
    .ok_or_else(|| {
        GatewayError::with_status(
            503,
            format!("账号所属提供商「{}」未知，无法转发", target.provider),
        )
    })?;
    let adapter = adapter_handle.as_ref();
    let provider_id = adapter.provider_id();

    // 3. 有状态（会话式）提供商路径
    if adapter.forwards_response() {
        let outcome = attempt_stateful(
            service,
            &ctx,
            provider_id,
            adapter,
            target.clone(),
            &mut no_slot,
            &mut branch_connections,
            degraded,
            &mut budget,
        )
        .await?;
        let outcome = crate::server::core::plugin_host::hold_adapter(outcome, adapter_handle);
        let outcome = peek_ready_outcome(outcome, &branch_cancel).await?;
        let wire_model = branch_telemetry.snapshot().upstream_model;
        return Ok(ParallelTargetSuccess {
            outcome,
            target,
            provider_id: provider_id.to_string(),
            wire_model,
            branch_telemetry,
            branch_connections,
            is_custom: false,
            is_stateful: true,
            adapter_supports_refresh: false,
        });
    }

    // 4. 无状态提供商路径
    if target.account_id.is_none() && !adapter.allows_anonymous_default_session() {
        return Err(GatewayError::with_status(
            503,
            "没有可用账号，无账号可转发：请在账号页添加并启用账号",
        ));
    }
    let mut session = rotate::session_for(service, provider_id, target.account_id.as_deref()).await?;
    if let Some(account_id) = target.account_id.clone() {
        match adapter.ensure_access_token(&service.store, &account_id).await {
            Ok(_) => {
                if let Ok(fresh) = rotate::session_for(service, provider_id, Some(&account_id)).await {
                    session = fresh;
                }
            }
            Err(error) if crate::server::core::providers::subscriptions::contains(provider_id) => {
                let name = account_label(target.account.as_ref(), &account_id, &session);
                branch_telemetry.note_attempt(Some(&account_id), &name, provider_id);
                branch_telemetry.note_attempt_started(provider_id, &name);
                branch_telemetry
                    .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error);
            }
            Err(_) => {}
        }
    }

    let attempt_account = account_label(
        target.account.as_ref(),
        target.account_id.as_deref().unwrap_or(""),
        &session,
    );
    branch_telemetry.note_quota_channel(target.account.as_ref());
    branch_telemetry.note_attempt(target.account_id.as_deref(), &attempt_account, provider_id);
    branch_telemetry.note_attempt_started(provider_id, &attempt_account);
    branch_telemetry.note_attempt_proxy(target.proxy.as_ref(), target.proxy.is_none() && !direct);
    if let Some(notice) = target.proxy_notice.as_deref() {
        branch_telemetry.note_attempt_notice(notice);
    }

    let subscription_native = ctx.native.filter(|native| {
        crate::server::core::providers::subscriptions::native_protocol(provider_id)
            == Some(native.protocol)
    });
    let account_pool = target
        .account
        .as_ref()
        .and_then(|account| account.get("pool"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let mut send_cache: HashMap<(&'static str, String, String, bool), SendBody<'_>> = HashMap::new();
    let mut conversation_ids = None;
    let started_at = logging::now_ms();
    let mut refreshed = false;
    let mut native_tools;

    let (response, wire_model, response_protocol, antigravity_session) = loop {
        if branch_cancel.is_cancelled() {
            return Err(cancellation::cancelled_error());
        }
        let cache_key = (provider_id, account_pool.clone(), selected_model.clone(), degraded);
        if !send_cache.contains_key(&cache_key) {
            let built = if let Some(native) = subscription_native {
                let mut prepared = super::native_payload::prepare(
                    &ctx,
                    native,
                    provider_id,
                    target.account.as_ref(),
                    degraded,
                )
                .map_err(|error| {
                    branch_telemetry
                        .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    error
                })?;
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
                    prepared.wire_reasoning = super::payload::apply_reasoning(
                        &mut prepared.body,
                        provider_id,
                        &requested,
                        &prepared.wire_model,
                        wire.reasoning.as_deref(),
                    )
                    .await;
                }
                prepared
            } else {
                send_body(&ctx, provider_id, target.account.as_ref(), degraded)
                    .await
                    .map_err(|error| {
                        branch_telemetry.finish_last_attempt(
                            Some(i64::from(error.status_code)),
                            Some(&error.message),
                        );
                        error
                    })?
            };
            send_cache.insert(cache_key.clone(), built);
        }
        let send = send_cache
            .get(&cache_key)
            .ok_or_else(|| GatewayError::with_status(500, "发送体缓存异常"))?;
        let stripped = if crate::server::core::providers::subscriptions::native_protocol(provider_id).is_some() {
            std::borrow::Cow::Borrowed(send.body.as_ref())
        } else {
            strip_internal_fields(&send.body)
        };
        let body: &Value = &stripped;
        let wire_model = send.wire_model.clone();
        branch_telemetry.note_upstream_model(&wire_model);
        branch_telemetry.note_upstream_reasoning(send.wire_reasoning.clone());

        let planned = if subscription_native.is_some() {
            crate::server::core::providers::subscriptions::build_native_request(
                provider_id,
                &session,
                body,
                ctx.client_headers,
            )
        } else {
            adapter
                .build_chat_request_async(&session, body, ctx.client_headers)
                .await
        };
        let mut plan = match planned {
            Ok(plan) => plan,
            Err(error) => {
                branch_telemetry
                    .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                if i32::from(readiness::LOCAL_PRECONDITION_STATUS) == error.status_code {
                    return Err(error);
                }
                return Err(error);
            }
        };

        branch_telemetry.note_upstream_protocol(match plan.response {
            UpstreamResponse::Chat => "chat_completions",
            UpstreamResponse::Responses => "responses",
            UpstreamResponse::Anthropic => "anthropic",
            UpstreamResponse::AiSdkNdjson => "ai_sdk_ndjson",
            UpstreamResponse::AntigravityGemini => "gemini",
            UpstreamResponse::ChatglmSnapshot => "chatglm_snapshot",
            UpstreamResponse::Images(_) => "images",
        });
        if crate::server::core::providers::subscriptions::native_protocol(provider_id).is_some() {
            plan.body = strip_internal_fields(&plan.body).into_owned();
        }
        if plan.policy.respect_model_cooldown {
            let reset = target
                .account_id
                .as_deref()
                .map(|account_id| rotate::account_limit_reset_at(service, account_id, &wire_model))
                .unwrap_or(0);
            if reset > logging::now_ms() {
                let error = super::retry_after::with_reset(
                    GatewayError::with_status(
                        429,
                        format!(
                            "上游要求等待，当前账号对模型 {wire_model} 仍在冷却期，{} 后可重试",
                            crate::server::errors::format_reset_at_text(reset),
                        ),
                    )
                    .with_code("model_cooling_down"),
                    Some(reset),
                );
                branch_telemetry.finish_last_attempt(Some(429), Some(&error.message));
                return Err(error);
            }
        }
        if plan.policy.stable_conversation {
            if conversation_ids.is_none() {
                conversation_ids = Some(
                    super::conversation_ids::resolve(ctx.client_headers, ctx.body).map_err(|error| {
                        branch_telemetry.finish_last_attempt(
                            Some(i64::from(error.status_code)),
                            Some(&error.message),
                        );
                        error
                    })?,
                );
            }
            if let Some(ids) = &conversation_ids {
                ids.apply(&mut plan.headers);
            }
        }
        let user_agent = crate::server::core::user_agent::override_value(
            provider_id,
            session.get("userAgent").and_then(Value::as_str).unwrap_or(""),
        );
        crate::server::core::user_agent::apply(&mut plan.headers, user_agent);
        native_tools = if plan.policy.repair_native_tools {
            super::native_tools::declared_tools(&plan.body)
        } else {
            Vec::new()
        };
        let reasoning = plan.reasoning.clone().unwrap_or_else(|| {
            super::payload::outbound_reasoning_of(provider_id, &plan.body)
                .or_else(|| send.wire_reasoning.clone())
        });
        branch_telemetry.note_upstream_reasoning(reasoning);

        let payload = serde_json::to_string(&plan.body).map_err(|error| {
            let gateway = GatewayError::new(format!("请求体序列化失败: {error}"));
            branch_telemetry
                .finish_last_attempt(Some(i64::from(gateway.status_code)), Some(&gateway.message));
            gateway
        })?;
        logging::verbose(
            "[Parallel]",
            &format!(
                "并发发送 POST {} model={} provider={provider_id} 出口={}",
                plan.url,
                model_label,
                describe_proxy(target.proxy.as_ref(), target.proxy.is_none() && !direct),
            ),
        );
        let transport = TransportRequest {
            url: plan.url,
            headers: plan.headers,
            payload,
            proxy: target.proxy.clone(),
            system_proxy_when_unset: target.proxy.is_none()
                && !direct
                && adapter.system_proxy_when_unset(),
        };
        budget.model = wire_model.clone();
        match super::error_policy_send::send_with_retry(
            adapter,
            &transport,
            &mut budget,
            None,
            &branch_telemetry,
            None,
            plan.policy.network.as_ref(),
        )
        .await
        {
            Ok(response) => {
                branch_telemetry
                    .finish_last_attempt(Some(i64::from(response.status().as_u16())), None);
                let antigravity_session = if plan.response == UpstreamResponse::AntigravityGemini {
                    plan.body
                        .pointer("/request/sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                } else {
                    String::new()
                };
                break (response, wire_model, plan.response, antigravity_session);
            }
            Err(failure) => {
                if branch_cancel.is_cancelled() {
                    return Err(cancellation::cancelled_error());
                }
                if let Some(account_id) = target.account_id.as_deref() {
                    let cooldown_until = if !failure.policy.suspend_account && failure.stop {
                        failure.policy.account_cooldown_until
                    } else {
                        None
                    };
                    super::error_policy_finish::persist_account_action(
                        &service.store,
                        account_id,
                        failure.policy.suspend_account,
                        cooldown_until,
                        &failure.policy.reason,
                    );
                }
                if !failure.stop
                    && !refreshed
                    && adapter.supports_refresh()
                    && matches!(failure.class, UpstreamErrorClass::TokenExpired { .. })
                {
                    refreshed = true;
                    let account_id = target.account_id.clone().unwrap_or_default();
                    let refresh_before = crate::server::core::blocking::in_place(|| {
                        service.store.credential_stamp(&account_id)
                    });
                    let refresh = adapter.refresh_access_token(&service.store, &account_id);
                    let refresh_result = tokio::select! {
                        biased;
                        _ = branch_cancel.cancelled() => return Err(cancellation::cancelled_error()),
                        result = refresh => result,
                    };
                    if refresh_result.is_ok() {
                        crate::server::core::blocking::in_place(|| {
                            crate::server::core::credential_maintenance::note_refresh_success(
                                &service.store,
                                &account_id,
                            );
                        });
                        if let Ok(fresh) =
                            rotate::session_for(service, provider_id, target.account_id.as_deref())
                                .await
                        {
                            branch_telemetry
                                .note_attempt_retry("登录凭证已刷新，在原账号重试一次", Some(401), 0, Some(&failure.error.message));
                            session = fresh;
                            continue;
                        }
                    } else if let Err(refresh_error) = &refresh_result {
                        crate::server::core::blocking::in_place(|| {
                            crate::server::core::credential_maintenance::note_refresh_failure_for(
                                &service.store,
                                Some(provider_id),
                                &account_id,
                                refresh_before,
                                refresh_error,
                            );
                        });
                    }
                }
                if matches!(failure.class, UpstreamErrorClass::TokenExpired { .. })
                    && !adapter.supports_refresh()
                {
                    if let Some(account_id) = target.account_id.as_deref() {
                        if !crate::server::core::blocking::in_place(|| {
                            service.store.needs_relogin(account_id)
                        }) {
                            crate::server::core::blocking::in_place(|| {
                                service.store.set_needs_relogin(
                                    account_id,
                                    Some("上游拒绝了这个登录态（会话已失效）"),
                                );
                            });
                        }
                    }
                }
                branch_telemetry.finish_last_attempt(
                    Some(i64::from(failure.error.status_code)),
                    Some(&failure.error.message),
                );
                return Err(failure.error);
            }
        }
    };

    logging::verbose(
        "[Parallel]",
        &format!(
            "并发分支收到上游响应 HTTP {}（{}ms）provider={provider_id}",
            response.status().as_u16(),
            logging::now_ms() - started_at,
        ),
    );
    let response = match response {
        super::images::ImageResponse::Complete(body) => {
            return Ok(ParallelTargetSuccess {
                outcome: ForwardOutcome::Completion { body },
                target,
                provider_id: provider_id.to_string(),
                wire_model,
                branch_telemetry,
                branch_connections,
                is_custom: false,
                is_stateful: false,
                adapter_supports_refresh: adapter.supports_refresh(),
            });
        }
        super::images::ImageResponse::Live(response) => response,
    };

    // 拒答门控
    enum ParallelGate {
        Live(reqwest::Response),
        Held(refusal::HeldHead),
        ResponsesChecked(super::native::CheckedResponsesStream),
    }
    let refusal_finishes = adapter.stream_refusal_finishes();
    let refusal_markers = adapter.stream_refusal_markers();
    let gate = if (!refusal_finishes.is_empty() || !refusal_markers.is_empty())
        && response_protocol == UpstreamResponse::Chat
        && response.status().is_success()
    {
        let head = refusal::hold_head(response).await;
        let refusal_hit = match refusal::matched_refusal_marker(&head.buffered, refusal_markers) {
            Some(marker) => Some((
                format!("上游以正文拒绝本次答复（命中标记「{marker}」）：本次答复不采纳"),
                true,
            )),
            None => head
                .finish_reason
                .as_deref()
                .filter(|finish| refusal::is_refusal(refusal_finishes, finish))
                .map(|finish| {
                    (
                        format!("上游拒答（finish_reason={finish}，疑似内容策略拦截）：本次答复不采纳"),
                        false,
                    )
                }),
        };
        if let Some((message, is_quota)) = refusal_hit {
            let reset = if is_quota {
                parse_quota_reset_at(&String::from_utf8_lossy(&head.buffered))
            } else {
                0
            };
            let class = if is_quota {
                UpstreamErrorClass::QuotaLimited {
                    status: 429,
                    message: message.clone(),
                    upstream_code: None,
                    reset_at: (reset > 0).then_some(reset),
                }
            } else {
                UpstreamErrorClass::ContentBlocked {
                    status: 502,
                    message: message.clone(),
                    upstream_code: None,
                }
            };
            let body = json!({
                "code": if is_quota { "quota_exhausted" } else { "content_blocked" },
                "message": message,
            });
            let decision = super::error_policy::decide_with(
                &budget.policy,
                provider_id,
                &wire_model,
                &class,
                if is_quota { 429 } else { 502 },
                &body,
                false,
                false,
            );
            let mut error = super::error_policy::classified_error(&class, &body);
            super::error_policy::attach(&mut error, &decision);
            branch_telemetry
                .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
        ParallelGate::Held(head)
    } else if response_protocol == UpstreamResponse::Responses
        && response.status().is_success()
        && super::native::is_event_stream_response(response.headers())
    {
        match super::native::check_responses_start(response, adapter, &branch_telemetry).await {
            Ok(checked) => ParallelGate::ResponsesChecked(checked),
            Err(failure) => {
                let status = u16::try_from(failure.error.status_code).unwrap_or(502);
                let decision = super::error_policy::decide_with(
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
                super::error_policy::attach(&mut error, &decision);
                branch_telemetry.finish_last_attempt(
                    Some(i64::from(error.status_code)),
                    Some(&error.message),
                );
                return Err(error);
            }
        }
    } else {
        ParallelGate::Live(response)
    };

    let mut response_policy = frame_policy_of(adapter, &model, &wire_model, ctx.routing.group.is_some());
    response_policy.native_tools = native_tools;

    let adapter_supports_refresh = adapter.supports_refresh();
    let outcome = match gate {
        ParallelGate::Held(head) => {
            let status = head.status;
            let source = head.into_stream(None);
            if ctx.stream {
                crate::server::core::plugin_host::hold_adapter(
                    ForwardOutcome::Stream {
                        status,
                        stream: Box::new(super::ForwardStream::from_translated(
                            source,
                            None,
                            branch_connections.handoff(),
                            branch_telemetry.clone(),
                            response_policy,
                        )),
                    },
                    adapter_handle,
                )
            } else {
                let aggregated = super::aggregate::aggregate_frame_stream(
                    source,
                    branch_telemetry.clone(),
                    response_policy,
                )
                .await?;
                log_aggregated(&aggregated);
                ForwardOutcome::Completion {
                    body: aggregated.body,
                }
            }
        }
        ParallelGate::ResponsesChecked(checked) => {
            if subscription_native.is_some() && response_protocol == UpstreamResponse::Responses {
                ForwardOutcome::Native(
                    super::native::receive_checked(
                        checked,
                        crate::server::core::protocol::native::WireProtocol::Responses,
                        &model,
                        ctx.stream,
                        branch_telemetry.clone(),
                        &mut no_slot,
                        &mut branch_connections,
                    )
                    .await?,
                )
            } else {
                let status = checked.status;
                let translated: futures::stream::BoxStream<'static, Result<Bytes, io::Error>> =
                    Box::pin(
                        super::responses_translate::ResponsesToChatStream::from_stream(
                            checked.source,
                            &wire_model,
                            &branch_telemetry,
                        ),
                    );
                if ctx.stream {
                    crate::server::core::plugin_host::hold_adapter(
                        ForwardOutcome::Stream {
                            status,
                            stream: Box::new(super::ForwardStream::from_translated(
                                translated,
                                None,
                                branch_connections.handoff(),
                                branch_telemetry.clone(),
                                response_policy,
                            )),
                        },
                        adapter_handle,
                    )
                } else {
                    let aggregated = super::aggregate::aggregate_frame_stream(
                        translated,
                        branch_telemetry.clone(),
                        response_policy,
                    )
                    .await?;
                    ForwardOutcome::Completion {
                        body: aggregated.body,
                    }
                }
            }
        }
        ParallelGate::Live(response) => {
            if subscription_native.is_some() && response_protocol == UpstreamResponse::Responses {
                ForwardOutcome::Native(
                    super::native::receive(
                        response,
                        crate::server::core::protocol::native::WireProtocol::Responses,
                        &model,
                        ctx.stream,
                        super::native::StreamStart::Immediate,
                        branch_telemetry.clone(),
                        &mut no_slot,
                        &mut branch_connections,
                    )
                    .await?,
                )
            } else if response_protocol != UpstreamResponse::Chat {
                let status = response.status().as_u16();
                let translated: futures::stream::BoxStream<'static, Result<Bytes, io::Error>> =
                    match response_protocol {
                        UpstreamResponse::Responses => Box::pin(
                            super::responses_translate::ResponsesToChatStream::new(
                                response,
                                &wire_model,
                                &branch_telemetry,
                            ),
                        ),
                        UpstreamResponse::Anthropic => {
                            Box::pin(super::translate::AnthropicToChatStream::new(
                                response,
                                &wire_model,
                                &branch_telemetry,
                            ))
                        }
                        UpstreamResponse::AiSdkNdjson => {
                            Box::pin(super::translate::AiSdkNdjsonToChatStream::new(
                                response,
                                &wire_model,
                                &branch_telemetry,
                            ))
                        }
                        UpstreamResponse::AntigravityGemini => {
                            Box::pin(super::translate::AntigravityToChatStream::new(
                                response,
                                &wire_model,
                                &antigravity_session,
                                &branch_telemetry,
                            ))
                        }
                        UpstreamResponse::ChatglmSnapshot => {
                            Box::pin(super::translate::ChatglmToChatStream::new(
                                response,
                                &wire_model,
                                &branch_telemetry,
                            ))
                        }
                        UpstreamResponse::Chat | UpstreamResponse::Images(_) => {
                            return Err(GatewayError::with_status(500, "内部协议分派异常"));
                        }
                    };
                if ctx.stream {
                    crate::server::core::plugin_host::hold_adapter(
                        ForwardOutcome::Stream {
                            status,
                            stream: Box::new(super::ForwardStream::from_translated(
                                translated,
                                None,
                                branch_connections.handoff(),
                                branch_telemetry.clone(),
                                response_policy,
                            )),
                        },
                        adapter_handle,
                    )
                } else {
                    let aggregated = super::aggregate::aggregate_frame_stream(
                        translated,
                        branch_telemetry.clone(),
                        response_policy,
                    )
                    .await?;
                    ForwardOutcome::Completion {
                        body: aggregated.body,
                    }
                }
            } else if ctx.stream {
                crate::server::core::plugin_host::hold_adapter(
                    ForwardOutcome::Stream {
                        status: response.status().as_u16(),
                        stream: Box::new(super::ForwardStream::new(
                            response,
                            None,
                            branch_connections.handoff(),
                            branch_telemetry.clone(),
                            response_policy,
                        )),
                    },
                    adapter_handle,
                )
            } else {
                let aggregated = super::aggregate::aggregate_sse_completion(
                    response,
                    branch_telemetry.clone(),
                    response_policy,
                )
                .await?;
                log_aggregated(&aggregated);
                ForwardOutcome::Completion {
                    body: aggregated.body,
                }
            }
        }
    };

    let outcome = peek_ready_outcome(outcome, &branch_cancel).await?;
    Ok(ParallelTargetSuccess {
        outcome,
        target,
        provider_id: provider_id.to_string(),
        wire_model,
        branch_telemetry,
        branch_connections,
        is_custom: false,
        is_stateful: false,
        adapter_supports_refresh,
    })
}

/// 胜出分支的成功钩子：清限流、清退避、清垫底、熔断恢复、清除重新登录提示、绑定会话粘滞。
///
/// 仅借用元数据字段，不借用包含非 `Sync` 流的 `ParallelTargetSuccess`，保证所在 async 状态机满足 `Send`。
#[allow(clippy::too_many_arguments)]
pub(super) async fn apply_parallel_winner_hooks(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    target: &RouteTarget,
    provider_id: &str,
    wire_model: &str,
    is_custom: bool,
    is_stateful: bool,
    cooldown_keys: &rotate::CooldownKeys<'_>,
    sticky: StickyContext<'_>,
    sticky_source: &str,
) {
    let model = model_of(ctx.body);
    let route_settings = ctx.routing.settings;
    let clear_model = if !wire_model.is_empty() {
        wire_model.to_string()
    } else {
        target
            .account
            .as_ref()
            .map(|account| cooldown_keys.for_account(account))
            .unwrap_or_else(|| cooldown_keys.for_provider(provider_id))
    };

    if let Some(account_id) = target.account_id.as_deref() {
        let policy = &ctx.error_policy.settings;
        if policy.breaker && !is_custom && !is_stateful {
            service
                .route
                .breaker_success(account_id, policy.breaker_successes as i64);
        }
        service.route.backoff_clear(account_id);
        service
            .route
            .sink_clear_scoped(account_id, provider_id, &clear_model);
        cap_cleared(
            service,
            target,
            &clear_model,
            &limit_model_label(&model, &clear_model),
            &Value::Null,
            provider_id,
        )
        .await;
        if !is_custom
            && !is_stateful
            && provider_id != "codearts"
            && !crate::server::core::providers::subscriptions::contains(provider_id)
            && target
                .account
                .as_ref()
                .is_some_and(|acc| acc.get("needsRelogin").and_then(Value::as_bool) == Some(true))
        {
            crate::server::core::blocking::in_place(|| {
                service.store.set_needs_relogin(account_id, None)
            });
        }
    }

    if let (Some(ttl), true, Some(_)) = (
        route_settings.sticky.ttl_ms(),
        !sticky.key.is_empty(),
        target.account_id.as_deref(),
    ) {
        if let Some(attempt_key) = target.attempt_key() {
            service.route.sticky_bind(
                sticky.key,
                sticky.model,
                &attempt_key,
                sticky_source,
                ctx.routing.api_key_id.as_deref(),
                ctx.routing.api_key_name.as_deref(),
                logging::now_ms(),
                ttl,
                sticky.generation,
            );
        }
    }
}

/// 流式响应首包探测：等待上游真正产出第一个非空分片（且非报错帧）才判定胜出，
/// 并把预读的首分片无缝拼回流头，避免 200 假成功或流内首帧报错抢赢。
async fn peek_ready_outcome(
    outcome: ForwardOutcome,
    branch_cancel: &Arc<CancelToken>,
) -> Result<ForwardOutcome, GatewayError> {
    match outcome {
        ForwardOutcome::Stream { status, mut stream } => {
            let first = peek_first_chunk(&mut stream, branch_cancel).await?;
            Ok(ForwardOutcome::Stream {
                status,
                stream: Box::new(PrependChunkStream {
                    first: Some(first),
                    inner: stream,
                }),
            })
        }
        ForwardOutcome::Native(mut native) => {
            if let super::native::NativeBody::Stream(mut stream) = native.body {
                let first = peek_first_chunk(&mut stream, branch_cancel).await?;
                native.body = super::native::NativeBody::Stream(Box::new(PrependChunkStream {
                    first: Some(first),
                    inner: stream,
                }));
            }
            Ok(ForwardOutcome::Native(native))
        }
        other => Ok(other),
    }
}

async fn peek_first_chunk(
    stream: &mut Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
    branch_cancel: &Arc<CancelToken>,
) -> Result<Bytes, GatewayError> {
    loop {
        let next = tokio::select! {
            biased;
            _ = branch_cancel.cancelled() => return Err(cancellation::cancelled_error()),
            item = stream.next() => item,
        };
        match next {
            Some(Ok(chunk)) if chunk.is_empty() => continue,
            Some(Ok(chunk)) => {
                if looks_like_stream_error_frame(&chunk) {
                    let text = String::from_utf8_lossy(&chunk);
                    return Err(GatewayError::with_status(
                        502,
                        format!("上游流式首帧返回错误: {}", text.trim()),
                    ));
                }
                return Ok(chunk);
            }
            Some(Err(err)) => {
                return Err(GatewayError::with_status(
                    502,
                    format!("上游流式首包读取失败: {err}"),
                ));
            }
            None => {
                return Err(GatewayError::with_status(
                    502,
                    "上游在输出任何内容前已关闭连接",
                ));
            }
        }
    }
}

fn looks_like_stream_error_frame(chunk: &Bytes) -> bool {
    let Ok(text) = std::str::from_utf8(chunk) else {
        return false;
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    for line in trimmed.lines() {
        let line = line.trim();
        let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if payload == "[DONE]" || !payload.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(payload) {
            if val.get("error").is_some_and(|e| !e.is_null())
                && val.get("choices").is_none()
                && val.get("output").is_none()
            {
                return true;
            }
        }
    }
    false
}

struct PrependChunkStream {
    first: Option<Bytes>,
    inner: Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + Unpin>,
}

impl Stream for PrependChunkStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(chunk) = self.first.take() {
            return Poll::Ready(Some(Ok(chunk)));
        }
        self.inner.poll_next_unpin(cx)
    }
}

/// 给最终胜出的流挂上主请求的取消令牌（确保用户后续点「手动终止」仍能中断胜出流）。
pub(super) fn wrap_parent_cancel(
    outcome: ForwardOutcome,
    parent_cancel: Option<Arc<CancelToken>>,
) -> ForwardOutcome {
    let Some(token) = parent_cancel else {
        return outcome;
    };
    match outcome {
        ForwardOutcome::Stream { status, stream } => ForwardOutcome::Stream {
            status,
            stream: Box::new(cancellation::cancellable(Box::pin(stream), Some(token))),
        },
        ForwardOutcome::Native(mut native) => {
            if let super::native::NativeBody::Stream(stream) = native.body {
                native.body = super::native::NativeBody::Stream(Box::new(
                    cancellation::cancellable(Box::pin(stream), Some(token)),
                ));
            }
            ForwardOutcome::Native(native)
        }
        other => other,
    }
}
