use std::sync::{atomic::Ordering, Arc};

use super::super::{context::Context, runtime::Runtime};
use super::{current, unavailable_because, Active};
use crate::server::core::login::managed::{Call, TraeCallSource};
use crate::server::core::plugin_host::{activity::UsageLease, Host};
use crate::server::errors::GatewayError;

pub(crate) struct TraeExecution {
    original: TraeCallSource,
    host: Arc<Host>,
    runtime: Arc<Runtime>,
    generation: u64,
    _active: Active,
    _usage: Arc<UsageLease>,
}

fn context_runtime(
    context: &Context,
    call: &Call,
) -> Result<(Arc<Host>, Arc<Runtime>, u64), GatewayError> {
    call.validate("trae")?;
    if context.shared.options.provider != "trae" {
        return Err(unavailable_because("trae_ctx.provider_mismatch", "插件上下文 provider 不匹配"));
    }
    if call.method_index() != 0 {
        return Err(unavailable_because("trae_ctx.method_mismatch", "托管登录方式编号不匹配"));
    }
    if context.flow != call.flow()
        || context
            .managed
            .as_ref()
            .is_none_or(|original| original.flow() != call.flow())
    {
        return Err(unavailable_because("trae_ctx.flow_mismatch", "托管登录流程标识不一致"));
    }
    let host = super::super::super::host_for_provider("trae")
        .ok_or_else(|| unavailable_because("trae_ctx.host_missing", "未找到 Trae 插件宿主"))?;
    let (runtime, generation) = {
        let _lifecycle = host
            .lifecycle
            .lock()
            .map_err(|_| unavailable_because("trae_ctx.lifecycle_poisoned", "插件宿主生命周期锁异常"))?;
        let slot = host
            .embedded
            .runtime
            .try_read()
            .map_err(|_| unavailable_because("trae_ctx.runtime_write_locked", "插件运行体正在切换"))?;
        let runtime = slot
            .as_ref()
            .ok_or_else(|| unavailable_because("trae_ctx.runtime_missing", "插件运行体尚未就绪"))?;
        let generation = host.generation.load(Ordering::Acquire);
        if !current(&host, "trae", generation) {
            return Err(unavailable_because("trae_ctx.host_not_current", "插件宿主已停用、切换或换代"));
        }
        if super::super::super::runtime::admission_closed() {
            return Err(unavailable_because("trae_ctx.admission_closed", "服务正在关闭，停止受理新请求"));
        }
        if !Arc::ptr_eq(&context.shared, &runtime.shared) {
            return Err(unavailable_because("trae_ctx.shared_mismatch", "插件上下文与当前运行体不一致"));
        }
        if runtime.shared.cancel.is_cancelled() {
            return Err(unavailable_because("trae_ctx.runtime_cancelled", "插件运行体已取消"));
        }
        if !runtime.shared.options.allows("login.managed.v1")
            || !runtime.shared.options.allows("login.loopback.v1")
        {
            return Err(unavailable_because("trae_ctx.permission_missing", "插件缺少托管登录或回环权限"));
        }
        if runtime
            .shared
            .options
            .manifest
            .managed_login
            .as_ref()
            .is_none_or(|declaration| !declaration.methods.contains(&0))
        {
            return Err(unavailable_because("trae_ctx.method_not_declared", "插件清单未声明 method 0 托管登录"));
        }
        (runtime.clone(), generation)
    };
    call.runtime_matches(Arc::as_ptr(&runtime.shared) as usize, generation)?;
    Ok((host, runtime, generation))
}

pub(in crate::server::core::plugin_host::wasm) fn validate_context(
    context: &Context,
    call: &Call,
) -> Result<(), GatewayError> {
    context_runtime(context, call).map(|_| ())
}

impl TraeExecution {
    pub(super) fn capture(context: &Context, call: &Call) -> Result<Arc<Self>, GatewayError> {
        let original = call.trae_call_source()?;
        if context
            .managed
            .as_ref()
            .is_none_or(|call| !original.matches(call))
        {
            return Err(unavailable_because("trae_exec.capture_source_mismatch", "原始托管调用来源不匹配"));
        }
        let (host, runtime, generation) = context_runtime(context, call)?;
        let usage = host
            .activity
            .acquire()
            .ok_or_else(|| unavailable_because("trae_exec.activity_retired", "插件宿主已进入回收状态"))?;
        {
            let _lifecycle = host
                .lifecycle
                .lock()
                .map_err(|_| unavailable_because("trae_exec.capture_lifecycle_poisoned", "插件宿主生命周期锁异常"))?;
            let slot = host
                .embedded
                .runtime
                .try_read()
                .map_err(|_| unavailable_because("trae_exec.capture_runtime_write_locked", "插件运行体正在切换"))?;
            if !current(&host, "trae", generation) {
                return Err(unavailable_because("trae_exec.capture_host_not_current", "插件宿主已停用、切换或换代"));
            }
            if super::super::super::runtime::admission_closed() {
                return Err(unavailable_because("trae_exec.capture_admission_closed", "服务正在关闭，停止受理新请求"));
            }
            if runtime.shared.cancel.is_cancelled() {
                return Err(unavailable_because("trae_exec.capture_runtime_cancelled", "插件运行体已取消"));
            }
            if !slot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &runtime))
            {
                return Err(unavailable_because("trae_exec.capture_runtime_replaced", "插件运行体已替换为新实例"));
            }
            host.embedded.active.fetch_add(1, Ordering::AcqRel);
        }
        let active = Active(host.clone());
        let execution = Arc::new(Self {
            original,
            host,
            runtime,
            generation,
            _active: active,
            _usage: usage,
        });
        execution.validate(call)?;
        Ok(execution)
    }

    pub(crate) fn validate(&self, call: &Call) -> Result<(), GatewayError> {
        if !self.original.matches(call) {
            return Err(unavailable_because("trae_exec.validate_source_mismatch", "托管调用来源与捕获记录不匹配"));
        }
        call.runtime_matches(self.identity(), self.generation)?;
        let _lifecycle = self
            .host
            .lifecycle
            .lock()
            .map_err(|_| unavailable_because("trae_exec.validate_lifecycle_poisoned", "插件宿主生命周期锁异常"))?;
        let slot = self
            .host
            .embedded
            .runtime
            .try_read()
            .map_err(|_| unavailable_because("trae_exec.validate_runtime_write_locked", "插件运行体正在切换"))?;
        if !current(&self.host, "trae", self.generation) {
            return Err(unavailable_because("trae_exec.validate_host_not_current", "插件宿主已停用、切换或换代"));
        }
        if super::super::super::runtime::admission_closed() {
            return Err(unavailable_because("trae_exec.validate_admission_closed", "服务正在关闭"));
        }
        if self.runtime.shared.cancel.is_cancelled() {
            return Err(unavailable_because("trae_exec.validate_runtime_cancelled", "插件运行体已取消"));
        }
        if !slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.runtime))
        {
            return Err(unavailable_because("trae_exec.validate_runtime_replaced", "插件运行体已替换为新实例"));
        }
        Ok(())
    }

    /// action只允许原本机会话→Host→Session短同步消费；不得等待、联网或递归来源核对。
    pub(crate) fn with_current<R>(
        &self,
        call: &Call,
        action: impl FnOnce() -> Result<R, GatewayError>,
    ) -> Result<R, GatewayError> {
        if !self.original.matches(call) {
            return Err(unavailable_because("trae_exec.with_current_source_mismatch", "托管调用来源不匹配"));
        }
        call.runtime_matches(self.identity(), self.generation)?;
        call.with_trae_login_source(|| {
            let _lifecycle = self
                .host
                .lifecycle
                .lock()
                .map_err(|_| unavailable_because("trae_exec.with_current_lifecycle_poisoned", "插件宿主生命周期锁异常"))?;
            let slot = self
                .host
                .embedded
                .runtime
                .try_read()
                .map_err(|_| unavailable_because("trae_exec.with_current_runtime_write_locked", "插件运行体正在切换"))?;
            if !current(&self.host, "trae", self.generation) {
                return Err(unavailable_because("trae_exec.with_current_host_not_current", "插件宿主已停用、切换或换代"));
            }
            if super::super::super::runtime::admission_closed() {
                return Err(unavailable_because("trae_exec.with_current_admission_closed", "服务正在关闭"));
            }
            if self.runtime.shared.cancel.is_cancelled() {
                return Err(unavailable_because("trae_exec.with_current_runtime_cancelled", "插件运行体已取消"));
            }
            if !slot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.runtime))
            {
                return Err(unavailable_because("trae_exec.with_current_runtime_replaced", "插件运行体已替换为新实例"));
            }
            action()
        })
    }

    pub(crate) fn host(&self) -> &Arc<Host> {
        &self.host
    }
    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.runtime.shared) as usize
    }
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}
