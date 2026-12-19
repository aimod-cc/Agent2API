use std::sync::Arc;

use axum::http::HeaderMap;
use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::providers::adapter::{ProviderAdapter, RetryDecision};
use crate::server::errors::GatewayError;

use super::{error_policy, ForwardOutcome, usage::RequestTelemetry};

pub(super) async fn forward(
    adapter: &dyn ProviderAdapter,
    store: &AccountStore,
    account: &str,
    body: &Value,
    headers: &HeaderMap,
    proxy: Option<ResolvedProxy>,
    stream: bool,
    telemetry: &Arc<RequestTelemetry>,
    budget: &mut super::provider_loop::RetryBudget,
) -> Result<ForwardOutcome, GatewayError> {
    let mut refreshed = false;
    let mut last_error = None;
    let model = body["model"].as_str().unwrap_or("");
    loop {
        if telemetry.replay_guard().blocked() { return Err(last_error.unwrap_or_else(super::replay_guard::blocked_error)); }
        let result = adapter.forward_conversation(store, account, body, headers, proxy.clone(), stream, telemetry).await;
        let Err(mut error) = result else { return result; };
        if telemetry.is_cancelled() { return Err(super::cancellation::cancelled_error()); }
        let blocked_or_started = telemetry.replay_guard().blocked() || telemetry.response_started();
        let status = u16::try_from(error.status_code).unwrap_or(502);
        let class = adapter.classify_conversation_error(&error);
        let detail = error_policy::detail(&error);
        let policy = adapter.error_policy_async(status, &detail).await;
        let stop = error_policy::plugin_stops(adapter.provider_id(), &policy, &class, status, &detail);
        let mut decision = error_policy::decide_with(&budget.policy, adapter.provider_id(), model, &class, status, &detail,
            error.conversation_class.is_none() && error.native_response.is_none(), stop);
        if let Some(until) = policy.account_cooldown_until {
            let now = crate::server::logging::now_ms();
            if until > now {
                decision.reset_at = Some(decision.reset_at.unwrap_or(until).max(until));
            }
        }
        error_policy::attach(&mut error, &decision);
        error_policy::note(telemetry, &decision, super::error_policy_finish::blocked_reason(telemetry));
        if policy.suspend_account && !account.is_empty() {
            super::error_policy_finish::persist_account_action(store, account, true, None, &policy.reason);
        }
        if blocked_or_started || decision.hard_stop {
            if decision.hard_stop && !account.is_empty() {
                super::error_policy_finish::persist_account_action(
                    store,
                    account,
                    false,
                    policy.account_cooldown_until,
                    &policy.reason,
                );
            }
            return Err(error);
        }
        if !adapter.forwards_response() { return Err(error); }
        if decision.refreshes() {
            if refreshed || !adapter.supports_refresh() || account.is_empty() || !budget.can_wait_for(&decision, decision.retry_delay(0)) { return Err(error); }
            let refresh_before = crate::server::core::blocking::in_place(|| store.credential_stamp(account));
            let refresh = adapter.refresh_access_token(store, account);
            let refreshed_result = if let Some(cancel) = telemetry.cancel_token() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(super::cancellation::cancelled_error()),
                    result = refresh => result,
                }
            } else { refresh.await };
            match &refreshed_result {
                Ok(_) => crate::server::core::blocking::in_place(|| {
                    crate::server::core::credential_maintenance::note_refresh_success(store, account);
                }),
                Err(refresh_error) => {
                    crate::server::core::blocking::in_place(|| {
                        crate::server::core::credential_maintenance::note_refresh_failure(
                            store,
                            account,
                            refresh_before,
                            refresh_error,
                        );
                    });
                }
            }
            if telemetry.replay_guard().blocked() || telemetry.response_started() { return Err(error); }
            let delay = decision.retry_delay(0);
            if refreshed_result.is_err() || !budget.take_retry_for(&decision, delay) { return Err(error); }
            telemetry.note_attempt_retry("登录凭证已刷新，在原账号重试一次", Some(401), delay);
            super::error_policy_send::sleep_or_cancel(telemetry, delay).await;
            refreshed = true; last_error = Some(error); continue;
        }
        if !decision.retries() || budget.remaining_for(&decision) == 0 { return Err(error); }
        let suggested = adapter.retry_decision_async(status, &detail, budget.used(), budget.limit_for(&decision)).await;
        let (delay, reason) = match suggested {
            RetryDecision::Retry { delay_ms, reason } => (decision.retry_delay(delay_ms), reason),
            RetryDecision::Default | RetryDecision::Stop { .. } => (decision.retry_delay(0), "按统一错误规则在原账号重发".to_string()),
        };
        if !budget.take_retry_for(&decision, delay) {
            error_policy::note(telemetry, &decision, Some("重发次数或累计等待已用尽，不缩短上游恢复时间"));
            return Err(error);
        }
        telemetry.note_attempt_retry(&reason, Some(i64::from(status)), delay);
        if let Some(cancel) = telemetry.cancel_token() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(super::cancellation::cancelled_error()),
                _ = tokio::time::sleep(std::time::Duration::from_millis(delay)) => {}
            }
        } else { tokio::time::sleep(std::time::Duration::from_millis(delay)).await; }
        last_error = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::config::error_policy::{ErrorPolicySnapshot, ErrorSettings};
    use crate::server::core::auth::AuthService;
    use crate::server::core::privacy::{CompiledPrivacySettings, RequestVault};
    use crate::server::core::prompt::{PromptChoice, PromptMode, PromptPlan, PromptSource};
    use crate::server::core::providers::adapter::{ChatRequestPlan, ModelRefreshOutcome, UpstreamErrorClass};
    use crate::server::core::providers::policy::ErrorPolicy;
    use crate::server::core::providers::ProviderKind;
    use crate::server::core::upstream::error_policy_finish::{finish_failure, StickyContext};
    use crate::server::core::upstream::payload::ProviderContext;
    use crate::server::core::upstream::provider_loop::RetryBudget;
    use crate::server::core::upstream::replay_guard::ReplayError;
    use crate::server::core::upstream::route_context::RequestRouting;
    use crate::server::core::upstream::{rotate, RouteTarget, UpstreamService};
    use crate::server::db::Db;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TEST_PROVIDER: &str = "custom-replay-test";

    struct ConversationReplayAdapter {
        hits: AtomicUsize,
        confirmed_not_sent: bool,
    }

    impl ProviderAdapter for ConversationReplayAdapter {
        fn kind(&self) -> ProviderKind { ProviderKind::CodeArts }
        fn provider_id(&self) -> &'static str { TEST_PROVIDER }
        fn list_models(&self) -> Vec<Value> { Vec::new() }
        fn forwards_response(&self) -> bool { true }
        fn build_chat_request(&self, _: &Value, _: &Value, _: &HeaderMap) -> Result<ChatRequestPlan, GatewayError> {
            unreachable!()
        }
        fn ensure_access_token<'a>(&'a self, _: &'a AccountStore, _: &'a str)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            unreachable!()
        }
        fn refresh_models<'a>(&'a self, _: &'a AccountStore, _: &'a str, _: bool)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = ModelRefreshOutcome> + Send + 'a>> {
            unreachable!()
        }
        fn classify_error(&self, status: u16, body: &Value) -> UpstreamErrorClass {
            UpstreamErrorClass::Fatal {
                status,
                message: body["message"].as_str().unwrap_or("upstream error").to_string(),
                upstream_code: None,
            }
        }
        fn is_error_response(&self, status: u16, _: &HeaderMap) -> bool {
            !(200..300).contains(&status)
        }
        fn classify_conversation_error(&self, error: &GatewayError) -> UpstreamErrorClass {
            UpstreamErrorClass::Fatal {
                status: u16::try_from(error.status_code).unwrap_or(502),
                message: error.message.clone(),
                upstream_code: error.upstream_code,
            }
        }
        fn error_policy_async<'a>(&'a self, _: u16, _: &'a Value)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = ErrorPolicy> + Send + 'a>> {
            Box::pin(async { ErrorPolicy::default() })
        }
        fn retry_decision_async<'a>(&'a self, _: u16, _: &'a Value, _: usize, _: usize)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = RetryDecision> + Send + 'a>> {
            Box::pin(async { RetryDecision::Default })
        }
        fn forward_conversation<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
            _: &'a Value,
            _: &'a HeaderMap,
            _: Option<ResolvedProxy>,
            _: bool,
            telemetry: &'a Arc<RequestTelemetry>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ForwardOutcome, GatewayError>> + Send + 'a>> {
            Box::pin(async move {
                self.hits.fetch_add(1, Ordering::SeqCst);
                let lease = telemetry
                    .replay_guard()
                    .open_call()
                    .map_err(|_| super::super::replay_guard::blocked_error())?;
                let prep = lease.preparation();
                prep.freeze().map_err(|_| super::super::replay_guard::blocked_error())?;
                if self.confirmed_not_sent {
                    prep.confirm_unsubmitted_before_send();
                } else {
                    prep.lock_permanent_replay_block_with_reason(
                        "请求在发送或等待上游响应阶段失败，无法确认未提交；保持不可重放，不重发不换号",
                    );
                }
                lease.close();
                Err(GatewayError::with_status(502, "CodeArts 请求或响应读取失败"))
            })
        }
    }

    fn policy_snapshot_502_retry_then_switch() -> Arc<ErrorPolicySnapshot> {
        let mut settings = ErrorSettings::default();
        settings.resends = 2;
        settings.switches = 1;
        settings.interval_seconds = 0;
        settings.backoff = false;
        settings.breaker = false;
        Arc::new(ErrorPolicySnapshot { settings, configured: true, legacy: false })
    }

    async fn run_502_case(confirmed_not_sent: bool) -> (usize, bool, Arc<RequestTelemetry>, bool) {
        let dir = tempfile::tempdir().unwrap();
        let store = AccountStore::with_db(Some(Db::open(&dir.path().join("agent2api.db")).unwrap()));
        let first = store
            .add_custom_account(TEST_PROVIDER, &json!({ "noAuth": true }), Some("acc-1"))
            .unwrap()
            .account;
        let _second = store
            .add_custom_account(TEST_PROVIDER, &json!({ "noAuth": true }), Some("acc-2"))
            .unwrap()
            .account;
        let id1 = first["id"].as_str().unwrap().to_string();
        let service = UpstreamService::new(store.clone(), AuthService::for_store(store));
        let target = RouteTarget {
            provider: TEST_PROVIDER.into(),
            account_id: Some(id1.clone()),
            account: Some(first),
            proxy: None,
            priority: None,
            proxy_notice: None,
            decision: None,
        };

        let policy = policy_snapshot_502_retry_then_switch();
        let mut budget = RetryBudget::from_snapshot(policy.clone());
        let telemetry = Arc::new(RequestTelemetry::new());
        telemetry.note_attempt_started(TEST_PROVIDER, "acc-1");

        let adapter = ConversationReplayAdapter { hits: AtomicUsize::new(0), confirmed_not_sent };
        let body = json!({ "model": "deepseek-v3" });
        let headers = HeaderMap::new();
        let mut err = forward(&adapter, &service.store, &id1, &body, &headers, None, false, &telemetry, &mut budget)
            .await
            .err()
            .expect("全部重发均失败应返回 502");

        let routing = RequestRouting::capture_request("deepseek-v3", &service.store, &body, None, false).unwrap();
        let sanitize = crate::server::config::SanitizeSettings::default();
        let privacy = Arc::new(CompiledPrivacySettings::compile(Default::default()).unwrap());
        let providers_prompt = BTreeMap::new();
        let prompt = PromptPlan::new(
            PromptChoice { mode: PromptMode::Passthrough, text: "", source: PromptSource::None },
            &providers_prompt,
            &[],
            false,
        );
        let ctx = ProviderContext {
            body: &body,
            native: None,
            routing,
            error_policy: policy,
            parallel_policy: crate::server::config::parallel_policy::snapshot(),
            vision: None,
            direct_provider: None,
            direct_model: None,
            compact_routed: false,
            title_routed: false,
            stream: false,
            images: None,
            embeddings: false,
            rerank: false,
            decision: None,
            client_headers: &headers,
            telemetry: &telemetry,
            sanitize: &sanitize,
            privacy,
            privacy_vault: RequestVault::global(),
            developer_role_compat: true,
            image_compress: Default::default(),
            prompt,
            preserve_system_prompt: false,
            key_scope: None,
            pinned_account: None,
            ignore_model_gate: false,
            proxy_override: None,
        };
        let keys = rotate::CooldownKeys::new("deepseek-v3");
        let mut tried = Vec::new();
        let mut switches_left = 1usize;
        let sticky = StickyContext { key: "k", model: "deepseek-v3", generation: 0 };
        let switched = finish_failure(&service, &ctx, &[TEST_PROVIDER], &keys, &target, &mut err, &mut tried, &mut switches_left, 1, sticky);
        (adapter.hits.load(Ordering::SeqCst), telemetry.replay_guard().blocked(), telemetry, switched)
    }

    #[tokio::test]
    async fn confirmed_not_sent_502_retries_on_same_account_and_allows_account_switch() {
        let (hits, blocked, telemetry, switched) = run_502_case(true).await;
        assert_eq!(hits, 3, "确认未发出应允许原账号首轮 + 2 次重发");
        assert!(!blocked, "重发耗尽后外层换号不得被重放保护拦截");
        assert!(telemetry.replay_guard().open_call().is_ok());
        assert!(switched, "存在其他可用账号且确认未发出时应允许换号");
    }

    #[tokio::test]
    async fn uncertain_submission_502_keeps_replay_blocked_and_records_stage_reason() {
        let (hits, blocked, telemetry, switched) = run_502_case(false).await;
        assert_eq!(hits, 1, "已发送/结果不确定时必须阻止原账号重发");
        assert!(blocked);
        assert_eq!(telemetry.replay_guard().open_call().err(), Some(ReplayError::Blocked));
        let recorded_reason = telemetry.snapshot().attempts_detail[0]
            .error_policy
            .as_ref()
            .and_then(|value| value["reason"].as_str())
            .unwrap_or("")
            .to_string();
        assert!(recorded_reason.contains("发送或等待上游响应阶段失败"), "实际 reason={recorded_reason}");
        assert!(!switched, "已发送/结果不确定时即使有其他账号也不得换号");
    }
}
