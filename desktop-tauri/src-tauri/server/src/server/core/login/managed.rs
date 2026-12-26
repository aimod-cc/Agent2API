//! 登录任务持有步骤、监听器和执行体绑定；单次 Wasm 调用结束不会销毁整个流程。
//! 普通 JSON 不构成可信事件；一次性输入只经 Call 进入原执行体，绝不自动重放。
mod autoclaw;
mod call;
mod catpaw;
mod kiro;
mod loopback;
mod step;
mod trae;

pub use call::Call;
pub(crate) use call::{TraeCallSource, KiroCallSource};
pub(crate) use kiro::{KiroExchangeInput, KiroExchangePermit};
pub(crate) use trae::{close_trae_for_host, trae_release_ready, wait_trae_for_host};
pub(crate) use step::Step;

use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use serde_json::{json, Value};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use super::{LoginProxySelection, LoginTaskContext, LoginTaskHandle, LoginTaskState, LOGIN_TIMEOUT_MS};
use crate::server::{core::providers::adapter::ProviderAdapter, errors::GatewayError, logging, ServerState};

struct RuntimeBinding {
    identity: usize,
    generation: u64,
    stopped: CancellationToken,
    alive: Arc<dyn Fn() -> bool + Send + Sync>,
    cleanup: Arc<dyn Fn() + Send + Sync>,
}

pub(super) const MAX_MANAGED_STEPS: u8 = 6;

pub(super) fn uses_legacy_loopback(provider: &str, legacy_profile_ids: &[&str]) -> bool {
    crate::server::core::plugin_host::wasm::uses_legacy_loopback_profile(
        provider,
        legacy_profile_ids,
    )
}

struct State {
    step: Option<Step>,
    active: Option<String>,
    callback_step: Option<String>,
    transitions: u8,
    runtime: Option<Arc<RuntimeBinding>>,
    leases: std::collections::HashMap<String, loopback::Lease>,
    catpaw: catpaw::SessionState,
    kiro: kiro::SessionState,
    trae: trae::SessionState,
}

pub(crate) struct Session {
    flow: String,
    provider: String,
    method_index: u64,
    browser_mode: &'static str,
    expires_at: i64,
    deadline: tokio::time::Instant,
    cancel: CancellationToken,
    local_source: Option<crate::server::access::login_source::Source>,
    state: Mutex<State>,
    kiro_completed: Mutex<Option<kiro::Completion>>,
    submit_in_flight: AtomicBool,
    _reservation: OwnedSemaphorePermit,
}

impl Session {
    fn is_expired(&self) -> bool {
        tokio::time::Instant::now() >= self.deadline || logging::now_ms() >= self.expires_at
    }

    fn valid(&self) -> bool {
        !self.cancel.is_cancelled() && !self.is_expired()
            && self.local_source.as_ref().is_none_or(|source| !source.revocation().is_cancelled())
    }

    fn close(&self) {
        let (runtime, leases, catpaw, kiro, trae, step, kiro_completed) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            // Trae发送门与关闭共用原Session锁；关闭先赢则worker绝不提交新HTTP。
            state.trae.revoke();
            self.cancel.cancel();
            let step = state.step.take();
            state.active = None;
            state.callback_step = None;
            let kiro_completed = self.kiro_completed.lock().unwrap_or_else(|error| error.into_inner()).take();
            (state.runtime.take(), std::mem::take(&mut state.leases), std::mem::take(&mut state.catpaw),
                std::mem::take(&mut state.kiro), std::mem::take(&mut state.trae), step, kiro_completed)
        };
        // 先撤销会话，再在同步锁外销毁客户端、端点租约及有限身份回执。
        drop(trae);
        drop(kiro_completed);
        drop(kiro);
        drop(catpaw);
        drop(leases);
        drop(step);
        if let Some(runtime) = runtime { (runtime.cleanup)(); }
    }
}

impl Drop for Session {
    fn drop(&mut self) { self.close(); }
}

#[derive(Clone)]
struct WeakTask {
    inner: Weak<Mutex<LoginTaskState>>,
    context: Weak<LoginTaskContext>,
    operation: Weak<tokio::sync::Mutex<()>>,
    ticket: u64,
}

impl WeakTask {
    fn new(task: &LoginTaskHandle) -> Result<Self, GatewayError> {
        Ok(Self { inner: Arc::downgrade(&task.inner),
            context: Arc::downgrade(task.context.as_ref().ok_or_else(unavailable)?),
            operation: Arc::downgrade(&task.operation), ticket: task.ticket })
    }
    fn upgrade(&self) -> Option<LoginTaskHandle> {
        Some(LoginTaskHandle { inner: self.inner.upgrade()?, context: Some(self.context.upgrade()?),
            operation: self.operation.upgrade()?, ticket: self.ticket })
    }
}

pub(super) fn unavailable() -> GatewayError {
    GatewayError::with_status(409, "托管登录已结束、过期或执行体已变化，请重新发起")
}

pub(super) fn unavailable_because(guard: &'static str, detail: &'static str) -> GatewayError {
    logging::log(
        "[Login][Managed]",
        &format!("托管登录守卫拦截: guard={guard} ({detail})"),
    );
    GatewayError::with_status(
        409,
        format!("托管登录已结束、过期或执行体已变化，请重新发起（{detail}）"),
    )
}

fn expired_error() -> GatewayError {
    GatewayError::with_status(409, "托管登录已过期，请重新发起")
}

fn nonce() -> Result<String, GatewayError> {
    let mut bytes = [0; 24];
    getrandom::getrandom(&mut bytes).map_err(|_| GatewayError::with_status(500, "无法生成安全的登录标识"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn session(task: &LoginTaskHandle) -> Result<Arc<Session>, GatewayError> {
    let context = task.context.as_ref().ok_or_else(|| unavailable_because("session.context_missing", "登录任务缺少托管上下文"))?;
    let session = context
        .managed
        .lock()
        .map_err(|_| unavailable_because("session.lock_poisoned", "托管会话锁异常"))?
        .clone()
        .ok_or_else(|| unavailable_because("session.missing", "托管登录会话不存在"))?;
    let snapshot = task.snapshot();
    if !snapshot.managed {
        return Err(unavailable_because("session.not_managed", "当前任务不是托管登录"));
    }
    if snapshot.done {
        return Err(unavailable_because("session.task_done", "登录任务已结束"));
    }
    if snapshot.canceled {
        return Err(unavailable_because("session.task_canceled", "登录任务已取消"));
    }
    if !session.valid() {
        return Err(unavailable_because("session.invalid_or_expired", "托管会话已取消或已过期"));
    }
    if snapshot.provider != session.provider
        || snapshot.state.as_deref() != Some(session.flow.as_str())
        || snapshot.method_index != Some(session.method_index)
    {
        return Err(unavailable_because("session.snapshot_mismatch", "登录任务快照与托管会话不一致"));
    }
    Ok(session)
}

pub(crate) fn check_source(task: &LoginTaskHandle, headers: &axum::http::HeaderMap) -> Result<(), GatewayError> {
    let session = session(task)?;
    if let Some(original) = &session.local_source {
        let source = crate::server::access::login_source::Source::capture(headers)
            .ok_or_else(|| unavailable_because("check_source.capture_missing", "当前请求缺少有效面板会话"))?;
        if !original.same(&source) {
            return Err(unavailable_because("check_source.source_mismatch", "面板会话与发起登录时不一致"));
        }
        if !original.is_current() {
            return Err(unavailable_because("check_source.source_revoked", "原面板会话已失效或过期"));
        }
    }
    Ok(())
}

pub(crate) fn interrupt(task: &LoginTaskHandle) {
    let session = task.context.as_ref().and_then(|context|
        context.managed.lock().ok().and_then(|guard| guard.clone()));
    if let Some(session) = session { session.close(); }
}

/// 调用方已持任务锁；原本机会话→Session短门内只消费保存入场，不把门带入数据库。
pub(super) fn admit_persist(task: &LoginTaskHandle, snapshot: &mut LoginTaskState) -> Result<(), GatewayError> {
    if !snapshot.managed { return Ok(()); }
    let session = task.context.as_ref().ok_or_else(unavailable)?.managed.lock()
        .map_err(|_| unavailable())?.clone().ok_or_else(unavailable)?;
    let mut admit = || {
        let state = session
            .state
            .try_lock()
            .map_err(|_| unavailable_because("admit_persist.state_busy", "托管会话状态锁正忙"))?;
        if !session.valid() || snapshot.done || snapshot.canceled || snapshot.provider != session.provider
            || snapshot.state.as_deref() != Some(session.flow.as_str()) || snapshot.method_index != Some(session.method_index)
            || state.active.is_none() || state.runtime.as_ref().is_none_or(|runtime| runtime.stopped.is_cancelled() || !(runtime.alive)())
            || state.step.as_ref().is_none_or(|step| step.status != "processing" || state.callback_step.as_deref() != Some(step.id.as_str()))
            || kiro::applies(&session.provider, session.method_index) && !kiro::persistable(&session, &state)
            || trae::applies(&session.provider, session.method_index) && !trae::persistable(&state)
            || snapshot.persistence != super::persistence::SaveState::NotEntered {
            return Err(unavailable_because("admit_persist.state_guard", "落库准入守卫校验未通过"));
        }
        snapshot.persistence = super::persistence::SaveState::Unconfirmed;
        Ok(())
    };
    if let Some(source) = &session.local_source {
        source
            .with_current(admit)
            .ok_or_else(|| unavailable_because("admit_persist.source_revoked", "原面板会话已失效"))?
    } else { admit() }
}

pub(crate) fn snapshot(task: &LoginTaskHandle) -> Result<Value, GatewayError> {
    let session = session(task)?;
    let state = session.state.lock().map_err(|_| unavailable())?;
    if !session.valid() { return Err(unavailable()); }
    let runtime = state.runtime.as_ref().ok_or_else(unavailable)?;
    if runtime.stopped.is_cancelled() || !(runtime.alive)() { return Err(unavailable()); }
    Ok(state.step.as_ref().map(|step| step.public(&session)).unwrap_or(Value::Null))
}

/// 只在本地登记，返回后才在后台读取上游配置；不能等验证码或等授权地址。
pub(crate) fn start(state: &ServerState, adapter: Arc<dyn ProviderAdapter>, method_index: u64,
    mut options: Value, proxy: Option<LoginProxySelection>, local_source: Option<crate::server::access::login_source::Source>,
) -> Result<Value, GatewayError> {
    if trae::applies(adapter.provider_id(), method_index) && local_source.as_ref().is_none_or(|source| !source.is_current()) {
        return Err(GatewayError::with_status(403, "Trae 网页登录需要有效的面板管理会话，请登录面板后重新发起"));
    }
    // 托管登录的代理覆盖标记已由 Call::params 放在外层信封，不在 payload 中重复传递，兼容严格校验 payload 字段的旧版插件。
    if let Some(fields) = options.as_object_mut() {
        fields.remove("proxy_override");
    }
    let adapter = adapter.managed_login_owner().ok_or_else(unavailable)?;
    static LIMIT: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let reservation = LIMIT.get_or_init(|| Arc::new(Semaphore::new(64))).clone().try_acquire_owned()
        .map_err(|_| GatewayError::with_status(429, "待完成的登录较多，请先完成或取消其他登录"))?;
    let flow = format!("managed_{}", nonce()?);
    let now = logging::now_ms();
    let task = state.login().new_handle_for_adapter("", adapter.clone(), proxy);
    let browser_mode = if options["mode"] == "embedded" { "embedded" } else { "external" };
    let session = Arc::new(Session { flow: flow.clone(), provider: adapter.provider_id().into(), method_index, browser_mode,
        expires_at: now + LOGIN_TIMEOUT_MS as i64, deadline: tokio::time::Instant::now() + Duration::from_millis(LOGIN_TIMEOUT_MS),
        cancel: CancellationToken::new(), local_source, state: Mutex::new(State { step: Some(Step::preparing(nonce()?)),
            active: None, callback_step: None, transitions: 0, runtime: None, leases: Default::default(),
            catpaw: Default::default(), kiro: Default::default(), trae: Default::default() }),
            kiro_completed: Mutex::new(None), submit_in_flight: AtomicBool::new(false), _reservation: reservation });
    *task.context.as_ref().ok_or_else(unavailable)?.managed.lock().map_err(|_| unavailable())? = Some(session.clone());
    task.update(|snapshot| {
        snapshot.state = Some(flow.clone());
        snapshot.method_index = Some(method_index);
        snapshot.managed = true;
        snapshot.validates_callback = true;
        snapshot.polling = true;
    });
    let call = Call::start(&task, options)?;
    adapter.prepare_managed_login(&call)?;
    let runtime = session.state.lock().map_err(|_| unavailable())?.runtime.clone().ok_or_else(unavailable)?;
    monitor(&task, &session, runtime)?;
    state.login().tasks().register(&flow, task.clone());
    crate::spawn_task(async move {
        {
            let _operation = task.operation.lock().await;
            if let Err(error) = invoke(&task, &call).await {
                fail(&task, &error.message);
                task.cancel_provider_flow_locked(call.flow()).await;
                return;
            }
        }
        drop(call);
        poll(task).await;
    });
    Ok(json!({ "state": flow, "flow": flow, "provider": session.provider, "methodIndex": method_index,
        "managedLogin": true, "authUrl": "", "url": "", "browserMode": "none", "manualCallback": false,
        "callbackInput": "url", "pollIntervalMs": 1500, "timeoutMs": LOGIN_TIMEOUT_MS, "remainingMs": LOGIN_TIMEOUT_MS }))
}

fn monitor(task: &LoginTaskHandle, session: &Arc<Session>, runtime: Arc<RuntimeBinding>) -> Result<(), GatewayError> {
    let weak = WeakTask::new(task)?;
    let session = Arc::downgrade(session);
    crate::spawn_task(async move {
        loop {
            let Some(session) = session.upgrade() else { return; };
            let revoked = session.local_source.as_ref().map(|source| source.revocation());
            let revocation = async { match revoked { Some(token) => token.cancelled().await, None => std::future::pending().await } };
            let trigger: &'static str;
            tokio::select! {
                biased;
                _ = session.cancel.cancelled() => return,
                _ = revocation => { trigger = "monitor.local_source_revoked"; },
                _ = runtime.stopped.cancelled() => { trigger = "monitor.runtime_stopped"; },
                _ = tokio::time::sleep_until(session.deadline) => { trigger = "monitor.deadline_expired"; },
                _ = tokio::time::sleep(Duration::from_millis(250)) => {
                    if let Some(source) = &session.local_source { source.refresh_revocation(); }
                    if session.valid() && (runtime.alive)() { continue; }
                    trigger = if !session.valid() { "monitor.session_invalid" } else { "monitor.runtime_not_alive" };
                }
            }
            let Some(task) = weak.upgrade() else { session.close(); return; };
            let message = if session.valid() { "登录插件已停用或切换，请重新发起" } else { "托管登录已过期，请重新发起" };
            logging::log(
                "[Login][Managed]",
                &format!(
                    "托管登录监控终止任务: provider={} flow={} trigger={} message={}",
                    session.provider, session.flow, trigger, message
                ),
            );
            // 先撤销输入与监听器，再等待长网络操作的串行锁。
            fail(&task, message);
            let _operation = task.operation.lock().await;
            task.cancel_provider_flow_locked(&session.flow).await;
            return;
        }
    });
    Ok(())
}

fn fail(task: &LoginTaskHandle, message: &str) {
    super::fail_plugin_login(task, message);
    interrupt(task);
}

struct InvocationGuard { task: LoginTaskHandle, completed: bool }
impl Drop for InvocationGuard {
    fn drop(&mut self) {
        if !self.completed { fail(&self.task, "登录步骤被中断，未自动重放验证或授权码；请重新发起"); }
    }
}

async fn invoke(task: &LoginTaskHandle, call: &Call) -> Result<Value, GatewayError> {
    let mut guard = InvocationGuard { task: task.clone(), completed: false };
    let outcome = invoke_inner(task, call).await;
    let outcome = match outcome {
        Ok(value) => Ok(value),
        Err(error) => {
            // 超时失效与后台 poll 竞态时统一归为「托管登录已过期」；
            // 真实的换码/身份校验错误先写入任务失败再关会话，绝不被 InvocationGuard 覆盖。
            let resolved = if call.session.is_expired()
                && !matches!(
                    error.code.as_deref(),
                    Some("trae_oauth_code_exchange_stopped" | "trae_oauth_identity_unconfirmed")
                )
            {
                expired_error()
            } else {
                error
            };
            logging::log(
                "[Login][Managed]",
                &format!(
                    "托管登录调用失败: provider={} flow={} method={} status={} error={}",
                    call.provider(),
                    call.flow(),
                    call.method(),
                    resolved.status_code,
                    resolved.message
                ),
            );
            fail(task, &resolved.message);
            Err(resolved)
        }
    };
    call.finish();
    guard.completed = true;
    outcome
}

async fn invoke_inner(task: &LoginTaskHandle, call: &Call) -> Result<Value, GatewayError> {
    let adapter = task.adapter().ok_or_else(unavailable)?;
    call.validate_adapter(adapter.as_ref())?;
    catpaw::prepare_input(call).await?;
    let result = adapter.managed_login_action(call).await;
    // 先消费插件/宿主返回的真实错误，再校验会话；防止失败收尾关闭会话后被 call.validate 吞错。
    let result = match result {
        Ok(value) => value,
        Err(error) => return Err(error),
    };
    if call.session.is_expired() {
        return Err(expired_error());
    }
    call.validate(adapter.provider_id())?;
    if !call.consumed_input() {
        return Err(GatewayError::with_status(502, "插件未消费当前可信登录材料，不能确认接受"));
    }
    if call.is_start() {
        if result["flow"].as_str() != Some(call.flow()) || !call.published() {
            return Err(GatewayError::with_status(502, "插件未发布有效的托管登录步骤"));
        }
    } else {
        let poll: agent2api_provider_protocol::LoginPoll = serde_json::from_value(result.clone())
            .map_err(|_| GatewayError::with_status(502, "插件返回的托管登录结果无效"))?;
        match poll {
            agent2api_provider_protocol::LoginPoll::Done { account } => {
                if call.is_captcha() || (!call.can_complete()? && !call.claim_poll_completion()?) {
                    return Err(GatewayError::with_status(502, "未完成当前可信验证或回调，不能直接作为账号登录成功"));
                }
                call.validate(adapter.provider_id())?;
                catpaw::validate_account(call, &account)?;
                call.validate_trae_account(&account)?;
                call.validate_kiro_account(&account)?;
                super::persist_plugin_login(task, adapter.as_ref(), &account)?.ok_or_else(unavailable)?;
                interrupt(task);
            }
            agent2api_provider_protocol::LoginPoll::Failed { message } => {
                return Err(GatewayError::with_status(400, message));
            }
            agent2api_provider_protocol::LoginPoll::Pending { hint } => {
                if trae::applies(call.provider(), call.method_index()) && call.is_callback() {
                    return Err(trae::stopped_error());
                }
                if catpaw::applies(call.provider(), call.method_index()) && call.is_callback() {
                    return Err(GatewayError::with_status(502, "CatPaw 本次可信登录输入未直接完成归一化，未缓存或重放凭据"));
                }
                if call.kiro_needs_next()? && !call.published_browser()? {
                    return Err(GatewayError::with_status(502, "Kiro 门户选择尚未推进并发布固定 AWS 授权步骤，未重放旧回调"));
                }
                if call.is_captcha() && !call.published_browser()? {
                    return Err(GatewayError::with_status(502, "验证尚未换得获准的授权页面，请重新发起"));
                }
                super::set_plugin_login_hint(task, hint.as_deref());
            }
        }
    }
    Ok(result)
}

async fn poll(task: LoginTaskHandle) {
    loop {
        let Ok(session) = session(&task) else { return; };
        let interval = if catpaw::applies(&session.provider, session.method_index) { 1000 } else { 1500 };
        tokio::select! {
            biased;
            _ = session.cancel.cancelled() => return,
            _ = tokio::time::sleep_until(session.deadline) => {
                fail(&task, "托管登录已过期，请重新发起");
                return;
            },
            _ = tokio::time::sleep(Duration::from_millis(interval)) => {}
        }
        // 用户正在提交当前步骤时跳过本拍轮询，避免与用户提交争抢 operation 锁。
        if session.submit_in_flight.load(Ordering::Acquire) {
            continue;
        }
        let _operation = task.operation.lock().await;
        if session.submit_in_flight.load(Ordering::Acquire) {
            continue;
        }
        if task.snapshot().done || task.snapshot().canceled { return; }
        let result = if catpaw::applies(&session.provider, session.method_index) {
            poll_catpaw(&task).await
        } else {
            match Call::poll(&task) {
                Ok(call) => invoke(&task, &call).await.map(|_| ()),
                Err(error) => Err(error),
            }
        };
        if let Err(error) = result {
            let message = if session.is_expired() { "托管登录已过期，请重新发起" } else { &error.message };
            fail(&task, message);
        }
        if task.snapshot().done || task.snapshot().canceled {
            task.cancel_provider_flow_locked(&session.flow).await;
            return;
        }
    }
}

/// 仅原poll持有operation时进入；拿到token就在同一个Call中晋升，不递归取得操作锁。
async fn poll_catpaw(task: &LoginTaskHandle) -> Result<(), GatewayError> {
    let mut call = Call::poll(task)?;
    let mut guard = InvocationGuard { task: task.clone(), completed: false };
    let result = match catpaw::poll(&mut call).await {
        Ok(true) => invoke(task, &call).await.map(|_| ()),
        Ok(false) => { call.finish(); Ok(()) }
        Err(error) => { call.finish(); Err(error) }
    };
    guard.completed = true;
    result
}

struct SubmitGuard(Arc<Session>);
impl Drop for SubmitGuard {
    fn drop(&mut self) {
        self.0.submit_in_flight.store(false, Ordering::Release);
    }
}

/// 用户交互提交入口：用独立原子门拒绝并发重复提交，同时等待后台短时 poll 释放 operation 锁，
/// 避免每 1.5s 一次的周期轮询导致真实提交误报 409。
pub(crate) async fn submit_with_lock(task: &LoginTaskHandle, value: Value) -> Result<Value, GatewayError> {
    let current = session(task)?;
    current
        .submit_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| GatewayError::with_status(409, "当前登录步骤正在处理，请等待完成，不要重复提交"))?;
    let _submit_guard = SubmitGuard(current.clone());
    {
        let state = current.state.lock().map_err(|_| unavailable())?;
        if state.step.as_ref().is_none_or(|step| step.status != "ready") {
            return Err(GatewayError::with_status(409, "当前登录步骤正在处理，请等待完成，不要重复提交"));
        }
    }
    let _operation = tokio::select! {
        biased;
        _ = current.cancel.cancelled() => {
            return Err(if current.is_expired() { expired_error() } else { unavailable() });
        }
        _ = tokio::time::sleep_until(current.deadline) => return Err(expired_error()),
        operation = task.operation.lock() => operation,
    };
    submit(task, value).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    state: String,
    interaction: String,
    inputs: Value,
    captcha: Value,
}

/// 调用方必须持有 task.operation；只校验一次、消费一次，不把请求失败当成可重放。
pub(crate) async fn submit(task: &LoginTaskHandle, value: Value) -> Result<Value, GatewayError> {
    let input: Input = serde_json::from_value(value).map_err(|_| GatewayError::bad_request("托管登录输入字段无效"))?;
    let current = session(task)?;
    if input.state != current.flow { return Err(unavailable()); }
    let call = if trae::applies(&current.provider, current.method_index) {
        {
            let state = current.state.lock().map_err(|_| unavailable())?;
            state.step.as_ref().ok_or_else(unavailable)?.check(&input)?;
        }
        let raw = input.inputs["callbackUrl"].as_str().ok_or_else(unavailable)?;
        let queued = match trae::manual_callback(task, &input.interaction, raw) {
            Ok(queued) => queued,
            Err(error) if error.status_code == 400 => {
                return Ok(json!({
                    "accepted": false,
                    "retryable": true,
                    "hint": super::login_text(&error.message),
                }));
            }
            Err(error) => return Err(error),
        };
        match Call::trae_callback(task, queued) {
            Ok(call) => call,
            Err(error) => {
                fail(task, &error.message);
                task.cancel_provider_flow_locked(&input.state).await;
                return Err(error);
            }
        }
    } else { Call::submit(task, &input)? };
    let captcha = call.is_captcha();
    let result = invoke(task, &call).await;
    if let Err(error) = result {
        fail(task, &error.message);
        task.cancel_provider_flow_locked(&input.state).await;
        return Err(error);
    }
    if task.snapshot().done {
        task.cancel_provider_flow_locked(&input.state).await;
        return Ok(json!({ "accepted": true, "interaction": null }));
    }
    let interaction = snapshot(task)?;
    if captcha { Ok(json!({ "accepted": true, "captchaResult": true, "bizResult": true, "interaction": interaction })) }
    else { Ok(json!({ "accepted": true, "interaction": interaction })) }
}

async fn receive_callback(task: LoginTaskHandle, lease: &str, raw: &str) -> Result<(), GatewayError> {
    let session = session(&task)?;
    let _operation = tokio::select! {
        biased;
        _ = session.cancel.cancelled() => return Err(unavailable()),
        operation = task.operation.lock() => operation,
    };
    let call = Call::callback(&task, lease, raw)?;
    let result = invoke(&task, &call).await;
    if let Err(error) = &result { fail(&task, &error.message); }
    if task.snapshot().done || task.snapshot().canceled {
        task.cancel_provider_flow_locked(call.flow()).await;
    }
    result.map(|_| ())
}

pub(super) async fn receive_post_callback(
    task: LoginTaskHandle,
    lease: &str,
    fields: std::collections::BTreeMap<String, String>,
) -> Result<(), GatewayError> {
    let session = session(&task)?;
    let _operation = tokio::select! {
        biased;
        _ = session.cancel.cancelled() => return Err(unavailable()),
        operation = task.operation.lock() => operation,
    };
    let call = Call::callback_post(&task, lease, fields)?;
    let result = invoke(&task, &call).await;
    if let Err(error) = &result { fail(&task, &error.message); }
    if task.snapshot().done || task.snapshot().canceled {
        task.cancel_provider_flow_locked(call.flow()).await;
    }
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::account_store::AccountStore;
    use crate::server::core::login::LoginService;
    use crate::server::core::providers::adapter::{ChatRequestPlan, ModelRefreshOutcome, UpstreamErrorClass};
    use crate::server::core::providers::ProviderKind;

    struct FakeManagedAdapter {
        close_before_err: bool,
        err: Option<GatewayError>,
    }

    impl ProviderAdapter for FakeManagedAdapter {
        fn kind(&self) -> ProviderKind { ProviderKind::WorkBuddy }
        fn provider_id(&self) -> &'static str { "trae" }
        fn list_models(&self) -> Vec<Value> { Vec::new() }
        fn build_chat_request(&self, _: &Value, _: &Value, _: &axum::http::HeaderMap)
            -> Result<ChatRequestPlan, GatewayError> { Err(GatewayError::new("unused")) }
        fn ensure_access_token<'a>(&'a self, _: &'a AccountStore, _: &'a str)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            Box::pin(async { Err(GatewayError::new("unused")) })
        }
        fn refresh_models<'a>(&'a self, _: &'a AccountStore, _: &'a str, _: bool)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = ModelRefreshOutcome> + Send + 'a>> {
            Box::pin(async { ModelRefreshOutcome::unchanged() })
        }
        fn classify_error(&self, status: u16, _: &Value) -> UpstreamErrorClass {
            UpstreamErrorClass::Fatal { status, message: "err".into(), upstream_code: None }
        }
        fn managed_login_action<'a>(&'a self, call: &'a Call)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
            let close = self.close_before_err;
            let err = self.err.clone();
            Box::pin(async move {
                if close { call.session.close(); }
                match err {
                    Some(error) => Err(error),
                    None => Ok(json!({ "state": "pending" })),
                }
            })
        }
    }

    fn setup_managed_task(
        adapter: Arc<dyn ProviderAdapter>,
        ttl_ms: i64,
        ready: bool,
    ) -> (LoginService, LoginTaskHandle, Arc<Session>, String, String) {
        let login = LoginService::new(AccountStore::with_db(None));
        let task = login.new_handle_for_adapter("", adapter, None);
        let flow = format!("managed_{}", nonce().unwrap());
        let step_id = nonce().unwrap();
        let now = logging::now_ms();
        let deadline = if ttl_ms >= 0 {
            tokio::time::Instant::now() + Duration::from_millis(ttl_ms as u64)
        } else {
            tokio::time::Instant::now() - Duration::from_millis((-ttl_ms) as u64)
        };
        let mut step = Step::preparing(step_id.clone());
        if ready { step.status = "ready"; }
        let permit = Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap();
        let session = Arc::new(Session {
            flow: flow.clone(),
            provider: "trae".into(),
            method_index: 0,
            browser_mode: "external",
            expires_at: now + ttl_ms,
            deadline,
            cancel: CancellationToken::new(),
            local_source: None,
            state: Mutex::new(State {
                step: Some(step),
                active: None,
                callback_step: None,
                transitions: 0,
                runtime: Some(Arc::new(RuntimeBinding {
                    identity: 1,
                    generation: 1,
                    stopped: CancellationToken::new(),
                    alive: Arc::new(|| true),
                    cleanup: Arc::new(|| {}),
                })),
                leases: Default::default(),
                catpaw: Default::default(),
                kiro: Default::default(),
                trae: Default::default(),
            }),
            kiro_completed: Mutex::new(None),
            submit_in_flight: AtomicBool::new(false),
            _reservation: permit,
        });
        *task.context.as_ref().unwrap().managed.lock().unwrap() = Some(session.clone());
        task.update(|snapshot| {
            snapshot.state = Some(flow.clone());
            snapshot.method_index = Some(0);
            snapshot.managed = true;
        });
        login.tasks().register(&flow, task.clone());
        (login, task, session, flow, step_id)
    }

    #[tokio::test]
    async fn invoke_preserves_trae_exchange_error_even_after_session_close() {
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(FakeManagedAdapter {
            close_before_err: true,
            err: Some(trae::stopped_error_with_detail("HTTP 403，业务码 1001")),
        });
        let (_login, task, _session, _flow, _step_id) = setup_managed_task(adapter, 60_000, true);
        let call = Call::poll(&task).unwrap();
        let err = invoke(&task, &call).await.err().expect("invoke should return exchange error");
        assert_eq!(err.code.as_deref(), Some("trae_oauth_code_exchange_stopped"));
        let recorded = task.snapshot().error.unwrap_or_default();
        assert!(recorded.contains("HTTP 403，业务码 1001"), "unexpected error: {recorded}");
        assert!(!recorded.contains("登录步骤被中断"), "InvocationGuard must not overwrite real error: {recorded}");
    }

    #[tokio::test]
    async fn invoke_maps_expired_poll_race_to_expired_message() {
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(FakeManagedAdapter {
            close_before_err: false,
            err: Some(unavailable()),
        });
        let (_login, task, session, _flow, _step_id) = setup_managed_task(adapter, 50, true);
        let call = Call::poll(&task).unwrap();
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(session.is_expired());
        let err = invoke(&task, &call).await.err().expect("expired invoke should fail");
        assert_eq!(err.message, "托管登录已过期，请重新发起");
        assert_eq!(task.snapshot().error.as_deref(), Some("托管登录已过期，请重新发起"));
    }

    #[tokio::test]
    async fn submit_with_lock_waits_for_poll_and_rejects_concurrent_duplicate_submit() {
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(FakeManagedAdapter {
            close_before_err: false,
            err: None,
        });
        let (login, task, session, flow, step_id) = setup_managed_task(adapter, 60_000, true);

        // 模拟后台 1.5s poll 短暂持有 operation 锁
        let poll_guard = task.operation.clone().lock_owned().await;
        let payload = json!({
            "state": flow,
            "interaction": step_id,
            "inputs": { "callbackUrl": "http://127.0.0.1:45803/authorize?code=test" },
            "captcha": null,
        });
        let first_task = task.clone();
        let first_payload = payload.clone();
        let first = tokio::spawn(async move { submit_with_lock(&first_task, first_payload).await });
        // 等待第一个 submit 进入 submit_in_flight 门并在等待 operation 锁
        for _ in 0..50 {
            if session.submit_in_flight.load(Ordering::Acquire) { break; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(session.submit_in_flight.load(Ordering::Acquire));

        // 第二个并发用户提交必须立即返回 409 防重入
        let second = submit_with_lock(&task, payload).await.err().expect("duplicate submit must 409");
        assert_eq!(second.status_code, 409);
        assert!(second.message.contains("不要重复提交"));

        // 释放后台 poll 锁后，第一个提交不会误报 409（而是进入步骤校验返回 400）
        drop(poll_guard);
        let first_err = first.await.unwrap().err().expect("no browser on mock step returns 400");
        assert_eq!(first_err.status_code, 400);
        assert!(!session.submit_in_flight.load(Ordering::Acquire));

        // 同时验证旧回调入口的指引文案已包含新入口路径
        let legacy = login
            .submit_login_callback(&flow, "http://127.0.0.1:45803/authorize?code=test")
            .await
            .err()
            .expect("legacy callback must reject managed task");
        assert_eq!(legacy.status_code, 400);
        assert!(legacy.message.contains("POST /api/session/login/interaction"));
    }

    fn demo_wasm_options(managed_login: Value) -> crate::server::core::plugin_host::wasm::manifest::Options {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("demo.wasm"), b"wasm").expect("write wasm");
        let pack: agent2api_provider_protocol::PackManifest = serde_json::from_value(json!({
            "id": "demo-pack",
            "name": "Demo",
            "version": "0.1.0",
            "protocol": 1,
            "providers": [{ "id": "demo", "label": "Demo" }],
            "entry": { "wasm32-unknown-unknown": "demo.wasm" }
        }))
        .expect("pack");
        let wasm_bytes = serde_json::to_vec(&json!({
            "abi": 1,
            "requires": ["login.forms.v1", "state.v1", "login.managed.v1", "login.loopback.v1"],
            "origins": ["https://auth.example.com"],
            "managed_login": managed_login
        }))
        .expect("wasm bytes");
        crate::server::core::plugin_host::wasm::manifest::read_bytes(dir.path(), &pack, &wasm_bytes)
            .expect("valid wasm options")
    }

    struct DemoAdapter(&'static str);
    impl ProviderAdapter for DemoAdapter {
        fn kind(&self) -> ProviderKind { ProviderKind::WorkBuddy }
        fn provider_id(&self) -> &'static str { self.0 }
        fn list_models(&self) -> Vec<Value> { Vec::new() }
        fn build_chat_request(&self, _: &Value, _: &Value, _: &axum::http::HeaderMap)
            -> Result<ChatRequestPlan, GatewayError> { Err(GatewayError::new("unused")) }
        fn ensure_access_token<'a>(&'a self, _: &'a AccountStore, _: &'a str)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            Box::pin(async { Err(GatewayError::new("unused")) })
        }
        fn refresh_models<'a>(&'a self, _: &'a AccountStore, _: &'a str, _: bool)
            -> std::pin::Pin<Box<dyn std::future::Future<Output = ModelRefreshOutcome> + Send + 'a>> {
            Box::pin(async { ModelRefreshOutcome::unchanged() })
        }
        fn classify_error(&self, status: u16, _: &Value) -> UpstreamErrorClass {
            UpstreamErrorClass::Fatal { status, message: "err".into(), upstream_code: None }
        }
    }

    fn setup_demo_task(provider: &'static str) -> (LoginService, LoginTaskHandle, Arc<Session>, String, String) {
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(DemoAdapter(provider));
        let (login, task, session, flow, step_id) = setup_managed_task(adapter, 60_000, false);
        let mut new_session = Session {
            flow: flow.clone(),
            provider: provider.into(),
            method_index: 0,
            browser_mode: "external",
            expires_at: session.expires_at,
            deadline: session.deadline,
            cancel: CancellationToken::new(),
            local_source: None,
            state: Mutex::new(State {
                step: Some(Step::preparing(step_id.clone())),
                active: None,
                callback_step: None,
                transitions: 0,
                runtime: Some(Arc::new(RuntimeBinding {
                    identity: 1,
                    generation: 1,
                    stopped: CancellationToken::new(),
                    alive: Arc::new(|| true),
                    cleanup: Arc::new(|| {}),
                })),
                leases: Default::default(),
                catpaw: Default::default(),
                kiro: Default::default(),
                trae: Default::default(),
            }),
            kiro_completed: Mutex::new(None),
            submit_in_flight: AtomicBool::new(false),
            _reservation: Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap(),
        };
        let _ = &mut new_session;
        let session = Arc::new(new_session);
        *task.context.as_ref().unwrap().managed.lock().unwrap() = Some(session.clone());
        task.update(|snapshot| { snapshot.provider = provider.into(); });
        (login, task, session, flow, step_id)
    }

    #[tokio::test]
    async fn stateless_and_chained_multistage_custom_loopback_callbacks_work() {
        let options = demo_wasm_options(json!({
            "methods": [0],
            "custom_loopback_profiles": [
                {
                    "id": "demo.stage1.v1",
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/stage1",
                    "ports": [0],
                    "authorization_origins": ["https://auth.example.com"],
                    "require_state": false,
                    "code_param": "ticket",
                    "redirect_in_query": false
                },
                {
                    "id": "demo.stage2.v1",
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/stage2",
                    "ports": [0],
                    "authorization_origins": ["https://auth.example.com"],
                    "state_param": "nonce",
                    "code_param": "auth_code",
                    "redirect_param": "callback"
                }
            ]
        }));
        let (_login, task, session, flow, step0) = setup_demo_task("demo");

        // Stage 1: Start -> open stateless loopback -> publish browser without redirect_uri/state
        let start_call = Call::start(&task, json!({})).unwrap();
        let lb1 = start_call.open_loopback(&json!({ "profile": "demo.stage1.v1", "expected": step0 }), &options).await.unwrap();
        let lease1 = lb1["leaseId"].as_str().unwrap().to_string();
        let uri1 = lb1["callbackUrl"].as_str().unwrap().to_string();
        let step1 = start_call.publish(&json!({
            "expected": step0, "title": "Stage 1", "message": "Open stage 1", "captcha": null,
            "browser": { "url": "https://auth.example.com/start", "leaseId": lease1, "browserMode": "external", "manualCallback": true, "callbackInput": "url" }
        }), &options).unwrap();
        let step1_id = step1["id"].as_str().unwrap().to_string();
        start_call.finish();

        // Manual submit of stateless callback URL with custom code_param "ticket"
        let cb_url1 = format!("{uri1}?ticket=tkt_123");
        let cb_call = Call::submit(&task, &Input {
            state: flow.clone(), interaction: step1_id.clone(),
            inputs: json!({ "callbackUrl": cb_url1 }), captcha: Value::Null,
        }).unwrap();
        let material1 = cb_call.take_input().unwrap();
        assert_eq!(material1["url"], json!(cb_url1));

        // Chain Stage 2 inside Stage 1's Callback call!
        let lb2 = cb_call.open_loopback(&json!({ "profile": "demo.stage2.v1", "expected": step1_id }), &options).await.unwrap();
        let lease2 = lb2["leaseId"].as_str().unwrap().to_string();
        let uri2 = lb2["callbackUrl"].as_str().unwrap().to_string();
        let encoded_cb2 = url::form_urlencoded::byte_serialize(uri2.as_bytes()).collect::<String>();
        let auth2 = format!("https://auth.example.com/step2?callback={encoded_cb2}&nonce=xyz999");
        let step2 = cb_call.publish(&json!({
            "expected": step1_id, "title": "Stage 2", "message": "Open stage 2", "captcha": null,
            "browser": { "url": auth2, "leaseId": lease2, "browserMode": "external", "manualCallback": true, "callbackInput": "url" }
        }), &options).unwrap();
        let step2_id = step2["id"].as_str().unwrap().to_string();
        cb_call.finish();

        // Stage 2 callback with wrong nonce must fail; right nonce + auth_code must succeed
        let bad = Call::submit(&task, &Input {
            state: flow.clone(), interaction: step2_id.clone(),
            inputs: json!({ "callbackUrl": format!("{uri2}?nonce=wrong&auth_code=ok") }), captcha: Value::Null,
        });
        assert!(bad.is_err());
        let good = Call::submit(&task, &Input {
            state: flow, interaction: step2_id,
            inputs: json!({ "callbackUrl": format!("{uri2}?nonce=xyz999&auth_code=final_code") }), captcha: Value::Null,
        }).unwrap();
        assert!(good.can_complete().unwrap());
        good.finish();
        session.close();
    }

    #[tokio::test]
    async fn post_form_loopback_cors_and_poll_completion_work() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let options = demo_wasm_options(json!({
            "methods": [0],
            "custom_loopback_profiles": [{
                "id": "demo.post.v1",
                "method": 0,
                "host": "127.0.0.1",
                "path": "/post-cb",
                "ports": [0],
                "authorization_origins": ["https://auth.example.com"],
                "callback_method": "post_form",
                "state_param": "s",
                "code_param": "tok",
                "redirect_in_query": false,
                "allow_poll_completion": true
            }]
        }));
        let (_login, task, session, _flow, step0) = setup_demo_task("demo");

        let start_call = Call::start(&task, json!({})).unwrap();
        let lb = start_call.open_loopback(&json!({ "profile": "demo.post.v1", "expected": step0 }), &options).await.unwrap();
        let lease_id = lb["leaseId"].as_str().unwrap().to_string();
        let uri = lb["callbackUrl"].as_str().unwrap().to_string();
        // post_form must reject manualCallback: true
        assert!(start_call.publish(&json!({
            "expected": step0, "title": "Post", "message": "Post login", "captcha": null,
            "browser": { "url": "https://auth.example.com/login?s=st_1", "leaseId": lease_id, "browserMode": "external", "manualCallback": true, "callbackInput": "url" }
        }), &options).is_err());
        let _step1 = start_call.publish(&json!({
            "expected": step0, "title": "Post", "message": "Post login", "captcha": null,
            "browser": { "url": "https://auth.example.com/login?s=st_1", "leaseId": lease_id, "browserMode": "external", "manualCallback": false, "callbackInput": "url" }
        }), &options).unwrap();
        start_call.finish();

        // Send OPTIONS preflight from approved Origin -> expect 204 + Access-Control-Allow-Origin
        let parsed = url::Url::parse(&uri).unwrap();
        let addr = format!("127.0.0.1:{}", parsed.port().unwrap());
        let mut conn = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let preflight = format!(
            "OPTIONS /post-cb HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://auth.example.com\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Private-Network: true\r\n\r\n"
        );
        conn.write_all(preflight.as_bytes()).await.unwrap();
        let mut reply = String::new();
        conn.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 204 No Content"), "unexpected preflight: {reply}");
        assert!(reply.contains("Access-Control-Allow-Origin: https://auth.example.com"));
        assert!(reply.contains("Access-Control-Allow-Private-Network: true"));

        // Send OPTIONS from evil Origin -> expect 400 without ACAO
        let mut evil = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let bad_preflight = format!(
            "OPTIONS /post-cb HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example.net\r\nAccess-Control-Request-Method: POST\r\n\r\n"
        );
        evil.write_all(bad_preflight.as_bytes()).await.unwrap();
        let mut bad_reply = String::new();
        evil.read_to_string(&mut bad_reply).await.unwrap();
        assert!(bad_reply.starts_with("HTTP/1.1 400 Bad Request"));
        assert!(!bad_reply.contains("Access-Control-Allow-Origin"));

        // Poll completion should atomically claim and consume the lease when allow_poll_completion == true
        let poll_call = Call::poll(&task).unwrap();
        assert!(poll_call.claim_poll_completion().unwrap());
        assert!(poll_call.can_complete().unwrap());
        poll_call.finish();
        session.close();
    }
}
