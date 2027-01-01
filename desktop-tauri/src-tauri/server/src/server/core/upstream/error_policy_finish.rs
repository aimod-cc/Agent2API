use serde_json::json;

use crate::server::config::error_policy::ErrorKind;
use crate::server::core::account_store::AccountStore;
use crate::server::errors::GatewayError;
use crate::server::logging;

pub(super) fn persist_account_action(
    store: &AccountStore,
    account_id: &str,
    suspend: bool,
    cooldown_until: Option<i64>,
    reason: &str,
) {
    if account_id.is_empty() {
        return;
    }
    if suspend {
        if let Err(err) = crate::server::core::blocking::in_place(|| store.suspend_upstream_account(account_id, reason)) {
            logging::log_with_level("[Upstream]", &format!("标记上游账号挂起失败 ({account_id}): {err}"), "warn");
        }
    }
    if let Some(until) = cooldown_until {
        if let Err(err) = crate::server::core::blocking::in_place(|| store.cooldown_upstream_account(account_id, until, reason)) {
            logging::log_with_level("[Upstream]", &format!("记录上游账号冷却失败 ({account_id}): {err}"), "warn");
        }
    }
}

use super::{error_policy, rotate, RouteTarget, UpstreamService};
use super::payload::ProviderContext;

#[derive(Clone, Copy)]
pub(super) struct StickyContext<'a> {
    pub key: &'a str,
    pub model: &'a str,
    pub generation: u64,
}

/// 候选失败后立即解除会话粘性绑定（固定指定账号测试时不改动正常会话粘性）。
pub(super) fn forget_sticky(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    sticky: StickyContext<'_>,
    candidate: Option<&str>,
) {
    if ctx.pinned_account.is_some() {
        return;
    }
    if let Some(candidate) = candidate.filter(|value| !value.is_empty()) {
        service.route.sticky_forget(sticky.key, sticky.model, candidate, sticky.generation);
    }
}

pub(super) fn blocked_reason(telemetry: &super::usage::RequestTelemetry) -> Option<String> {
    if telemetry.response_started() {
        Some("响应已开始，未重放；只记录原账号的恢复时间".to_string())
    } else if telemetry.replay_guard().blocked() {
        Some(telemetry.replay_guard().blocked_reason())
    } else {
        None
    }
}

pub(super) fn finish_failure(service: &UpstreamService, ctx: &ProviderContext<'_>, providers: &[&str], keys: &rotate::CooldownKeys<'_>,
    target: &RouteTarget, error: &mut GatewayError, tried: &mut Vec<String>, switches_left: &mut usize, switch_total: usize,
    sticky: StickyContext<'_>) -> bool {
    forget_sticky(service, ctx, sticky, target.attempt_key().as_deref());
    let model = error.routing_error.as_ref().map(|decision| decision.model.clone()).unwrap_or_else(|| {
        target.account.as_ref().map(|account| keys.for_account(account)).unwrap_or_else(|| keys.for_provider(&target.provider))
    });
    let settings = &ctx.error_policy.settings;
    let decision = error.routing_error.clone().unwrap_or_else(|| error_policy::for_error_with(&ctx.error_policy, &target.provider, &model, error, false));
    error_policy::attach(error, &decision);
    let replay_or_started = ctx.telemetry.replay_guard().blocked() || ctx.telemetry.response_started();
    let blocked_reason = blocked_reason(ctx.telemetry);
    error_policy::note(ctx.telemetry, &decision, blocked_reason.as_deref());
    if decision.hard_stop || ctx.telemetry.is_cancelled() { return false; }
    if let Some(account) = target.account_id.as_deref() {
        if decision.deprioritizes() {
            let until = service.route.deprioritize_mark_scoped(account, &target.provider, &model, decision.scope, &decision.rule, logging::now_ms());
            if until > logging::now_ms() {
                error.retry_after_secs.get_or_insert(until.saturating_sub(logging::now_ms()).max(0) as u64 / 1000 + 1);
            }
            ctx.telemetry.note_error_policy(json!({ "resetAt": until, "timeSource": "sink" }));
        } else if let Some(entry) = error_policy::remember_cooldown(service, settings, account, &model, error, &decision) {
            let reset = entry["resetAt"].as_i64().unwrap_or(0);
            if reset > logging::now_ms() { error.retry_after_secs = Some(reset.saturating_sub(logging::now_ms()).max(0) as u64 / 1000 + 1); }
            ctx.telemetry.note_error_policy(json!({ "resetAt": entry["resetAt"], "timeSource": entry["timeSource"] }));
        }
        if decision.cooldown() && matches!(decision.kind, ErrorKind::RateLimit | ErrorKind::Quota | ErrorKind::Balance) && settings.sink && ctx.pinned_account.is_none() {
            service.route.sink_mark_for(account, logging::now_ms(), settings.sink_seconds);
        }
        if decision.kind == ErrorKind::Balance {
            crate::server::core::usage_query::refresh_after_balance_error(&service.store, account);
        }
        if decision.kind == ErrorKind::Transient && decision.rule.cooldown == crate::server::config::error_policy::CooldownMode::Protection {
            if settings.backoff { service.route.backoff_mark_for(account, logging::now_ms(), settings.backoff_seconds, settings.backoff_cap_seconds); }
            if settings.breaker {
                service.route.breaker_failure(account, settings.breaker_failures as i64, settings.breaker_seconds as i64, logging::now_ms());
            }
        }
        if !replay_or_started && decision.kind == ErrorKind::Auth && target.account.as_ref().is_some_and(|account| account["needsRelogin"] == true) {
            ctx.telemetry.note_error_policy(json!({ "reason": "该账号需要重新登录" }));
        }
    }
    if replay_or_started { return false; }
    if !decision.switches() { return false; }
    if decision.scope == crate::server::config::error_policy::CooldownScope::Account {
        if let Some(id) = target.account_id.as_deref() {
            for candidate in rotate::scoped_accounts(service, providers, keys.request_model(), ctx.pinned_account, Some(&ctx.routing)) {
                if crate::server::core::routing::account_id(&candidate) == Some(id) {
                    let key = crate::server::core::routing_groups::attempt_key(&candidate);
                    if !tried.contains(&key) { tried.push(key); }
                }
            }
        }
    }
    if let Some(account) = target.account_id.as_deref() {
        if !rotate::allows_route_skip(service, account) {
            ctx.telemetry.note_error_policy(json!({ "reason": "当前账号已关闭失败换号" })); return false;
        }
    }
    if ctx.pinned_account.is_some() || ctx.routing.requires_account() {
        ctx.telemetry.note_error_policy(json!({ "reason": "本次请求明确指定账号，未更换指定对象" })); return false;
    }
    if decision.context_length_exceeded || decision.web_tools_incompatible {
        error_policy::exclude_context_exceeded_target(service, providers, keys, target, tried, ctx.pinned_account, &ctx.routing);
    } else if decision.skips_provider() {
        error_policy::exclude_provider(service, providers, keys.request_model(), &target.provider, tried, ctx.pinned_account, &ctx.routing);
    }
    if let Some(id) = target.attempt_key() { tried.retain(|other| other != &id); tried.push(id); }
    let preview_floor = decision
        .context_length_exceeded
        .then(|| rotate::declared_max_input_tokens_for_target(target, keys).unwrap_or(0));
    let Some(next) = rotate::pick_next_account_with_floor(service, providers, keys, tried, ctx.pinned_account, &ctx.routing, preview_floor) else {
        ctx.telemetry.note_error_policy(json!({ "reason": "当前路由没有其他可用对象" })); return false;
    };
    if !super::provider_loop::take_switch(switches_left, switch_total) {
        ctx.telemetry.note_error_policy(json!({ "reason": "换账号次数已用尽，未继续发送" })); return false;
    }
    logging::console_line("[Upstream]", &format!("统一错误规则「{}」：HTTP {}，顺延到 {}（换号 {}/{}）",
        decision.rule.name, error.status_code, super::account_display(&next), switch_total - *switches_left, switch_total));
    true
}

/// 并发请求单路真实失败后的策略处置结果（被主动取消的分支不会调用此函数）。
#[derive(Clone, Debug)]
pub(super) struct ParallelFailureDisposition {
    /// 是否触发全局硬停（例如请求参数错误、内容策略拒绝等不应继续补位的情况）。
    pub hard_stop: bool,
    /// 本路对应的账号/提供商是否允许继续补位其他候选。
    pub can_refill: bool,
    /// 需要额外排除的 attempt_key 列表（账号级冷却或提供商跳过）。
    pub exclude_keys: Vec<String>,
    /// 若需整家跳过，返回该提供商 ID。
    pub exclude_provider: Option<String>,
}

/// 并发模式记录真实失败（与串行 `finish_failure` 同源执行冷却/垫底/退避/熔断/解除粘滞，
/// 但不扣串行换号预算，也不由这里挑下一个账号）。
pub(super) fn record_parallel_failure(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    providers: &[&str],
    keys: &rotate::CooldownKeys<'_>,
    target: &RouteTarget,
    error: &mut GatewayError,
    branch_telemetry: &std::sync::Arc<super::usage::RequestTelemetry>,
    sticky: StickyContext<'_>,
) -> ParallelFailureDisposition {
    forget_sticky(service, ctx, sticky, target.attempt_key().as_deref());
    let model = error
        .routing_error
        .as_ref()
        .map(|decision| decision.model.clone())
        .unwrap_or_else(|| {
            target
                .account
                .as_ref()
                .map(|account| keys.for_account(account))
                .unwrap_or_else(|| keys.for_provider(&target.provider))
        });
    let settings = &ctx.error_policy.settings;
    let decision = error
        .routing_error
        .clone()
        .unwrap_or_else(|| error_policy::for_error_with(&ctx.error_policy, &target.provider, &model, error, false));
    error_policy::attach(error, &decision);
    error_policy::note(branch_telemetry, &decision, None);

    if let Some(account) = target.account_id.as_deref() {
        if decision.deprioritizes() {
            let until = service.route.deprioritize_mark_scoped(
                account,
                &target.provider,
                &model,
                decision.scope,
                &decision.rule,
                logging::now_ms(),
            );
            if until > logging::now_ms() {
                error
                    .retry_after_secs
                    .get_or_insert(until.saturating_sub(logging::now_ms()).max(0) as u64 / 1000 + 1);
            }
            branch_telemetry.note_error_policy(json!({ "resetAt": until, "timeSource": "sink" }));
        } else if let Some(entry) =
            error_policy::remember_cooldown(service, settings, account, &model, error, &decision)
        {
            let reset = entry["resetAt"].as_i64().unwrap_or(0);
            if reset > logging::now_ms() {
                error.retry_after_secs =
                    Some(reset.saturating_sub(logging::now_ms()).max(0) as u64 / 1000 + 1);
            }
            branch_telemetry
                .note_error_policy(json!({ "resetAt": entry["resetAt"], "timeSource": entry["timeSource"] }));
        }
        if decision.cooldown()
            && matches!(decision.kind, ErrorKind::RateLimit | ErrorKind::Quota | ErrorKind::Balance)
            && settings.sink
            && ctx.pinned_account.is_none()
        {
            service.route.sink_mark_for(account, logging::now_ms(), settings.sink_seconds);
        }
        if decision.kind == ErrorKind::Balance {
            crate::server::core::usage_query::refresh_after_balance_error(&service.store, account);
        }
        if decision.kind == ErrorKind::Transient
            && decision.rule.cooldown == crate::server::config::error_policy::CooldownMode::Protection
        {
            if settings.backoff {
                service.route.backoff_mark_for(
                    account,
                    logging::now_ms(),
                    settings.backoff_seconds,
                    settings.backoff_cap_seconds,
                );
            }
            if settings.breaker {
                service.route.breaker_failure(
                    account,
                    settings.breaker_failures as i64,
                    settings.breaker_seconds as i64,
                    logging::now_ms(),
                );
            }
        }
    }

    let mut exclude_keys = Vec::new();
    if let Some(key) = target.attempt_key() {
        exclude_keys.push(key);
    }
    if decision.scope == crate::server::config::error_policy::CooldownScope::Account {
        if let Some(id) = target.account_id.as_deref() {
            for candidate in
                rotate::scoped_accounts(service, providers, keys.request_model(), ctx.pinned_account, Some(&ctx.routing))
            {
                if crate::server::core::routing::account_id(&candidate) == Some(id) {
                    let key = crate::server::core::routing_groups::attempt_key(&candidate);
                    if !exclude_keys.contains(&key) {
                        exclude_keys.push(key);
                    }
                }
            }
        }
    }
    let exclude_provider = if decision.context_length_exceeded || decision.web_tools_incompatible {
        error_policy::exclude_context_exceeded_target(
            service,
            providers,
            keys,
            target,
            &mut exclude_keys,
            ctx.pinned_account,
            &ctx.routing,
        );
        None
    } else if decision.skips_provider() {
        error_policy::exclude_provider(
            service,
            providers,
            keys.request_model(),
            &target.provider,
            &mut exclude_keys,
            ctx.pinned_account,
            &ctx.routing,
        );
        Some(target.provider.clone())
    } else {
        None
    };

    let allows_skip = target
        .account_id
        .as_deref()
        .is_none_or(|account| rotate::allows_route_skip(service, account));
    let can_refill = !decision.hard_stop && decision.switches() && allows_skip;
    ParallelFailureDisposition {
        hard_stop: decision.hard_stop,
        can_refill,
        exclude_keys,
        exclude_provider,
    }
}
