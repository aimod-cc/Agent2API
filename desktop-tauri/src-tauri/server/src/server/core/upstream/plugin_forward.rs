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
        let forward_before = if account.is_empty() {
            None
        } else {
            crate::server::core::blocking::in_place(|| store.credential_stamp(account))
        };
        let result = adapter.forward_conversation(store, account, body, headers, proxy.clone(), stream, telemetry).await;
        let Err(mut error) = result else { return result; };
        if telemetry.is_cancelled() {
            if let Some(capture) = telemetry.capture() { capture.mark_cancelled(); }
            return Err(super::cancellation::cancelled_error());
        }
        let relogin_required = !account.is_empty()
            && crate::server::core::account_error_semantics::is_relogin_required(
                Some(adapter.provider_id()),
                &error,
            );
        if relogin_required {
            crate::server::core::blocking::in_place(|| {
                crate::server::core::credential_maintenance::note_refresh_failure_for(
                    store,
                    Some(adapter.provider_id()),
                    account,
                    forward_before,
                    &error,
                );
            });
        }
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
        let blocked_reason = super::error_policy_finish::blocked_reason(telemetry);
        error_policy::note(telemetry, &decision, blocked_reason.as_deref());
        if policy.suspend_account && !account.is_empty() {
            super::error_policy_finish::persist_account_action(store, account, true, None, &policy.reason);
        }
        if blocked_or_started || decision.hard_stop {
            telemetry.record_capture_error(&error, budget.used(), true);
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
        if !adapter.forwards_response() {
            telemetry.record_capture_error(&error, budget.used(), budget.used() > 0);
            return Err(error);
        }
        if decision.refreshes() {
            if relogin_required
                || refreshed
                || !adapter.supports_refresh()
                || account.is_empty()
                || crate::server::core::blocking::in_place(|| store.needs_relogin(account))
                || !budget.can_wait_for(&decision, decision.retry_delay(0))
            {
                telemetry.record_capture_error(&error, budget.used(), budget.used() > 0);
                return Err(error);
            }
            telemetry.record_capture_error(&error, budget.used(), false);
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
                        crate::server::core::credential_maintenance::note_refresh_failure_for(
                            store,
                            Some(adapter.provider_id()),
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
            telemetry.note_attempt_retry("登录凭证已刷新，在原账号重试一次", Some(401), delay, Some(&error.message));
            super::error_policy_send::sleep_or_cancel(telemetry, delay).await;
            refreshed = true; last_error = Some(error); continue;
        }
        if relogin_required || !decision.retries() || budget.remaining_for(&decision) == 0 {
            telemetry.record_capture_error(&error, budget.used(), budget.used() > 0);
            return Err(error);
        }
        let suggested = adapter.retry_decision_async(status, &detail, budget.used(), budget.limit_for(&decision)).await;
        let (delay, reason) = match suggested {
            RetryDecision::Retry { delay_ms, reason } => (decision.retry_delay(delay_ms), reason),
            RetryDecision::Default | RetryDecision::Stop { .. } => (decision.retry_delay(0), "按统一错误规则在原账号重发".to_string()),
        };
        if !budget.take_retry_for(&decision, delay) {
            telemetry.record_capture_error(&error, budget.used(), budget.used() > 0);
            error_policy::note(telemetry, &decision, Some("重发次数或累计等待已用尽，不缩短上游恢复时间"));
            return Err(error);
        }
        telemetry.record_capture_error(&error, budget.used().saturating_sub(1), false);
        telemetry.note_attempt_retry(&reason, Some(i64::from(status)), delay, Some(&error.message));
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use serde_json::json;

    use crate::server::config::error_policy::{
        CooldownMode, CooldownScope, ErrorAction, ErrorKind, ErrorPolicySnapshot, ErrorRule,
        ErrorSettings,
    };
    use crate::server::core::providers::ProviderKind;
    use crate::server::core::providers::adapter::{
        ChatRequestPlan, ModelRefreshOutcome, UpstreamErrorClass,
    };
    use crate::server::core::providers::policy::ErrorPolicy;

    #[derive(Clone, Copy)]
    enum MockFailureMode {
        ConnectFailedThenSwitch,
        SubmittedStreamDrop,
    }

    struct MockCodeArtsAdapter {
        mode: MockFailureMode,
        attempts: Arc<AtomicUsize>,
    }

    impl ProviderAdapter for MockCodeArtsAdapter {
        fn kind(&self) -> ProviderKind {
            ProviderKind::WorkBuddy
        }
        fn provider_id(&self) -> &'static str {
            "codearts"
        }
        fn list_models(&self) -> Vec<Value> {
            Vec::new()
        }
        fn forwards_response(&self) -> bool {
            true
        }
        fn build_chat_request(
            &self,
            _: &Value,
            _: &Value,
            _: &HeaderMap,
        ) -> Result<ChatRequestPlan, GatewayError> {
            panic!("插件会话转发测试不应走 build_chat_request")
        }
        fn ensure_access_token<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>,
        > {
            Box::pin(async { panic!("插件会话转发测试不应读取凭证") })
        }
        fn refresh_models<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
            _: bool,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ModelRefreshOutcome> + Send + 'a>> {
            Box::pin(async { panic!("插件会话转发测试不应拉取模型") })
        }
        fn classify_error(&self, status: u16, body: &Value) -> UpstreamErrorClass {
            UpstreamErrorClass::Fatal {
                status,
                message: body["message"].as_str().unwrap_or("codearts error").to_string(),
                upstream_code: None,
            }
        }
        fn is_error_response(&self, status: u16, _: &HeaderMap) -> bool {
            !(200..300).contains(&status)
        }
        fn retry_decision_async<'a>(
            &'a self,
            _: u16,
            _: &'a Value,
            _: usize,
            _: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = RetryDecision> + Send + 'a>> {
            Box::pin(async { RetryDecision::Default })
        }
        fn error_policy_async<'a>(
            &'a self,
            _: u16,
            _: &'a Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ErrorPolicy> + Send + 'a>> {
            Box::pin(async { ErrorPolicy::default() })
        }
        fn forward_conversation<'a>(
            &'a self,
            _store: &'a AccountStore,
            account_id: &'a str,
            _body: &'a Value,
            _client_headers: &'a HeaderMap,
            _proxy: Option<ResolvedProxy>,
            _stream: bool,
            telemetry: &'a Arc<RequestTelemetry>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ForwardOutcome, GatewayError>> + Send + 'a>,
        > {
            let mode = self.mode;
            let attempts = Arc::clone(&self.attempts);
            Box::pin(async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                let lease = telemetry
                    .replay_guard()
                    .open_call()
                    .map_err(|_| super::super::replay_guard::blocked_error())?;
                let prep = lease.preparation();
                prep.freeze().expect("同代首次冻结必须成功");
                match mode {
                    MockFailureMode::ConnectFailedThenSwitch => {
                        if account_id == "acc-2" {
                            prep.lock_permanent_replay_block_with_detail(
                                "upstream_response",
                                "上游已返回 HTTP 200，无法确认是否已受理或扣费",
                            );
                            lease.close();
                            return Ok(ForwardOutcome::Completion {
                                body: json!({ "id": "ok-from-acc-2" }),
                            });
                        }
                        prep.confirm_unsubmitted_http_rejection_with_stage("connect_failed");
                        lease.close();
                        Err(GatewayError::with_status(
                            502,
                            "CodeArts 请求或响应读取失败；没有在本次调用内切换账号、回退直连或重发请求",
                        )
                        .with_code("codearts_transport"))
                    }
                    MockFailureMode::SubmittedStreamDrop => {
                        prep.lock_permanent_replay_block_with_detail(
                            "upstream_response",
                            "上游已返回 HTTP 200，无法确认是否已受理或扣费",
                        );
                        prep.note_response_read_failure();
                        lease.close();
                        Err(GatewayError::with_status(
                            502,
                            "CodeArts 请求或响应读取失败；没有在本次调用内切换账号、回退直连或重发请求",
                        )
                        .with_code("codearts_transport"))
                    }
                }
            })
        }
    }

    fn transient_502_budget(resends: u64) -> super::super::provider_loop::RetryBudget {
        let mut settings = ErrorSettings::default();
        settings.resends = resends;
        settings.interval_seconds = 0;
        settings.rules = vec![ErrorRule {
            id: "transient".into(),
            name: "临时传输失败".into(),
            kind: ErrorKind::Transient,
            extra_kinds: Vec::new(),
            statuses: vec![502],
            code: String::new(),
            provider: "*".into(),
            model: String::new(),
            enabled: true,
            action: ErrorAction::RetryThenSwitch,
            resends: Some(resends),
            interval_seconds: Some(0),
            cooldown: CooldownMode::Protection,
            fallback_seconds: 10,
            exponential: false,
            fallback_cap_seconds: 60,
            scope: CooldownScope::Model,
        }];
        let snapshot = Arc::new(ErrorPolicySnapshot {
            settings,
            configured: true,
            legacy: false,
        });
        super::super::provider_loop::RetryBudget::from_snapshot(snapshot)
    }

    /// 回归（Issue #1017 场景 1）：确认未发出（建连失败）时，应按 transient + 502 规则原账号重发，
    /// 次数用尽后不锁死重放保护，允许切换到下一个可用账号并成功完成请求。
    #[tokio::test]
    async fn codearts_unsubmitted_connect_failure_retries_and_allows_account_switch() {
        let store = AccountStore::with_db(None);
        let attempts = Arc::new(AtomicUsize::new(0));
        let adapter = MockCodeArtsAdapter {
            mode: MockFailureMode::ConnectFailedThenSwitch,
            attempts: Arc::clone(&attempts),
        };
        let telemetry = Arc::new(RequestTelemetry::new());
        telemetry.note_attempt_started("codearts", "acc-1");
        let mut budget = transient_502_budget(2);
        let body = json!({ "model": "deepseek-v4.1-flash-1017" });
        let headers = HeaderMap::new();

        let err = forward(&adapter, &store, "acc-1", &body, &headers, None, false, &telemetry, &mut budget)
            .await
            .err()
            .expect("acc-1 连续建连失败耗尽重发后应返回错误以便换号");
        assert_eq!(err.status_code, 502);
        assert_eq!(attempts.load(Ordering::SeqCst), 3, "应执行 1 次首试 + 2 次同账号重发");
        assert!(!telemetry.replay_guard().blocked(), "确认未发送不得锁死外层换号资格");
        let snapshot = telemetry.snapshot();
        assert_eq!(
            snapshot.attempts_detail[0].error_policy.as_ref().and_then(|v| v["failureStage"].as_str()),
            Some("connect_failed")
        );

        // 切换到 acc-2（共用同一 telemetry / ReplayGuard），应成功发出并拿到结果
        let ok = forward(&adapter, &store, "acc-2", &body, &headers, None, false, &telemetry, &mut budget)
            .await
            .expect("换号到 acc-2 后应成功完成请求");
        assert!(matches!(ok, ForwardOutcome::Completion { .. }));
        assert_eq!(attempts.load(Ordering::SeqCst), 4);
    }

    /// 回归（Issue #1017 场景 2）：已提交后响应流中断，必须保持不可重放保护（不重发、不换号），
    /// 并在 errorPolicy 中标明失败阶段与禁止重放依据。
    #[tokio::test]
    async fn codearts_submitted_stream_drop_blocks_retry_and_switch_with_diagnostic_detail() {
        let store = AccountStore::with_db(None);
        let attempts = Arc::new(AtomicUsize::new(0));
        let adapter = MockCodeArtsAdapter {
            mode: MockFailureMode::SubmittedStreamDrop,
            attempts: Arc::clone(&attempts),
        };
        let telemetry = Arc::new(RequestTelemetry::new());
        telemetry.note_attempt_started("codearts", "acc-1");
        let mut budget = transient_502_budget(2);
        let body = json!({ "model": "deepseek-v4.1-flash-1017" });
        let headers = HeaderMap::new();

        let err = forward(&adapter, &store, "acc-1", &body, &headers, None, false, &telemetry, &mut budget)
            .await
            .err()
            .expect("已提交后断流应直接返回错误");
        assert_eq!(err.status_code, 502);
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "已进入不可重放状态不得重发");
        assert!(telemetry.replay_guard().blocked(), "已提交后断流必须永久拦截换号");

        let snapshot = telemetry.snapshot();
        let policy = snapshot.attempts_detail[0].error_policy.clone().expect("应记录 errorPolicy 诊断信息");
        assert_eq!(policy["failureStage"].as_str(), Some("response_read"));
        assert!(
            policy["replayBlockBasis"].as_str().is_some_and(|v| v.contains("读取响应阶段")),
            "应记录禁止重放依据: {policy}"
        );
        assert!(
            policy["reason"].as_str().is_some_and(|v| v.contains("读取上游响应")),
            "reason 应标明失败阶段: {policy}"
        );
    }

    struct MockReloginForwardAdapter {
        forward_err: GatewayError,
        refresh_err: GatewayError,
        refresh_calls: Arc<AtomicUsize>,
    }

    impl ProviderAdapter for MockReloginForwardAdapter {
        fn kind(&self) -> ProviderKind {
            ProviderKind::WorkBuddy
        }
        fn provider_id(&self) -> &'static str {
            "workbuddy"
        }
        fn supports_refresh(&self) -> bool {
            true
        }
        fn forwards_response(&self) -> bool {
            true
        }
        fn list_models(&self) -> Vec<Value> {
            Vec::new()
        }
        fn build_chat_request(
            &self,
            _: &Value,
            _: &Value,
            _: &HeaderMap,
        ) -> Result<ChatRequestPlan, GatewayError> {
            panic!("not used")
        }
        fn ensure_access_token<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
        fn refresh_access_token<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            let err = self.refresh_err.clone();
            let calls = Arc::clone(&self.refresh_calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(err)
            })
        }
        fn refresh_models<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
            _: bool,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ModelRefreshOutcome> + Send + 'a>> {
            panic!("not used")
        }
        fn classify_error(&self, status: u16, body: &Value) -> UpstreamErrorClass {
            if status == 401 {
                UpstreamErrorClass::TokenExpired {
                    message: body["message"].as_str().unwrap_or("401").to_string(),
                }
            } else {
                UpstreamErrorClass::Fatal {
                    status,
                    message: body["message"].as_str().unwrap_or("error").to_string(),
                    upstream_code: None,
                }
            }
        }
        fn is_error_response(&self, status: u16, _: &HeaderMap) -> bool {
            !(200..300).contains(&status)
        }
        fn retry_decision_async<'a>(
            &'a self,
            _: u16,
            _: &'a Value,
            _: usize,
            _: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = RetryDecision> + Send + 'a>> {
            Box::pin(async { RetryDecision::Default })
        }
        fn error_policy_async<'a>(
            &'a self,
            _: u16,
            _: &'a Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ErrorPolicy> + Send + 'a>> {
            Box::pin(async { ErrorPolicy::default() })
        }
        fn forward_conversation<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
            _: &'a Value,
            _: &'a HeaderMap,
            _: Option<ResolvedProxy>,
            _: bool,
            _: &'a Arc<RequestTelemetry>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ForwardOutcome, GatewayError>> + Send + 'a>> {
            let err = self.forward_err.clone();
            Box::pin(async move { Err(err) })
        }
    }

    fn auth_refresh_budget() -> super::super::provider_loop::RetryBudget {
        let mut settings = ErrorSettings::default();
        settings.resends = 1;
        settings.interval_seconds = 0;
        settings.rules = vec![ErrorRule {
            id: "auth".into(),
            name: "登录失效".into(),
            kind: ErrorKind::Auth,
            extra_kinds: Vec::new(),
            statuses: vec![401],
            code: String::new(),
            provider: "*".into(),
            model: String::new(),
            enabled: true,
            action: ErrorAction::RefreshThenSwitch,
            resends: Some(1),
            interval_seconds: Some(0),
            cooldown: CooldownMode::Fixed,
            fallback_seconds: 300,
            exponential: false,
            fallback_cap_seconds: 1800,
            scope: CooldownScope::Account,
        }];
        let snapshot = Arc::new(ErrorPolicySnapshot {
            settings,
            configured: true,
            legacy: false,
        });
        super::super::provider_loop::RetryBudget::from_snapshot(snapshot)
    }

    #[tokio::test]
    async fn forward_marks_relogin_and_skips_redundant_refresh_when_relogin_required() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let db = crate::server::db::Db::open(&dir.path().join("agent2api.db")).expect("db");
        for id in ["wb-fwd-direct", "wb-fwd-refresh"] {
            db.with(|conn| {
                conn.execute(
                    "INSERT INTO accounts(id, provider, priority, enabled, added_at, data)
                     VALUES(?1, 'workbuddy', 1, 1, 1, ?2)",
                    rusqlite::params![
                        id,
                        json!({
                            "id": id,
                            "provider": "workbuddy",
                            "name": id,
                            "refreshToken": "rt",
                            "enabled": true,
                            "priority": 1
                        })
                        .to_string()
                    ],
                )
            })
            .expect("db")
            .expect("insert");
        }
        let store = AccountStore::with_db(Some(db));
        let body = json!({ "model": "deepseek-v3" });
        let headers = HeaderMap::new();

        // 1. forward_conversation 内部懒续期直接返回 refresh_token_expired：立即标 needsRelogin，不重复调 refresh_access_token
        let refresh_calls = Arc::new(AtomicUsize::new(0));
        let adapter = MockReloginForwardAdapter {
            forward_err: GatewayError::with_status(401, "12153: invalid_grant: refresh token revoked")
                .with_code("refresh_token_expired"),
            refresh_err: GatewayError::with_status(500, "should not be called"),
            refresh_calls: Arc::clone(&refresh_calls),
        };
        let telemetry = Arc::new(RequestTelemetry::new());
        telemetry.note_attempt_started("workbuddy", "wb-fwd-direct");
        let mut budget = auth_refresh_budget();
        let err = forward(&adapter, &store, "wb-fwd-direct", &body, &headers, None, false, &telemetry, &mut budget)
            .await
            .err()
            .expect("应返回错误");
        assert_eq!(err.code.as_deref(), Some("refresh_token_expired"));
        assert_eq!(refresh_calls.load(Ordering::SeqCst), 0);
        assert!(store.needs_relogin("wb-fwd-direct"));

        // 2. forward_conversation 返回普通 401 -> 调一次 refresh_access_token 返回 refresh_token_expired：标 needsRelogin
        let refresh_calls = Arc::new(AtomicUsize::new(0));
        let adapter = MockReloginForwardAdapter {
            forward_err: GatewayError::with_status(401, "token expired").with_code("workbuddy_upstream"),
            refresh_err: GatewayError::with_status(401, "12153: invalid_grant: refresh token revoked")
                .with_code("refresh_token_expired"),
            refresh_calls: Arc::clone(&refresh_calls),
        };
        let telemetry = Arc::new(RequestTelemetry::new());
        telemetry.note_attempt_started("workbuddy", "wb-fwd-refresh");
        let mut budget = auth_refresh_budget();
        let err = forward(&adapter, &store, "wb-fwd-refresh", &body, &headers, None, false, &telemetry, &mut budget)
            .await
            .err()
            .expect("应返回错误");
        assert_eq!(err.status_code, 401);
        assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
        assert!(store.needs_relogin("wb-fwd-refresh"));
    }
}
