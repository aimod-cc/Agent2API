//! `RpcAdapter`：把 `ProviderAdapter` 的每个方法变成一次 RPC。
//!
//! ── 这一层为什么必须存在 ────────────────────────────────────
//! 上层（转发循环、目录聚合、账号 API）只认识
//! [`ProviderAdapter`](crate::server::core::providers::adapter::ProviderAdapter)。
//! 改成插件架构之后，那个 trait 的实现体不能是本进程的 Rust 代码，而必须
//! 是「把调用转发给子进程」。`RpcAdapter` 就是那个实现 —— 一个 provider
//! 一个实例，持有宿主的 `Arc` 与自己的 id。
//!
//! ── 能力位为什么是本地字段 ──────────────────────────────────
//! `supports_*` 这类方法在热路径上被反复调用（`sse_model_rewrite` 每一帧
//! 都要判）。它们必须在 `init` 时一次性取回并缓存在本地 —— 每次走 RPC
//! 会把流式转发变成「每帧一次往返」。这也是协议里把能力位放握手的原因。
//!
//! ── 哪些方法走 RPC、哪些不走 ────────────────────────────────
//! 走 RPC：所有需要 provider 知识且不在热路径上的（构造请求、分类、
//! 凭证、目录、余额、签到、账号规范化、登录）。
//! 不走 RPC：能力位（本地缓存）、`kind`（本地字段）。
//!
//! ── 热路径上的一个例外：`build_chat_request` ─────────────────
//! 它每个请求走一次 RPC。这是可接受的：一次 RPC 的往返在本机管道上约
//! 几十微秒，而上游请求本身是几百毫秒到几十秒。真正的热路径是 SSE 逐帧
//! 下发，那条路在 `conversation` 里由插件自己推、网关只读帧。

use std::sync::Arc;
use std::time::Duration;

use agent2api_provider_protocol as proto;
use axum::http::HeaderMap;
use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::providers::adapter::{
    ChatRequestPlan, ModelRefreshOutcome, ProviderAdapter, ReasoningPatch, RetryAdvice,
    RetryDecision, UpstreamErrorClass, UpstreamResponse,
};
use crate::server::core::providers::ProviderKind;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::ForwardOutcome;
use crate::server::errors::GatewayError;

use super::Host;
use super::wasm::conversation::ConversationOwner;
use super::errors::strict;

#[path = "rpc_images.rs"]
mod images;

#[path = "rpc_videos.rs"]
mod video_rpc;

/// 过滤插件返回的 `until`：若恰好是当前北京自然日的次日零点（`00:00:00`），
/// 说明平台按自然日重置而非真正的滚动冷却窗口，按普通每日签到处理以避免零点扎堆。
fn effective_rolling_until(now_ms: i64, raw_until: Option<i64>, is_wasm: bool) -> Option<i64> {
    let max_span_ms = if is_wasm { 366 } else { 7 } * 86_400_000;
    let until = raw_until.filter(|until| *until > now_ms && *until <= now_ms + max_span_ms)?;
    if crate::server::core::beijing::is_next_day_midnight(now_ms, until) {
        return None;
    }
    Some(until)
}

/// 归一化插件 `details.dailyCheckin`：若把次日北京时间零点标成了 `kind: "rolling"`，
/// 去掉 `kind`/`until` 使其回到普通自然日签到口径。
fn normalize_daily_checkin_state(now_ms: i64, state: &Value) -> Value {
    let mut normalized = state.clone();
    let Some(obj) = normalized.as_object_mut() else {
        return normalized;
    };
    let anchor_ms = obj.get("at").and_then(Value::as_i64).filter(|at| *at > 0).unwrap_or(now_ms);
    let is_midnight_rolling = obj.get("kind").and_then(Value::as_str) == Some("rolling")
        && obj.get("until").and_then(Value::as_i64)
            .is_some_and(|until| crate::server::core::beijing::is_next_day_midnight(anchor_ms, until));
    if is_midnight_rolling {
        obj.remove("kind");
        obj.remove("until");
    }
    normalized
}

#[cfg(test)]
#[path = "rpc_tests.rs"]
mod tests;

/// 一次 RPC 调用的超时。
///
/// ── 为什么不用一个统一值 ────────────────────────────────────
/// 控制面（能力位、目录、账号）应当快速失败；而 `refresh_models` 要真打
/// 上游、`login.poll` 要等用户操作，它们可能是几十秒。分档见各调用点。
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(120);

/// 宿主启动参数。
#[derive(Clone, Debug)]
pub struct HostOptions {
    /// 入口可执行文件。
    pub exe: std::path::PathBuf,
    /// 额外命令行参数。
    pub args: Vec<String>,
    /// 工作目录。
    pub cwd: Option<std::path::PathBuf>,
    /// 数据目录（插件可写自己的缓存）。
    pub data_dir: String,
    /// 网关版本。
    pub host_version: String,
    /// 目标三元组。
    pub target: String,
    /// 网关默认出口。
    pub proxy: String,
    /// 调试模式。
    pub debug_traffic: bool,
    /// 握手超时（插件可能要做一次性的模型目录同步）。
    pub init_timeout: Duration,
    /// 网关监听的 HTTP 端口（`0` = 未知）。
    ///
    /// ── 为什么由宿主告诉插件 ────────────────────────────────────
    /// 回调型网页登录的 `redirect_uri` 要指向网关自己的 loopback 地址，
    /// 而那是**宿主**才知道的事实（见 `HostEnv.loopback_port`）。
    pub loopback_port: u16,
    pub script: bool,
    pub wasm: Option<super::wasm::manifest::Options>,
    pub init_payload: Value,
    pub startup: Option<super::startup::Attempt>,
}

impl HostOptions {
    /// 最简构造。
    pub fn new(exe: impl Into<std::path::PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            args: Vec::new(),
            cwd: None,
            data_dir: String::new(),
            host_version: env!("CARGO_PKG_VERSION").to_string(),
            target: target_triple(),
            proxy: String::new(),
            debug_traffic: false,
            init_timeout: Duration::from_secs(60),
            loopback_port: 0,
            script: false,
            wasm: None,
            init_payload: Value::Null,
            startup: None,
        }
    }
}

/// 当前编译目标三元组（运行时拼，避免引入 `build.rs`）。
///
/// ── 为什么是完整的 Rust 三元组，而不是 `arch-os` ─────────────
/// 这个值有四个消费方，它们都必须用**同一个字符串**：
///   1. `HostEnv.target`（插件侧的运行环境）；
///   2. `pack.json` 的 `entry` 键查找；
///   3. 签名载荷里的 `target` 项（见 `proto::signing_payload`）；
///   4. 插件更新时拼资产名（`scripts/pack.mjs`（Agent2Providers 仓库） 产出的是
///      `agent2api-providers-<ver>-<三元组>.zip`）。
///
/// 早期这里返回 `x86_64-windows` 这种 `arch-os` 形态，靠 `entry_for_target`
/// 的「包含 arch 且包含 os」宽松匹配歪打正着能用 —— 但签名是**逐字比对**，
/// 宽松匹配救不了它（症状是「签名包装上去显示未签名」，不报错、很难查）。
/// 所以改成标准三元组，让四处逐字一致。
pub(super) fn target_triple() -> String {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        // Windows 的 GNU ABI 我们也发（CI 只出 msvc 包，但保留分支让将来可加）
        "windows" => format!("{arch}-pc-windows-msvc"),
        "macos" => format!("{arch}-apple-darwin"),
        // Linux / 其它一律按 gnu ABI：与 `pack.mjs` 的默认分支一致
        _ => format!("{arch}-unknown-linux-gnu"),
    }
}

/// 一个远程 provider。
///
/// ── 生命周期 ────────────────────────────────────────────────
/// 与宿主同寿（宿主重启后这些实例仍然有效 —— 它们只持有 `Arc<Host>` 与
/// id，方法调用时宿主会自行确保进程在跑）。
#[derive(Clone)]
pub struct RpcAdapter {
    /// 这个实例对应的 provider id（leak 成 `'static`，见 `provider_id()`）。
    id: &'static str,
    /// 展示名（握手带回，同上）。
    label: &'static str,
    /// provider id 对应的 `ProviderKind`（网关内部仍用它做若干穷举判断）。
    ///
    /// ── 为什么还留着 `ProviderKind` ─────────────────────────────
    /// 网关里有 370 处 `ProviderKind::` 引用（账号分派、签到清单、
    /// 模型规则种子……）。把它们全部改成字符串比较是 P6 的事；在那之前，
    /// 内置 provider 仍然有对应的枚举值，而**第三方新增的 provider 没有** ——
    /// 见 [`Self::kind`] 的说明。
    kind: ProviderKind,
    /// 宿主。
    host: Arc<Host>,
    /// 对外查询固定绑定一代宿主；切换期间延迟到新执行体就绪后再绑定。
    lease: Option<Arc<super::activity::UsageLease>>,
    binding: Option<Arc<tokio::sync::OnceCell<RpcAdapter>>>,
    /// 握手时取回的能力位（本地缓存）。
    capabilities: proto::Capabilities,
    /// 握手时取回的完整只读元数据（热更新切换期间仍供注册表读取，避免能力位断档）。
    provider_info: Arc<proto::ProviderInfo>,
    web_tool_emulation: bool,
    web_tool_fallback: Option<crate::server::core::upstream::web_tools::Profile>,
    image_generation: bool,
    account_user_agent: bool,
    sms_login: bool,
    stop_on_error: bool,
    image_editing: bool,
    video_generation: bool,
    image_models: Vec<Value>,
    web_search: Option<crate::server::core::providers::adapter::WebSearchCapability>,
    /// `finish_reason` 拒答集合（握手时取回）。
    ///
    /// ── 为什么存的是 `&'static [&'static str]` 而不是 `Box<[...]>` ──
    /// trait 的签名要求返回 `&'static [...]`。存 `Box<[...]>` 只能借出
    /// `&'a [...]`（跟着 `&self` 走），不满足 `'static`。所以整个切片也要
    /// leak：`Box::leak` 得到 `&'static mut [T]`，转成 `&'static [T]` 即可。
    /// 一个适配器只做一次，几十字节。
    refusal_finishes: &'static [&'static str],
    /// 正文里的配额耗尽标记（同上）。
    refusal_markers: &'static [&'static str],
}

impl RpcAdapter {
    pub fn new(
        id: String,
        kind: ProviderKind,
        host: Arc<Host>,
        info: proto::ProviderInfo,
    ) -> Self {
        let web_tool_fallback = info.default_models.iter()
            .find(|model| model["isDefault"] == true)
            .and_then(crate::server::core::upstream::web_tools::Profile::from_model)
            .or_else(|| info.default_models.iter()
                .find_map(crate::server::core::upstream::web_tools::Profile::from_model));
        Self {
            id: leak_str(id),
            label: leak_str(info.label.clone()),
            kind,
            account_user_agent: host.options.script || host.options.wasm.is_some(),
            sms_login: info.login_methods.iter().any(|method| matches!(method, proto::LoginMethod::Sms { .. })),
            stop_on_error: false,
            host,
            lease: None,
            binding: None,
            web_tool_emulation: web_tool_fallback.is_some(),
            web_tool_fallback,
            capabilities: info.capabilities.clone(),
            image_generation: false,
            image_editing: false,
            video_generation: false,
            image_models: info.default_models.iter()
                .filter(|model| crate::server::core::providers::images::model_is_image(model))
                .cloned().collect(),
            web_search: None,
            refusal_finishes: leak_slice(info.refusal_finishes.clone()),
            refusal_markers: leak_slice(info.refusal_markers.clone()),
            provider_info: Arc::new(info),
        }
    }

    pub(super) fn provider_info(&self) -> proto::ProviderInfo {
        (*self.metadata().provider_info).clone()
    }

    pub(super) fn supports_daily_activity(&self) -> bool {
        super::is_daily_activity_provider(&self.metadata().provider_info)
    }

    pub(super) fn configure_script_execution(&mut self, account_user_agent: bool, stop_on_error: bool) {
        if !self.host.options.script { return; }
        self.account_user_agent = account_user_agent;
        self.stop_on_error = stop_on_error;
    }

    pub(super) fn leased(&self) -> Option<Self> {
        let lease = self.host.activity.acquire()?;
        let mut adapter = self.clone();
        adapter.lease = Some(lease);
        Some(adapter)
    }

    pub(super) fn deferred(&self) -> Self {
        let mut adapter = self.clone();
        adapter.lease = None;
        adapter.binding = Some(Arc::new(tokio::sync::OnceCell::new()));
        adapter
    }

    async fn execution(&self) -> Result<&Self, GatewayError> {
        match &self.binding {
            Some(binding) => binding.get_or_try_init(|| async {
                super::registry::acquire(self.id).await?
                    .ok_or_else(|| super::activity::AvailabilityError::Unavailable.gateway())
            }).await,
            None => Ok(self),
        }
    }

    fn metadata(&self) -> &Self {
        self.binding.as_ref().and_then(|binding| binding.get()).unwrap_or(self)
    }

    pub(super) fn host(&self) -> &Arc<Host> { &self.host }

    pub(super) fn dynamic_login(&self) -> bool {
        self.host.options.wasm.is_some() || self.host.options.script
    }

    pub(super) async fn load_capabilities(&mut self) {
        let result = self.control(
            crate::server::core::providers::images::CAPABILITIES_METHOD,
            Value::Object(self.base()),
        ).await;
        let capabilities = result.unwrap_or(Value::Null);
        self.image_generation = capabilities.get("generation").and_then(Value::as_bool).unwrap_or(false)
            && self.host.options.wasm.as_ref().is_none_or(|options| options.allows("images.v1"));
        self.image_editing = capabilities.get("editing").and_then(Value::as_bool).unwrap_or(false)
            && self.host.options.wasm.as_ref().is_none_or(|options| options.allows("images.v1"));
        if !self.image_generation {
            self.image_models.clear();
        }
        let video = self.control("videos.capabilities", Value::Object(self.base())).await;
        let video_caps = video.unwrap_or(Value::Null);
        self.video_generation = video_caps
            .get("generation")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && self.host.options.wasm.as_ref().is_none_or(|options| options.allows("videos.v1"));
        if self.host.options.wasm.is_some() || self.host.options.script {
            let mut params = self.with_account("");
            if let Some(object) = params.as_object_mut() {
                object.insert("action".into(), Value::String("web-search.capabilities".into()));
                object.insert("payload".into(), Value::Object(serde_json::Map::new()));
            }
            let search = self
                .control(proto::methods::gateway::ADMIN_ACTION, params)
                .await
                .ok()
                .as_ref()
                .and_then(crate::server::core::providers::adapter::WebSearchCapability::from_metadata);
            self.web_search = search;
        }
    }

    /// 调一次控制面 RPC。
    async fn control(&self, method: &str, params: Value) -> Result<Value, GatewayError> {
        self.call(method, params, CONTROL_TIMEOUT).await
    }

    /// 调一次要出网的 RPC（超时更宽）。
    async fn network(&self, method: &str, params: Value) -> Result<Value, GatewayError> {
        self.network_with_cancel(method, params, None).await
    }

    async fn network_with_cancel(
        &self,
        method: &str,
        mut params: Value,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<Value, GatewayError> {
        if self.id == "codearts" && self.metadata().host.options.wasm.is_some()
            && method == proto::methods::gateway::MODELS_REFRESH {
            let store = crate::server::core::account_store::plugin_accounts::shared()
                .ok_or_else(|| GatewayError::with_status(503, "原账号存储尚未就绪"))?;
            let account = params["account"].as_str().unwrap_or("");
            if !account.is_empty() {
                self.ensure_access_token(&store, account).await?;
            }
        }
        super::account_egress::apply(&mut params)?;
        // 脚本签到可包含多步领取与对话任务，不能套用单次网络请求的两分钟预算。
        let timeout = if self.host.options.script && method == proto::methods::gateway::CHECKIN_CLAIM {
            Duration::from_secs(600)
        } else if self.host.options.wasm.is_some() && self.metadata().supports_daily_activity()
            && method == proto::methods::gateway::ADMIN_ACTION && params["action"] == "activity.run" {
            Duration::from_secs(60)
        } else { NETWORK_TIMEOUT };
        self.call_with_cancel(method, params, timeout, cancel).await
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, GatewayError> {
        self.call_with_cancel(method, params, timeout, None).await
    }

    async fn call_with_cancel(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<Value, GatewayError> {
        // 每次调用都先 ensure：崩溃之后第一次调用会重新拉起子进程。
        let execution = self.execution().await?;
        let lease = execution.lease.clone().or_else(|| execution.host.activity.acquire())
            .ok_or_else(|| super::activity::AvailabilityError::Unavailable.gateway())?;
        execution.host
            .ensure()
            .await
            .map_err(|e| {
                if strict::applies(self.id) { strict::fatal(self.id, 503, "runtime_transport_unavailable") }
                else { GatewayError::with_status(503, format!("提供商插件不可用：{e}")) }
            })?;
        let host = execution.host.clone();
        let method = method.to_string();
        let provider = self.id;
        let desktop_selected = super::wasm::desktop_credentials::selected_import(provider);
        let supplied_credentials = super::wasm::desktop_credentials::supplied_import();
        let account = params["account"].as_str().unwrap_or("").to_string();
        let usage_query = crate::server::core::usage_query::is_account_query(provider, &account);
        let query_deadline = crate::server::core::usage_query::account_query_deadline(provider, &account)
            .filter(|_| host.options.wasm.is_some());
        let query_cancel = crate::server::core::usage_query::account_query_cancel(provider, &account);
        let cancel = cancel.or_else(|| query_cancel.clone());
        let timeout = query_deadline.map_or(timeout, |deadline| timeout.min(deadline.saturating_duration_since(tokio::time::Instant::now())));
        let query_reservation = super::wasm::query_queue::capture(provider, &account, &method);
        let query_trace = crate::server::core::usage_query::diagnostics::capture(provider, &account);
        if timeout.is_zero() {
            return Err(GatewayError::with_status(504, "余额查询已到本轮时间上限，未开始新的插件调用").with_code("usage_timeout"));
        }
        let capacity_caller = crate::server::core::runtime_capacity::caller();
        let capacity_background = crate::server::core::runtime_capacity::background();
        // 调用方取消等待不能让已发送的管理动作失去保护，完成或超时后才释放租约。
        crate::spawn_task(async move {
            let _lease = lease;
            // 在 9 层 task_local 作用域嵌套前先把最内层调用装箱到堆上，避免未优化调试构建把巨大状态机逐层展开撑爆工作线程栈。
            let call: std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send>> = Box::pin(async move {
                host.call_coded_with_cancel(&method, params, timeout, cancel.as_ref())
                    .await
                    .map_err(|error| rpc_error(provider, error, &method))
            });
            crate::server::core::usage_query::diagnostics::scope(query_trace,
                super::wasm::query_queue::scope(query_reservation,
                crate::server::core::usage_query::scope_query_cancel(query_cancel,
                    crate::server::core::usage_query::scope_query_deadline(query_deadline,
                        crate::server::core::usage_query::scope_account_query(provider, &account, usage_query,
                            super::wasm::desktop_credentials::supplied_scope(supplied_credentials,
                                super::wasm::desktop_credentials::import_scope(provider, desktop_selected,
                                    crate::server::core::runtime_capacity::caller_scope(capacity_caller,
                                        crate::server::core::runtime_capacity::background_if(capacity_background, call)),
                                ),
                            ),
                        ),
                    ),
                ),
            )).await
        }).await.map_err(|_| GatewayError::with_status(503, "插件调用任务中断"))?
    }

    /// 本 provider 的参数前缀（每个方法都要带 provider）。
    async fn run_login_flow_start(
        &self,
        options: Value,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<Option<proto::LoginStart>, GatewayError> {
        if !options.is_object() {
            return Err(GatewayError::bad_request("登录参数必须是 JSON 对象"));
        }
        // method 保留旧 browser 契约；具体 OAuth / API 方法由 payload 中
        // 的 methodIndex 决定。旧 SDK 只会将 method 与 payload 交给 provider。
        let params = serde_json::json!({
            "provider": self.id,
            "method": "browser",
            "proxy": options.get("proxy").cloned().unwrap_or(Value::Null),
            "proxy_override": options.get("proxy_override").and_then(Value::as_bool).unwrap_or(false),
            "payload": options,
        });
        // 直接授权入口可能先向上游注册 OAuth 客户端，使用网络请求超时。
        let value = self.network_with_cancel(proto::methods::gateway::LOGIN_START, params, cancel).await?;
        if value.is_null() {
            return Ok(None);
        }
        if self.host.options.script {
            if let (Some(flow), Some(ui)) = (value.get("flow").and_then(Value::as_str), value.get("script_login")) {
                super::script::remember_login(self.id, flow, ui)
                    .map_err(|message| GatewayError::with_status(502, message))?;
            }
        }
        if self.host.options.wasm.is_some() {
            if let (Some(flow), Some(ui)) = (value.get("flow").and_then(Value::as_str), value.get("login_ui")) {
                super::script::remember_login(self.id, flow, ui)
                    .map_err(|message| GatewayError::with_status(502, message))?;
            }
        }
        let start: proto::LoginStart = serde_json::from_value(value).map_err(|_| {
            GatewayError::with_status(502, "插件返回的登录启动信息无法解析")
        })?;
        if start.flow.trim().is_empty() {
            return Err(GatewayError::with_status(502, "插件没有返回登录流程 id"));
        }
        // 空 URL 是本机 / 自动登录，不代表成功；统一由路由登记任务并轮询。
        Ok(Some(start))
    }

    fn base(&self) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        map.insert("provider".into(), Value::String(self.id.to_string()));
        let timeouts = crate::server::config::timeout_settings();
        map.insert("timeouts".into(), serde_json::json!({
            "connectSeconds": timeouts.connect_seconds,
            "headersSeconds": timeouts.headers_seconds,
            "streamIdleSeconds": timeouts.stream_idle_seconds,
            "bodySeconds": timeouts.body_seconds,
        }));
        map
    }

    /// 带 account 的参数。
    fn with_account(&self, account: &str) -> Value {
        let mut map = self.base();
        map.insert("account".into(), Value::String(account.to_string()));
        Value::Object(map)
    }
}

/// 控制面与 head 前的会话错误共用同一解码，不靠文案猜分类。
fn known_resource_limit_message(message: &str) -> Option<&'static str> {
    match message {
        "Wasm 插件计算额度耗尽" => Some("Wasm 插件计算额度耗尽"),
        "Wasm 插件执行栈溢出" => Some("Wasm 插件执行栈溢出"),
        "Wasm 插件内存超限" => Some("Wasm 插件内存超限"),
        "Wasm 插件表容量超限" => Some("Wasm 插件表容量超限"),
        "Wasm 插件共享内存预算超限" => Some("Wasm 插件共享内存预算超限"),
        "运行内存预算不足，未继续分配资源" => Some("运行内存预算不足，未继续分配资源"),
        "插件调用次数超出上限" => Some("插件调用次数超出上限"),
        "插件临时状态超过容量限制" => Some("插件临时状态超过容量限制"),
        "单次调用协议转换器超过 8 个" => Some("单次调用协议转换器超过 8 个"),
        "协议转换输入分片超过 64 KiB" => Some("协议转换输入分片超过 64 KiB"),
        "单个协议转换流输入超过 64 MiB 限制" => Some("单个协议转换流输入超过 64 MiB 限制"),
        "协议转换单个事件超过 1 MiB 限制" => Some("协议转换单个事件超过 1 MiB 限制"),
        "协议转换结果超过 4 MiB 限制" => Some("协议转换结果超过 4 MiB 限制"),
        "单次调用资源数量超过 16 个" => Some("单次调用资源数量超过 16 个"),
        "宿主入场图片超过资源数量或字节上限" => Some("宿主入场图片超过资源数量或字节上限"),
        "单次调用资源总量超过 128 MiB" => Some("单次调用资源总量超过 128 MiB"),
        "单次调用公共图片下载累计超过 64 MiB" => Some("单次调用公共图片下载累计超过 64 MiB"),
        "公共图片超过单图 32 MiB、累计 64 MiB 或资源总量 128 MiB 限制" => {
            Some("公共图片超过单图 32 MiB、累计 64 MiB 或资源总量 128 MiB 限制")
        }
        "内联图片超过单图 32 MiB 资源上限或内容为空" => Some("内联图片超过单图 32 MiB 资源上限或内容为空"),
        "GIF 块数量超过本地安全处理上限，未登记资源" => Some("GIF 块数量超过本地安全处理上限，未登记资源"),
        "单次最多接受 50 张图片，未继续准备" => Some("单次最多接受 50 张图片，未继续准备"),
        "本次入场最多 15 张内联图片；原 16 个资源槽保留一个，未提高上限" => {
            Some("本次入场最多 15 张内联图片；原 16 个资源槽保留一个，未提高上限")
        }
        "内联图片累计超过 64 MiB 资源上限" => Some("内联图片累计超过 64 MiB 资源上限"),
        "请求嵌套超过图片入场安全上限" => Some("请求嵌套超过图片入场安全上限"),
        "请求条目超过图片入场安全上限" => Some("请求条目超过图片入场安全上限"),
        "图片资源化后其余请求内容与调用信封仍超过 128 MiB，请缩短非图片内容" => {
            Some("图片资源化后其余请求内容与调用信封仍超过 128 MiB，请缩短非图片内容")
        }
        other if other == crate::server::core::protocol::LINE_TOO_LONG_MESSAGE => {
            Some(crate::server::core::protocol::LINE_TOO_LONG_MESSAGE)
        }
        _ => None,
    }
}

fn sanitize_resource_limit_detail(raw: &str) -> Option<String> {
    let mut cleaned = String::new();
    let mut prev_space = true;
    let mut chars = 0usize;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space && chars < 160 {
                cleaned.push(' ');
                chars += 1;
                prev_space = true;
            }
            continue;
        }
        if chars >= 160 {
            cleaned.push('…');
            break;
        }
        cleaned.push(ch);
        chars += 1;
        prev_space = false;
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
}

fn resource_limit_message(provider: &str, method: &str, raw: &str) -> String {
    if let Some(known) = known_resource_limit_message(raw) {
        return known.to_string();
    }
    if let Some(detail) = sanitize_resource_limit_detail(raw) {
        crate::server::logging::log_with_level(
            "[Plugin]",
            &format!("插件运行资源超限 provider={provider} method={method} detail={detail}"),
            "warn",
        );
        if !strict::applies(provider) {
            return format!("插件运行资源已达上限：{detail}");
        }
    }
    "插件运行资源已达上限，未继续处理请求".to_string()
}

pub(super) fn rpc_error(provider: &str, error: proto::WireError, method: &str) -> GatewayError {
    if error.code.as_deref() == Some("plugin_busy") {
        let (message, reason, retry_after) = crate::server::core::runtime_capacity::classify_busy_message(&error.message);
        return GatewayError::with_status(503, message)
            .with_code("plugin_busy")
            .with_reason(reason)
            .with_retry_after_seconds(retry_after);
    }
    // 正文/图片超过插件能处理的尺寸：换个账号或重试都不会变好。
    // 413 让编排层直接停下，并把可读的尺寸说明交给调用方。
    if error.code.as_deref() == Some("plugin_request_too_large") {
        return GatewayError::with_status(413, error.message).with_code("plugin_request_too_large");
    }
    if error.code.as_deref() == Some("plugin_resource_limit") {
        let message = resource_limit_message(provider, method, &error.message);
        return GatewayError::with_status(503, message).with_code("plugin_resource_limit");
    }
    if strict::applies(provider) { return strict::wire_error(provider, &error, method); }
    if let Some(failure) = super::errors::control_error(&error) {
        return failure;
    }
    if error.code.as_deref() == Some(proto::WireError::LOCAL_PRECONDITION) {
        // 本地请求尚未发出，556 让编排层顺延，不折成普通 502。
        return GatewayError::with_status(
            i32::from(super::super::providers::readiness::LOCAL_PRECONDITION_STATUS),
            error.message,
        );
    }
    let status = match error.code.as_deref() {
        Some(proto::WireError::NO_METHOD | proto::WireError::UNSUPPORTED) => 501,
        Some(proto::WireError::ABORTED) => 499,
        Some("timeout") => 504,
        Some("plugin_unavailable") => 503,
        Some("forbidden" | "account_origin_authorization_required") => 403,
        Some("account_origin_proxy_unsupported") => 409,
        Some("bad_params") => 400,
        _ => 502,
    };
    let message = if method == proto::methods::gateway::CONVERSATION {
        error.message
    } else {
        super::errors::operation_failure(method, &error.message)
    };
    let mut failure = GatewayError::with_status(status, message);
    failure.code = error.code;
    failure
}

impl ProviderAdapter for RpcAdapter {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn provider_id(&self) -> &'static str {
        self.id
    }

    fn label(&self) -> &'static str {
        self.label
    }

    fn list_models(&self) -> Vec<Value> {
        // ── 为什么这里是同步的 ──────────────────────────────────
        // trait 的 `list_models` 是同步方法（改造前的实现都只读本地缓存）。
        // 跨进程拿清单只能异步，因此这里**只返回本地缓存**，由后台任务
        // 定期调 `models.list` 填充。缓存为空时返回内置兜底（握手时
        // `provider.info` 已经带回来了）。
        let mut models = super::rpc_cache::models_for(self.id).unwrap_or_default();
        if !self.metadata().web_tool_emulation {
            // 降级插件后，旧目录缓存不能自行重新授予模拟契约。
            for model in &mut models {
                if let Some(fields) = model.as_object_mut() { fields.remove("toolEmulation"); }
            }
        }
        for image in &self.metadata().image_models {
            let id = crate::server::core::models::model_id(image);
            if let Some(existing) = models.iter_mut().find(|item| crate::server::core::models::model_id(item).eq_ignore_ascii_case(&id)) {
                existing["kind"] = serde_json::json!("image");
                existing["output_modalities"] = image.get("output_modalities").cloned().unwrap_or(serde_json::json!(["image"]));
                existing["supportsToolCall"] = Value::Bool(false);
                existing["isDefault"] = Value::Bool(false);
            } else if image.get("synthetic").and_then(Value::as_bool) == Some(true) {
                models.push(image.clone());
            }
        }
        models
    }

    fn stream_refusal_finishes(&self) -> &'static [&'static str] {
        self.metadata().refusal_finishes
    }

    fn stream_refusal_markers(&self) -> &'static [&'static str] {
        self.metadata().refusal_markers
    }

    fn build_chat_request_async<'a>(
        &'a self,
        account: &'a Value,
        body: &'a Value,
        client_headers: &'a HeaderMap,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ChatRequestPlan, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            if self.metadata().host.options.wasm.is_some() {
                return Err(GatewayError::with_status(501, "Wasm 对话必须使用标准流通道，不接受主程序代发计划"));
            }
            let mut params = self.base();
            params.insert("account".into(), Value::String(account_id_of(account)));
            params.insert("proxy".into(), proxy_of(account)?);
            params.insert("proxy_override".into(), Value::Bool(account.get("proxy").and_then(|proxy| proxy.get("source"))
                .and_then(Value::as_str) == Some("direct")));
            params.insert("body".into(), body.clone());
            params.insert("headers".into(), headers_json(client_headers));
            params.insert("stream".into(), Value::Bool(true));
            // 发送名与思考档位由调用方在 body 里已经改好（`upstream::payload`
            // 的模型改写发生在调这个方法**之前**），所以这里从 body 里读。
            let wire_model = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            params.insert("wire_model".into(), Value::String(wire_model));
            params.insert("reasoning".into(), Value::String(String::new()));

            let value = self.network(proto::methods::gateway::CHAT, Value::Object(params)).await?;
            let url = value.get("url").and_then(Value::as_str).unwrap_or("").to_string();
            if url.is_empty() {
                return Err(GatewayError::with_status(502, "插件没有给出上游地址"));
            }
            let headers = value
                .get("headers")
                .and_then(|v| serde_json::from_value::<Vec<(String, String)>>(v.clone()).ok())
                .unwrap_or_default();
            let mut body = value.get("body").cloned().unwrap_or(Value::Null);
            let upstream = value
                .get("upstream")
                .and_then(|v| serde_json::from_value::<proto::UpstreamKind>(v.clone()).ok())
                .unwrap_or_default();
            if upstream == proto::UpstreamKind::Gemini {
                super::gemini_signatures::fill_cached(&mut body);
            }
            Ok(ChatRequestPlan {
                url,
                headers,
                body,
                response: upstream_response(upstream),
                policy: crate::server::core::providers::policy::ChatPolicy::from_value(
                    value.get("policy").unwrap_or(&Value::Null),
                ),
                reasoning: match value.get("reasoning") {
                    Some(Value::Null) => Some(None),
                    Some(Value::String(level)) => Some(crate::server::core::model_rules::normalize_reasoning(level)),
                    _ => None,
                },
            })
        })
    }

    fn supports_image_generation(&self) -> bool {
        self.metadata().image_generation
    }

    fn supports_image_editing(&self) -> bool {
        self.metadata().image_editing
    }

    fn supports_video_generation(&self) -> bool {
        self.metadata().video_generation
    }

    fn web_search_capability(
        &self,
    ) -> Option<crate::server::core::providers::adapter::WebSearchCapability> {
        self.metadata().web_search.clone()
    }

    fn forwards_images(&self) -> bool {
        self.metadata().host.options.wasm.is_some() || self.metadata().host.options.script
    }

    fn forward_images<'a>(
        &'a self, account_id: &'a str, body: &'a Value, client_headers: &'a HeaderMap,
        proxy: Option<ResolvedProxy>, operation: crate::server::core::providers::images::ImageOperation,
        telemetry: &'a Arc<RequestTelemetry>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ForwardOutcome, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            if self.metadata().host.options.script {
                self.script_images(account_id, body, client_headers, proxy, operation, telemetry).await
            } else {
                self.wasm_images(account_id, body, client_headers, proxy, operation, telemetry).await
            }
        })
    }

    fn forward_videos<'a>(
        &'a self,
        account_id: &'a str,
        body: &'a Value,
        client_headers: &'a HeaderMap,
        proxy: Option<ResolvedProxy>,
        operation: crate::server::core::providers::videos::VideoOperation,
        telemetry: &'a Arc<RequestTelemetry>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ForwardOutcome, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            if self.metadata().host.options.wasm.is_some() {
                self.wasm_videos(account_id, body, client_headers, proxy, operation, telemetry).await
            } else {
                Err(GatewayError::with_status(501, "脚本插件未实现标准视频通道"))
            }
        })
    }

    fn build_image_request_async<'a>(
        &'a self,
        account: &'a Value,
        body: &'a Value,
        client_headers: &'a HeaderMap,
        operation: crate::server::core::providers::images::ImageOperation,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ChatRequestPlan, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            use crate::server::core::providers::images::ImageRequestPlan;
            if self.metadata().host.options.wasm.is_some() {
                return Err(GatewayError::with_status(501, "Wasm 图片必须使用标准结果通道，不接受主程序代发计划"));
            }
            let params = serde_json::json!({
                "provider": self.id,
                "account": account_id_of(account),
                "proxy": proxy_of(account)?,
                "body": body,
                "headers": headers_json(client_headers),
                "wire_model": body.get("model").and_then(Value::as_str).unwrap_or(""),
            });
            // RPC 一帧上限 16 MiB；超限在写管道前拒绝，不让插件因读到半帧退出。
            let size = serde_json::to_vec(&params).map_err(|_| GatewayError::bad_request("图片请求无法序列化"))?.len();
            if size > 14 * 1024 * 1024 {
                return Err(GatewayError::with_status(413, "图片请求内联数据总大小不得超过 14 MiB"));
            }
            let value = self.network(operation.method(), params).await?;
            let plan: ImageRequestPlan = serde_json::from_value(value)
                .map_err(|error| {
                    if strict::applies(self.id) { strict::fatal(self.id, 502, "runtime_protocol_error") }
                    else { GatewayError::with_status(502, format!("插件生图计划无法解析：{error}")) }
                })?;
            if plan.url.trim().is_empty() || !plan.body.is_object() {
                return Err(GatewayError::with_status(502, "插件生图计划缺少上游地址或 JSON 请求体"));
            }
            Ok(ChatRequestPlan {
                url: plan.url,
                headers: plan.headers,
                body: plan.body,
                response: UpstreamResponse::Images(plan.response),
                reasoning: None,
                policy: crate::server::core::providers::policy::ChatPolicy::default(),
            })
        })
    }

    fn is_error_response_async<'a>(
        &'a self,
        status: u16,
        headers: &'a HeaderMap,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            if !(200..300).contains(&status) {
                return Ok(true);
            }
            let mut params = self.base();
            params.insert("status".into(), Value::from(status));
            params.insert("headers".into(), headers_json(headers));
            let value = self.control(
                proto::methods::gateway::IS_ERROR_RESPONSE, Value::Object(params),
            ).await?;
            value.as_bool().ok_or_else(|| GatewayError::with_status(
                502, "插件返回的响应类型判定不是布尔值",
            ))
        })
    }

    fn classify_error_async<'a>(
        &'a self,
        status: u16,
        error_body: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = UpstreamErrorClass> + Send + 'a>> {
        Box::pin(async move {
            let mut params = self.base();
            params.insert("status".into(), Value::from(status));
            params.insert("body".into(), error_body.clone());
            let value = match self
                .control(proto::methods::gateway::CLASSIFY, Value::Object(params))
                .await
            {
                Ok(value) => value,
                Err(e) => {
                    if strict::applies(self.id) {
                        return strict::cached_class(self.id, &strict::fatal(self.id, status, "runtime_classification_unavailable"));
                    }
                    // 分类拿不到 = 插件挂了。返回 Fatal 是安全兜底：不罚账号、
                    // 不重试，只把错误透传 —— 与「未覆写的家」同一处置。
                    return UpstreamErrorClass::Fatal {
                        status,
                        message: format!("提供商插件无法分类错误：{}", e.message),
                        upstream_code: None,
                    };
                }
            };
            match serde_json::from_value::<proto::ErrorClass>(value) {
                Ok(class) => {
                    let class = upstream_error_class(class);
                    if strict::applies(self.id) {
                        strict::sdk_class(self.id, status, class, error_body)
                    } else { class }
                }
                Err(_) if strict::applies(self.id) => {
                    strict::cached_class(self.id, &strict::fatal(self.id, status, "runtime_protocol_error"))
                }
                Err(e) => UpstreamErrorClass::Fatal {
                    status,
                    message: format!("插件返回的错误分类无法解析：{e}"),
                    upstream_code: None,
                },
            }
        })
    }

    fn error_policy_async<'a>(
        &'a self,
        status: u16,
        body: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::server::core::providers::policy::ErrorPolicy> + Send + 'a>> {
        Box::pin(async move {
            if self.metadata().stop_on_error {
                return crate::server::core::providers::policy::ErrorPolicy {
                    stop: true, stop_switching: true, reason: "本机客户端会话失败时不自动重发，也不切换到其他接入方式。".into(),
                    ..Default::default()
                };
            }
            let mut params = self.base();
            params.insert("status".into(), Value::from(status));
            params.insert("body".into(), body.clone());
            self.control("error.policy", Value::Object(params)).await.ok()
                .map(crate::server::core::providers::policy::ErrorPolicy::from_value)
                .unwrap_or_default()
        })
    }

    fn reasoning_patch_async<'a>(
        &'a self,
        level: &'a str,
        model: &'a str,
        body: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ReasoningPatch> + Send + 'a>> {
        Box::pin(async move {
            let mut params = self.base();
            params.insert("level".into(), Value::String(level.to_string()));
            params.insert("model".into(), Value::String(model.to_string()));
            params.insert("body".into(), body.clone());
            let value = match self
                .control(proto::methods::gateway::REASONING_PATCH, Value::Object(params))
                .await
            {
                Ok(value) => value,
                // 问不到就不注入 —— 与「这家不支持」同一处置，body 一个字节不动。
                Err(_) => {
                    return ReasoningPatch::Skip { reason: "提供商插件未响应，跳过档位注入" }
                }
            };
            match serde_json::from_value::<proto::ReasoningPatch>(value) {
                Ok(proto::ReasoningPatch::Set { field, value }) => ReasoningPatch::Set {
                    field: leak_str(field),
                    value,
                },
                Ok(proto::ReasoningPatch::Skip { reason }) => {
                    let reason = if strict::applies(self.id) { "提供商未注入该思考档位".to_string() } else { reason };
                    ReasoningPatch::Skip { reason: leak_str(reason) }
                }
                Err(_) => ReasoningPatch::Skip { reason: "插件返回的档位结果无法解析" },
            }
        })
    }

    fn credentials_expiring_async<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            self.check_credentials_expiring(store, account_id).await.unwrap_or(false)
        })
    }

    fn check_credentials_expiring<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, GatewayError>> + Send + 'a>> {
        self.check_credentials_expiring_within(store, account_id, 0)
    }

    fn check_credentials_expiring_within<'a>(
        &'a self,
        _store: &'a AccountStore,
        account_id: &'a str,
        min_lead_ms: i64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            if super::operations::active_for_provider(self.id) {
                return Err(GatewayError::with_status(503, "插件正在安装或更新，暂时无法检查凭证有效期。")
                    .with_code("credential_refresh_check_unavailable"));
            }
            let execution = self.execution().await?;
            let mut params = execution.with_account(account_id);
            if min_lead_ms > 0 {
                if let Some(object) = params.as_object_mut() {
                    object.insert("minLeadMs".into(), Value::from(min_lead_ms));
                }
            }
            let value = execution.control(
                proto::methods::gateway::TOKEN_EXPIRING,
                params,
            ).await?;
            value.as_bool().ok_or_else(|| GatewayError::with_status(
                502, "无法检查凭证有效期，插件返回的结果无效。",
            ).with_code("credential_refresh_check_failed"))
        })
    }

    fn build_chat_request(
        &self,
        _account: &Value,
        _body: &Value,
        _client_headers: &HeaderMap,
    ) -> Result<ChatRequestPlan, GatewayError> {
        // ── 同步版在插件实现里必须报错 ──────────────────────────────
        // 真正的实现在 [`Self::build_chat_request_async`]。编排层一律调异步版；
        // 走到这里说明某条调用链还在用同步签名 —— 那是接线遗漏，报错比
        // 返回一份与异步版不同的结果安全（两份分叉不会有人发现）。
        Err(GatewayError::with_status(
            501,
            format!(
                "提供商 {} 是插件实现，必须走 build_chat_request_async（同步签名调用链未切换）",
                self.id
            ),
        ))
    }

    fn classify_error(&self, status: u16, _error_body: &Value) -> UpstreamErrorClass {
        if strict::applies(self.id) {
            return strict::cached_class(self.id, &strict::fatal(self.id, status, "runtime_classification_unavailable"));
        }
        // 同步版报 Fatal（见 [`Self::classify_error_async`]）。Fatal 不罚账号、
        // 不重试 —— 即使某条链路漏改，后果也只是「这条错误没触发换号」，
        // 而不是「账号被误冷却」。
        UpstreamErrorClass::Fatal {
            status,
            message: String::new(),
            upstream_code: None,
        }
    }

    fn classify_conversation_error(&self, error: &GatewayError) -> UpstreamErrorClass {
        // 新增 scoped runtime 已在异步错误边界完成正式分类；不能重新按 HTTP 429 猜配额。
        if strict::applies(self.id) { return strict::cached_class(self.id, error); }
        if let Some(class) = &error.conversation_class {
            return class.clone();
        }
        // 此钩子同步，不能再发分类 RPC；未携带分类的旧错误保留 429/6004 的记账语义。
        if error.is_quota_limit() {
            let reset_at = crate::server::errors::parse_quota_reset_at(&error.message);
            UpstreamErrorClass::QuotaLimited {
                reset_at: (reset_at > 0).then_some(reset_at),
                status: 429,
                message: error.message.clone(),
                upstream_code: error.upstream_code,
            }
        } else {
            UpstreamErrorClass::Fatal {
                status: u16::try_from(error.status_code).unwrap_or(500),
                message: error.message.clone(),
                upstream_code: error.upstream_code,
            }
        }
    }

    fn supports_chat(&self) -> bool {
        self.metadata().capabilities.chat
    }

    fn is_stateful(&self) -> bool {
        self.metadata().capabilities.stateful
    }

    fn forwards_response(&self) -> bool {
        self.is_stateful() || self.metadata().host.options.wasm.is_some()
    }

    fn supports_account_user_agent(&self) -> bool {
        self.metadata().account_user_agent
            && !crate::server::core::user_agent::builtin_agent_plugin(self.id)
    }

    fn supports_refresh(&self) -> bool {
        self.metadata().capabilities.refresh
    }

    fn supports_model_refresh(&self) -> bool {
        self.metadata().capabilities.model_refresh
    }

    fn supports_usage(&self) -> bool {
        self.metadata().capabilities.usage
    }

    fn supports_web_login(&self) -> bool {
        self.metadata().capabilities.web_login
    }

    fn sse_model_rewrite(&self) -> bool {
        self.metadata().capabilities.sse_model_rewrite
    }

    fn sse_strip_newline_chunks(&self) -> bool {
        self.metadata().capabilities.sse_strip_newline_chunks
    }

    fn allows_anonymous_default_session(&self) -> bool {
        self.metadata().capabilities.anonymous_default_session
    }

    /// 账号设置已明确区分「系统代理」（缺省/null）与「直连」（source=direct）；
    /// 未配独立代理且未显式选直连时，插件统一跟随系统代理，不再被旧插件的默认 false 降级为直连。
    fn system_proxy_when_unset(&self) -> bool {
        true
    }

    fn refresh_uses_account(&self) -> bool {
        self.metadata().capabilities.refresh_uses_account
    }

    /// 认不认「默认模型」这个概念（协议 `Capabilities.supports_default_model`）。
    ///
    /// ── 为什么必须显式接上（不能落默认 false）───────────────────
    /// 网关只在「默认值命中的 provider 里有家认这个概念」时才注入
    /// `config.defaultModel`。Accio / AtomCode / LobsterAI / Loomy / Raccoon /
    /// Qoder 六家内置实现都覆写为 true；插件侧若落默认 false，用户配的默认
    /// 模型在这六家上会**静默失效**（请求按「未指定模型」发出去，上游用它自己
    /// 的默认值，界面上看不出任何异常）。
    fn supports_default_model(&self) -> bool {
        self.metadata().capabilities.supports_default_model
    }

    /// 有没有「环境变量 / 默认登录态」旁路（协议 `Capabilities.env_credentials`）。
    ///
    /// ── 与内置实现的一处语义差（如实记录）──────────────────────
    /// 内置实现（WorkBuddy / CatPaw / AutoClaw / Raccoon）读的是**网关进程**的
    /// 环境变量与桌面端登录态路径 —— 那是「此刻真有凭证」。插件读不到那些，
    /// 只能申报「实现里有这条旁路」。消费方 `catalog::provider_available` 因此
    /// 会多广告一家「有旁路但此刻可能没凭证」的家；后果是客户端可能选中它拿到
    /// 401，比「明明有旁路却完全不广告」轻。
    fn env_credentials_present(&self) -> bool {
        self.metadata().capabilities.env_credentials
    }

    /// 插件家的签到能力位来自握手（内置家那个方法返回 `None`）。
    fn plugin_checkin_capability(&self) -> Option<bool> {
        Some(self.metadata().capabilities.checkin)
    }

    fn supports_managed_login(&self, method_index: u64) -> bool {
        self.metadata().host.options.wasm.as_ref().is_some_and(|options|
            options.allows("login.managed.v1") && options.manifest.managed_login.as_ref()
                .is_some_and(|declaration| declaration.methods.contains(&method_index)))
    }

    fn managed_login_owner(&self) -> Option<Arc<dyn ProviderAdapter>> {
        let mut owner = self.metadata().clone();
        if owner.host.options.wasm.as_ref().is_none_or(|options| !options.allows("login.managed.v1")) { return None; }
        owner.lease = None;
        owner.binding = None;
        Some(Arc::new(owner))
    }

    fn prepare_managed_login(&self, call: &crate::server::core::login::managed::Call) -> Result<(), GatewayError> {
        call.validate_adapter(self)?;
        self.metadata().host.prepare_wasm_managed(call)
    }

    fn managed_login_action<'a>(
        &'a self,
        call: &'a crate::server::core::login::managed::Call,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            call.validate_adapter(self)?;
            // 已登记任务固定原 host/runtime，绝不 ensure 或重新解析切换后的执行体。
            self.metadata().host.call_wasm_managed(call, NETWORK_TIMEOUT).await
                .map_err(|error| rpc_error(self.id, error, call.method()))
        })
    }

    fn sms_action<'a>(
        &'a self,
        store: &'a AccountStore,
        call: &'a crate::server::core::login::sms::Call,
        action: &'a str,
        payload: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            call.validate_adapter(self)?;
            call.validate_action(action, payload)?;
            let execution = self.execution().await?;
            if execution.host.options.wasm.is_none() {
                return self.admin_action(store, "", action, payload).await;
            }
            let host = execution.host.clone();
            host.ensure().await.map_err(|_| GatewayError::with_status(503, "短信登录执行体不可用"))?;
            let call = call.clone();
            let action = action.to_string();
            let payload = payload.clone();
            let provider = self.id;
            // 管理请求断开仍由主机任务完成/取消；可信凭据不是可伪造的 JSON 字段。
            crate::spawn_task(async move {
                host.call_wasm_sms(&call, &action, payload, NETWORK_TIMEOUT).await
                    .map_err(|error| rpc_error(provider, error, proto::methods::gateway::ADMIN_ACTION))
            }).await.map_err(|_| GatewayError::with_status(503, "短信登录调用中断"))?
        })
    }

    fn verification_action<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
        payload: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            let execution = self.metadata();
            let host = execution.host.clone();
            if super::host_for_provider(self.id).is_none_or(|current| !Arc::ptr_eq(&current, &host))
                || !super::serves_provider(self.id) || super::registry::is_switching(self.id) {
                return Err(GatewayError::with_status(503, "验证码执行体正在切换或尚未就绪"));
            }
            if host.options.wasm.is_some() {
                return host.call_wasm_verification(store, self.id, account_id, "captcha.push", payload).await
                    .map_err(|error| rpc_error(self.id, error, proto::methods::gateway::ADMIN_ACTION));
            }
            // 仅真正原生的旧全局池兼容；固定当前 host，不调用会等待切换/重选的 execution。
            if host.options.script || !account_id.is_empty() || !super::wasm::verification::legacy_global_allowed() {
                return Err(GatewayError::with_status(403, "当前执行体不支持此验证码提交契约"));
            }
            let _lease = host.activity.acquire().ok_or_else(|| GatewayError::with_status(503, "验证码执行体正在切换"))?;
            host.ensure().await.map_err(|_| GatewayError::with_status(503, "原生验证码执行体不可用"))?;
            let params = serde_json::json!({ "provider": self.id, "account": "", "action": "captcha.push", "payload": payload });
            host.call_coded(proto::methods::gateway::ADMIN_ACTION, params, NETWORK_TIMEOUT).await
                .map_err(|error| rpc_error(self.id, error, proto::methods::gateway::ADMIN_ACTION))
        })
    }

    fn claim_verification_action<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
        complete: bool,
        payload: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            let host = self.metadata().host.clone();
            let action = if complete { "claim.verification.complete" } else { "claim.verification.poll" };
            if super::host_for_provider(self.id).is_none_or(|current| !Arc::ptr_eq(&current, &host))
                || !super::serves_provider(self.id) || super::registry::is_switching(self.id) {
                return Err(GatewayError::with_status(503, "领取验证码执行体正在切换或尚未就绪"));
            }
            if host.options.wasm.is_some() {
                return host.call_wasm_verification(store, self.id, account_id, action, payload).await
                    .map_err(|error| rpc_error(self.id, error, proto::methods::gateway::ADMIN_ACTION));
            }
            super::wasm::verification::native_claim(&host, self.id, account_id, complete, payload).await
                .map_err(|error| rpc_error(self.id, error, proto::methods::gateway::ADMIN_ACTION))
        })
    }

    /// 厂商专属管理动作：转发成一次 `admin.action` RPC。
    ///
    /// ── 超时用 `network` 而不是 `control` ───────────────────────
    /// 这些动作全部要打上游（任务树查询、活动领取、套餐激活），control 档的
    /// 短超时会把正常的慢请求掐断。
    fn admin_action<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
        action: &'a str,
        payload: &'a Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            if super::wasm::verification::guarded_action(action) && self.metadata().host.options.wasm.is_some() {
                return Err(GatewayError::with_status(403, "验证码交互必须由主程序账号验证入口发起"));
            }
            if self.metadata().host.options.wasm.is_some() && matches!(action, "login.interaction" | "login.submit") {
                let mut params = payload.clone();
                params["provider"] = Value::String(self.id.into());
                return self.network(action, params).await;
            }
            let activity = self.metadata().supports_daily_activity() && action == "activity.run"
                && payload.get("mode").and_then(Value::as_str) != Some("claim");
            let mut activity_payload = payload.clone();
            let access = if activity {
                let (models, identity) = crate::server::core::billing::keepalive::authorized_models_for(self.id)?;
                activity_payload["models"] = serde_json::json!(models);
                let name = crate::server::core::billing::keepalive::account_name_for(store, self.id, account_id);
                Some((identity, name))
            } else { None };
            let mut params = self.with_account(account_id);
            if let Some(object) = params.as_object_mut() {
                object.insert("action".into(), Value::String(action.to_string()));
                object.insert("payload".into(), activity_payload.clone());
                if account_id.is_empty() && action.starts_with("login.") {
                    if let Some(proxy) = payload.get("proxy") {
                        object.insert("proxy".into(), proxy.clone());
                        object.insert(
                            "proxy_override".into(),
                            Value::Bool(
                                payload
                                    .get("proxy_override")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                            ),
                        );
                    }
                }
            }
            let started_at = crate::server::logging::now_ms();
            let result = self.network(proto::methods::gateway::ADMIN_ACTION, params).await;
            // 旧 SDK 将「没实现该管理动作」包成 INTERNAL；只对这个只读探测
            // 还原为 501，不能把网络失败或其它业务动作的错误一并吞掉。
            let result = result.map_err(|mut error| {
                if action == "auth.methods" && error.message.contains("auth.methods")
                    && ["没有实现管理动作", "不认识管理动作", "不支持管理动作", "unknown action", "unsupported action"]
                        .iter().any(|marker| error.message.contains(marker))
                {
                    error.status_code = 501;
                }
                error
            });
            if let Some((identity, name)) = access {
                crate::server::core::billing::keepalive::record_activity_for(self.id, account_id, &name, started_at, &result, identity);
            }
            result
        })
    }

    fn ensure_access_token<'a>(
        &'a self,
        _store: &'a AccountStore,
        account_id: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let value = self
                .network(proto::methods::gateway::TOKEN_ENSURE, self.with_account(account_id))
                .await?;
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| GatewayError::with_status(502, "插件返回的 token 不是字符串"))
        })
    }

    fn refresh_access_token<'a>(
        &'a self,
        _store: &'a AccountStore,
        account_id: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let value = self
                .network(proto::methods::gateway::TOKEN_REFRESH, self.with_account(account_id))
                .await?;
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| GatewayError::with_status(502, "插件返回的 token 不是字符串"))
        })
    }

    fn credentials_expiring(&self, _store: &AccountStore, _account_id: &str) -> bool {
        // 真正的实现在 [`Self::credentials_expiring_async`]。同步版返回
        // `false`（= 「不算临期，不用刷」）是**安全**的方向：后台维护跳过这家，
        // 而转发链路的懒刷新仍然生效。反过来返回 `true` 会让维护任务每轮
        // 白刷一次。
        false
    }

    fn refresh_models<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
        force: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ModelRefreshOutcome> + Send + 'a>> {
        Box::pin(async move {
            if !force && super::operations::active_for_provider(self.id) {
                return ModelRefreshOutcome::failed("插件正在安装或更新，自动目录刷新已暂缓");
            }
            let execution = match self.execution().await {
                Ok(execution) => execution,
                Err(error) => return ModelRefreshOutcome::failed(error.message),
            };
            if account_id.is_empty() && super::wasm::catalog::enabled(self.id) {
                return Box::pin(super::wasm::catalog::refresh_all(execution, force)).await;
            }
            let wasm = execution.host.options.wasm.is_some();
            let selected = if wasm && account_id.is_empty() && execution.capabilities.refresh_uses_account {
                // 目录维护按本家凭据与优先级选号，不向插件开放凭据枚举。
                store.maintenance_accounts_for_provider(self.id).into_iter()
                    .find_map(|account| account["id"].as_str().map(str::to_string))
            } else { None };
            let account_id = selected.as_deref().unwrap_or(account_id);
            if wasm && !account_id.is_empty() && store.account_provider_of(account_id).as_deref() != Some(self.id) {
                return ModelRefreshOutcome::failed("所选账号不存在或不属于当前提供商，已保留模型清单");
            }
            let missing_account = wasm && account_id.is_empty() && execution.capabilities.refresh_uses_account;
            let mut params = self.base();
            params.insert("account".into(), Value::String(account_id.to_string()));
            params.insert("force".into(), Value::Bool(force));
            match execution
                .network(proto::methods::gateway::MODELS_REFRESH, Value::Object(params))
                .await
            {
                Ok(value) => match serde_json::from_value::<proto::RefreshOutcome>(value.clone()) {
                    Ok(outcome) => {
                        if execution.host.options.script {
                            super::script::observe_concurrency(&execution.host, self.id, &value);
                        }
                        if missing_account && outcome.refreshed {
                            return ModelRefreshOutcome {
                                refreshed: false,
                                count: super::rpc_cache::models_for(self.id).map(|models| models.len()).unwrap_or(0),
                                message: Some("没有可用账号，已保留原有静态或缓存模型清单".into()),
                            };
                        }
                        if !outcome.refreshed {
                            return ModelRefreshOutcome {
                                refreshed: false,
                                count: outcome.count,
                                message: if strict::applies(self.id) {
                                    outcome.message.map(|_| "上游目录未能刷新，已保留可用清单".into())
                                } else { outcome.message },
                            };
                        }
                        let list = if execution.host.options.script || wasm || crate::server::core::providers::is_scoped_runtime_provider(self.id) {
                            if wasm && value.get("count").and_then(Value::as_u64).is_none() {
                                return ModelRefreshOutcome::failed("插件刷新缺少明确的模型数量，已保留旧清单");
                            }
                            match serde_json::from_value::<proto::ModelList>(value) {
                                Ok(list) if list.meta.remote && outcome.count == list.models.len()
                                    && (!wasm || list.meta.refreshed_at >= 0 && list.models.iter().all(|model|
                                        model["id"].as_str().is_some_and(|id| !id.trim().is_empty()))) => list,
                                _ => return ModelRefreshOutcome::failed("插件刷新缺少同次真实远程模型快照，已保留旧清单"),
                            }
                        } else { match self.control(
                            proto::methods::gateway::MODELS_LIST,
                            self.with_account(account_id),
                        ).await {
                            Ok(value) => match serde_json::from_value::<proto::ModelList>(value) {
                                Ok(list) => list,
                                Err(error) => return ModelRefreshOutcome::failed(
                                    format!("插件刷新后返回的模型清单无法解析: {error}"),
                                ),
                            },
                            Err(error) => return ModelRefreshOutcome::failed(error.message),
                        } };
                        let count = if super::wasm::catalog::enabled(self.id) {
                            let value = serde_json::to_value(list).unwrap_or(Value::Null);
                            match super::wasm::catalog::save(self.id, account_id, value) {
                                Ok(count) => count,
                                Err(error) => return ModelRefreshOutcome::failed(error.message),
                            }
                        } else { super::rpc_cache::set_remote(self.id, list) };
                        if count == 0 && !execution.host.options.script && !wasm
                            && !crate::server::core::providers::is_scoped_runtime_provider(self.id) {
                            return ModelRefreshOutcome::failed("插件刷新后没有可用模型，已保留旧清单");
                        }
                        crate::server::core::providers::adapter::seed_hidden_visibility_defaults();
                        ModelRefreshOutcome {
                            refreshed: true,
                            count,
                            message: if strict::applies(self.id) {
                                outcome.message.map(|_| "提供商模型目录已刷新".into())
                            } else { outcome.message },
                        }
                    }
                    Err(_) if strict::applies(self.id) => ModelRefreshOutcome::failed("插件返回的模型刷新结果无法解析，原始诊断已隐藏"),
                    Err(e) => ModelRefreshOutcome::failed(format!("插件返回形状不对: {e}")),
                },
                Err(e) => ModelRefreshOutcome::failed(e.message),
            }
        })
    }

    fn query_usage<'a>(
        &'a self,
        _store: &'a AccountStore,
        account_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>>
    {
        Box::pin(async move {
            self.network(proto::methods::gateway::USAGE_QUERY, self.with_account(account_id))
                .await
        })
    }

    fn forward_conversation<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
        body: &'a Value,
        client_headers: &'a HeaderMap,
        proxy: Option<ResolvedProxy>,
        stream: bool,
        telemetry: &'a Arc<RequestTelemetry>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ForwardOutcome, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            super::wasm::catalog::ensure(self, account_id, body["model"].as_str().unwrap_or("")).await?;
            let execution = self.execution().await?;
            let prepared_tools = if execution.web_tool_emulation {
                crate::server::core::upstream::web_tools::prepare(
                    body,
                    &execution.list_models(),
                    execution.web_tool_fallback.as_ref(),
                )?
            } else { None };
            let (body, tool_context) = match &prepared_tools {
                Some(prepared) => (&prepared.body, prepared.context.is_some()),
                None => (body, false),
            };
            if tool_context {
                telemetry.note_attempt_notice("已启用网页工具模拟：正文在完整校验后下发，工具仍由客户端执行");
            }
            let host = execution.host.clone();
            let lease = execution.lease.clone().or_else(|| host.activity.acquire())
                .ok_or_else(|| super::activity::AvailabilityError::Unavailable.gateway())?;
            let workbuddy_failure = if self.id == "workbuddy" && host.options.wasm.is_some() {
                Some(super::stream::workbuddy::Owner::prepare(store, account_id,
                    body["model"].as_str().unwrap_or(""), telemetry.clone()).await)
            } else { None };
            let (mut conversation, trusted_call) = if host.options.wasm.is_some() {
                // 仍在原选号scope内；缺来源只关闭受控出口资格，不停用普通对话。
                let egress = super::account_egress::capture_current(self.id, account_id, telemetry);
                let (owner, call) = ConversationOwner::open(&host, self.id, account_id, telemetry, egress)?;
                (Some(owner), Some(call))
            } else { (None, None) };
            let mut params = self.base();
            params.insert("account".into(), Value::String(account_id.to_string()));
            params.insert("body".into(), body.clone());
            params.insert("headers".into(), headers_json(client_headers));
            // ── 恒发 `stream: true` ────────────────────────────────
            // 客户端要不要流式是**网关**的事：非流式时网关自己把帧聚合成
            // 一个完整 JSON（`aggregate_frame_stream`，与内置家同一份代码）。
            // 这样插件作者只写一条路径（推 chat SSE 帧），不必再实现一份
            // 「聚合成本」—— 两份聚合规则迟早会分叉，而分叉的症状是
            // 「流式与非流式的正文不一样」，极难排查。
            params.insert("stream".into(), Value::Bool(true));
            params.insert("session".into(), Value::String(if host.options.wasm.is_some() || host.options.script {
                crate::server::core::upstream::plugin_session_id(client_headers, body)
            } else { session_of(client_headers) }));
            if host.options.wasm.is_some() {
                params.insert("client_stream".into(), Value::Bool(stream));
                if let Some(trace) = super::script::register_trace(telemetry) {
                    params.insert("plugin_trace".into(), Value::String(trace));
                }
            }
            if host.options.script {
                if let Some(trace) = super::script::register_trace(telemetry) {
                    params.insert("script_trace".into(), Value::String(trace));
                }
            }
            // 发送名与思考档位同 `build_chat_request_async`：body 里已经是
            // 网关改好的名字（模型改写发生在这之前）。
            let wire_model = body.get("model").and_then(Value::as_str).unwrap_or("").to_string();
            params.insert("wire_model".into(), Value::String(wire_model.clone()));

            let strict = strict::applies(self.id);
            let mut params = Value::Object(params);
            // 不先降格proxy再apply；兼容JSON和可信来源使用同一次完整路径选择。
            super::account_egress::apply_conversation(&mut params, proxy, !self.system_proxy_when_unset())?;
            let opening_call = async {
                match trusted_call {
                    Some(call) => host.open_wasm_conversation(params, call).await,
                    None => host.open_stream(proto::methods::gateway::CONVERSATION, params).await
                        .map(|call| (call, None)),
                }
            };
            let opened = if host.options.wasm.is_some() {
                if let Some(token) = telemetry.cancel_token() {
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => {
                            drop(conversation.take());
                            return Err(crate::server::core::upstream::cancellation::cancelled_error());
                        }
                        result = opening_call => result,
                    }
                } else { opening_call.await }
            } else { opening_call.await };
            let (call, classifier) = opened.map_err(|e| {
                drop(conversation.take());
                if strict { strict::fatal(self.id, 503, "runtime_transport_unavailable") }
                else { GatewayError::with_status(503, format!("提供商插件不可用：{e}")) }
            })?;
            let workbuddy_failure = workbuddy_failure.map(|owner| owner.bind(classifier));
            let id = call.id;
            let mut events = call.events;
            // head 前取消也必须把流清理完，不能先释放宿主使用凭证。
            let mut opening = Some(ErrorBodyScope {
                host: host.clone(), id, abort_on_drop: true, lease: Some(lease.clone()),
                conversation: conversation.take(),
            });

            // ── 等 head：这段时间里插件在做真正的上游请求 ────────────────
            // 超时用「等响应头」那份预算（设置页「请求超时」第二项）：
            // 有状态家在这一步要跑完 round + turn 的首帧，比无状态家更久，
            // 但它仍是「客户端还没收到任何内容」的阶段。
            //
            // ── 为什么这里等的是「第一条事件」而不是「head 帧」──────────
            // 插件可能在发 head **之前**就失败（凭证缺失、上游连不上），
            // 那时它给的是最终应答或 chunk（错误体）。只盯 head 会让网关
            // 白等满整个超时，然后报一句「超时」—— 而真正的原因就在通道里。
            let budget = Duration::from_millis(crate::server::config::timeout_settings().headers_ms());
            let receive = tokio::time::timeout(budget, events.recv());
            let received = if strict || host.options.wasm.is_some() || host.options.script {
                if let Some(token) = telemetry.cancel_token() {
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => {
                            if let Some(scope) = &mut opening { scope.close_conversation(); }
                            return Err(crate::server::core::upstream::cancellation::cancelled_error());
                        }
                        result = receive => result,
                    }
                } else { receive.await }
            } else { receive.await };
            let first = match received {
                Ok(Some(event)) => event,
                // 通道关了：宿主清表（进程没了）
                Ok(None) => {
                    if let Some(scope) = &mut opening { scope.close_conversation(); }
                    host.close_stream(id);
                    return Err(GatewayError::with_status(
                        502,
                        "提供商插件在给出响应头之前退出",
                    ));
                }
                Err(_) => {
                    // 超时：取消掉这条调用，否则插件会一直跑到上游自己超时，
                    // 而客户端早就拿到错误了 —— 那份上游连接是白占的。
                    if let Some(scope) = &mut opening { scope.close_conversation(); }
                    host.abort(id).await;
                    host.close_stream(id);
                    return Err(GatewayError::with_status(
                        if strict { 504 } else { 502 },
                        format!("等待上游响应头超时（{}秒）", budget.as_secs()),
                    ));
                }
            };

            let mut head = match first {
                super::StreamEvent::Head(head) => head,
                // 与控制面还原同一状态/业务码；只有显式 provider_http 才交分类器。
                super::StreamEvent::Done(Err(error)) => {
                    if let Some(scope) = opening.take() { scope.finish(); }
                    host.close_stream(id);
                    if strict {
                        if let Some((status, detail)) = strict::private_control(&error) {
                            let class = self.classify_error_async(status, &detail).await;
                            return Err(strict::conversation(self.id, status, class, &detail, None));
                        }
                        return Err(rpc_error(self.id, error, proto::methods::gateway::CONVERSATION));
                    }
                    let provider_http = super::errors::control_error(&error).is_some();
                    let mut failure = rpc_error(self.id, error.clone(), proto::methods::gateway::CONVERSATION);
                    if provider_http {
                        // 现有分类器收归一化 {code: 上游数字码, message}，扩展语义另放字段。
                        let mut detail = serde_json::json!({
                            "message": failure.message,
                            "code": failure.upstream_code.map(Value::from).unwrap_or(Value::Null),
                            "providerCode": failure.code,
                            "upstreamCode": failure.upstream_code,
                        });
                        if let Some(Value::Object(metadata)) = error.code.as_deref()
                            .and_then(|code| code.strip_prefix("provider_http:"))
                            .and_then(|payload| serde_json::from_str::<Value>(payload).ok())
                        {
                            if let Some(reset_at) = metadata.get("resetAt").and_then(Value::as_i64) {
                                detail["resetAt"] = Value::from(reset_at);
                            }
                            for key in ["signIn", "credentialScope"] {
                                if let Some(value) = metadata.get(key).and_then(Value::as_str) {
                                    detail[key] = Value::String(value.to_string());
                                }
                            }
                        }
                        let status = failure.status_code as u16;
                        let class = self.classify_error_async(status, &detail).await;
                        let mut classified = conversation_error(status, class.clone(), &detail);
                        if matches!(class, UpstreamErrorClass::Fatal { .. })
                            && failure.code.as_deref().is_some_and(|c| matches!(
                                c,
                                "account_model_unavailable" | "account_model_permissions_unknown" | "model_not_available_for_account"
                            ))
                            && !failure.message.trim().is_empty()
                        {
                            classified.message = failure.message.clone();
                        }
                        classified.code = failure.code;
                        classified = classified.with_optional_code(failure.upstream_code);
                        classified.plugin_metadata = failure.plugin_metadata;
                        if classified.retry_after_secs.is_none() { classified.retry_after_secs = failure.retry_after_secs; }
                        failure = classified;
                    }
                    return Err(failure);
                }
                super::StreamEvent::Done(Ok(_)) => {
                    if let Some(scope) = opening.take() { scope.finish(); }
                    host.close_stream(id);
                    return Err(GatewayError::with_status(
                        502,
                        "插件在没有给出响应头的情况下结束了会话转发",
                    ));
                }
                super::StreamEvent::Failed(message) => {
                    if let Some(scope) = &mut opening { scope.close_conversation(); }
                    host.close_stream(id);
                    return Err(if strict { strict::fatal(self.id, 502, "runtime_stream_interrupted") }
                        else { GatewayError::with_status(502, message) });
                }
                // 先到的居然是正文：协议要求先 head，但把它当「状态码 200」
                // 继续处理比报错有用 —— 少一帧头不至于让整条流作废。
                super::StreamEvent::Chunk(_) if strict => {
                    if let Some(scope) = &mut opening { scope.close_conversation(); }
                    return Err(GatewayError::with_status(502, "辅助程序在真实响应头之前发送正文，未猜测成功"));
                }
                super::StreamEvent::Chunk(bytes) => {
                    let status = 200;
                    let conversation = opening.take().and_then(ErrorBodyScope::handoff_conversation);
                    return execution
                        .finish_stream(id, status, stream, events, Some(bytes), wire_model, telemetry, None, lease, conversation, workbuddy_failure, prepared_tools.and_then(|prepared| prepared.context))
                        .await;
                }
            };

            let mut observed_protocol: Option<String> = None;
            head.headers.retain(|name, value| {
                if name.eq_ignore_ascii_case("x-agent2api-upstream-protocol") {
                    if !value.trim().is_empty() {
                        observed_protocol = Some(value.clone());
                    }
                    false
                } else {
                    true
                }
            });
            if let Some(protocol) = observed_protocol.as_deref() {
                telemetry.note_upstream_protocol(protocol);
            }
            let conversation = opening.take().and_then(ErrorBodyScope::handoff_conversation);
            execution.finish_stream(id, head.status, stream, events, None, wire_model, telemetry, Some(head.headers), lease, conversation, workbuddy_failure, prepared_tools.and_then(|prepared| prepared.context))
                .await
        })
    }

    fn retry_advice(&self, _error_body: &Value, _attempt: usize, _budget: usize) -> Option<RetryAdvice> {
        // 真正的实现在 [`Self::retry_advice_async`]（同步签名没法 await）。
        // 同步版返回 None = 不退避：编排层还有 `transient_retry_advice` /
        // `fallback_retry_advice` 两层通用兜底，不会因此丢掉重试能力。
        None
    }

    fn retry_advice_async<'a>(
        &'a self,
        error_body: &'a Value,
        attempt: usize,
        budget: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<RetryAdvice>> + Send + 'a>> {
        Box::pin(async move {
            let mut params = self.base();
            params.insert("body".into(), error_body.clone());
            params.insert("attempt".into(), Value::from(attempt));
            params.insert("budget".into(), Value::from(budget));
            let value = match self
                .control(proto::methods::gateway::RETRY_ADVICE, Value::Object(params))
                .await
            {
                Ok(value) => value,
                // 问不到 = 不重试。与「这家不声明」同一处置，安全方向。
                Err(_) => return None,
            };
            if value.is_null() {
                return None;
            }
            serde_json::from_value::<proto::RetryAdvice>(value)
                .ok()
                .map(|advice| RetryAdvice {
                    delay_ms: advice.delay_ms,
                    reason: if strict::applies(self.id) { "提供商建议等待后重试".to_string() } else { advice.reason },
                })
        })
    }

    fn retry_decision_async<'a>(
        &'a self,
        status: u16,
        error_body: &'a Value,
        attempt: usize,
        budget: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = RetryDecision> + Send + 'a>> {
        Box::pin(async move {
            let mut params = self.base();
            params.insert("status".into(), Value::from(status));
            params.insert("body".into(), error_body.clone());
            params.insert("attempt".into(), Value::from(attempt));
            params.insert("budget".into(), Value::from(budget));
            let method = crate::server::core::providers::retry::RETRY_DECISION_METHOD;
            match self.control(method, Value::Object(params)).await {
                Ok(value) => {
                    let decision = serde_json::from_value(value).unwrap_or_else(|_| RetryDecision::Stop {
                        reason: "提供商插件返回的重试决定无法解析，停止本次请求".to_string(),
                    });
                    if strict::applies(self.id) { strict::retry_decision(decision) } else { decision }
                }
                Err(error) if error.status_code == 501 => {
                    match self.retry_advice_async(error_body, attempt, budget).await {
                        Some(advice) => RetryDecision::Retry {
                            delay_ms: advice.delay_ms,
                            reason: advice.reason,
                        },
                        None => RetryDecision::Default,
                    }
                }
                Err(error) => RetryDecision::Stop {
                    reason: format!("提供商插件无法给出重试决定，停止本次请求：{}", error.message),
                },
            }
        })
    }

    fn reasoning_patch(&self, _level: &str, _model: &str, _body: &Value) -> ReasoningPatch {
        // 真正的实现在 [`Self::reasoning_patch_async`]。同步版 Skip = 不注入
        // （body 一个字节不动），是安全兜底。
        ReasoningPatch::Skip { reason: "插件 provider 的档位翻译要走异步入口" }
    }

    fn build_login_url(&self) -> Option<(String, String)> {
        // 同步版无法走 RPC（要 await）。真正的实现在
        // [`Self::build_login_url_async`]，`core::login` 已改为调那个。
        None
    }

    fn build_login_url_async<'a>(
        &'a self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Option<(String, String)>> + Send + 'a>,
    > {
        Box::pin(async move {
            let start = self.login_start_async().await?;
            // `flow` 就是回调侧要比对的 state（插件自己生成、自己保管）
            Some((start.url, start.flow))
        })
    }

    /// 完整的登录启动信息：**保留 `poll_interval_ms`** —— 它是「等回调」与
    /// 「自己轮询」两种流程的唯一判据（见 `ProviderAdapter::login_start_async`
    /// 的说明）。
    fn login_start_async<'a>(
        &'a self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Option<agent2api_provider_protocol::LoginStart>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            self.build_login_flow_with_options(serde_json::json!({})).await.ok().flatten()
        })
    }

    fn build_login_flow_with_options<'a>(
        &'a self,
        options: Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<proto::LoginStart>, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.run_login_flow_start(options, None).await
        })
    }

    fn build_login_flow_with_options_cancellable<'a>(
        &'a self,
        options: Value,
        cancel: tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<proto::LoginStart>, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.run_login_flow_start(options, Some(cancel)).await
        })
    }

    /// 轮询一次登录进度（轮询型流程：授权回调在上游域名终结，永远不回到本机）。
    fn login_poll_async<'a>(
        &'a self,
        flow: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<proto::LoginPoll, GatewayError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            // 轮询本身要出网（问上游「授权完了没」），用网络超时
            let params = serde_json::json!({ "provider": self.id, "flow": flow });
            let value = self
                .network(proto::methods::gateway::LOGIN_POLL, params)
                .await?;
            let poll = serde_json::from_value::<proto::LoginPoll>(value).map_err(|e| {
                if strict::applies(self.id) { strict::fatal(self.id, 502, "runtime_protocol_error") }
                else { GatewayError::with_status(502, format!("插件返回的登录进度无法解析：{e}")) }
            })?;
            Ok(if strict::applies(self.id) { strict::login_poll(poll) } else { poll })
        })
    }

    fn normalize_account<'a>(
        &'a self,
        _store: &'a AccountStore,
        input: proto::NormalizeInput,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<proto::NormalizedAccount, GatewayError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            // 探活可能要出网（取昵称 / 验令牌），所以用宽超时
            let params = serde_json::to_value(&input).map_err(|e| {
                if strict::applies(self.id) { GatewayError::bad_request("添加账号的参数无法序列化，原始诊断已隐藏") }
                else { GatewayError::with_status(400, format!("添加账号的参数无法序列化：{e}")) }
            })?;
            let value = self
                .network(proto::methods::gateway::ACCOUNT_NORMALIZE, params)
                .await?;
            serde_json::from_value::<proto::NormalizedAccount>(value).map_err(|e| {
                if strict::applies(self.id) { strict::fatal(self.id, 502, "runtime_protocol_error") }
                else { GatewayError::with_status(502, format!("插件返回的账号形状不对：{e}")) }
            })
        })
    }

    /// 轮询型登录拿到账号后落库：与回调型共用 [`Self::save_login_account`]。
    ///
    /// ── 为什么必须共用 ──────────────────────────────────────────
    /// 两条路（回调换码 / 轮询取账号）都以 `NormalizedAccount` 收尾，落库规则
    /// （id 取 identity、名字取 `public.name`、插件账号走 `plugin_upsert_account`）
    /// 只能有一份 —— 分叉的症状是「网页登录的账号与手动添加的账号在列表里
    /// 长得不一样」。
    fn persist_login_account(
        &self,
        account: &proto::NormalizedAccount,
    ) -> Result<String, GatewayError> {
        self.save_login_account(account)
    }

    fn persist_login_account_with_proxy(
        &self,
        account: &proto::NormalizedAccount,
        proxy: Option<&Value>,
    ) -> Result<String, GatewayError> {
        self.save_login_account_with_proxy(account, proxy)
    }

    fn login_callback_poll_async<'a>(
        &'a self,
        store: &'a AccountStore,
        callback: proto::LoginCallback,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<proto::LoginPoll>, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.login_callback_result_async(store, callback).await.map(|result| result.map(|result| result.poll))
        })
    }

    fn login_callback_result_async<'a>(
        &'a self,
        _store: &'a AccountStore,
        callback: proto::LoginCallback,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<
            Output = Result<Option<crate::server::core::login::LoginCallbackResult>, GatewayError>,
        > + Send + 'a>,
    > {
        Box::pin(async move {
            let params = serde_json::json!({
                "provider": self.id,
                "flow": callback.flow,
                "code": callback.code,
                "url": callback.url,
            });
            let value = self.network(proto::methods::gateway::LOGIN_CALLBACK, params).await?;
            let mut result: crate::server::core::login::LoginCallbackResult = serde_json::from_value(value).map_err(|_| {
                GatewayError::with_status(502, "插件返回的登录结果无法解析")
            })?;
            if strict::applies(self.id) { result.poll = strict::login_poll(result.poll); }
            Ok(Some(result))
        })
    }

    fn login_cancel_async<'a>(
        &'a self,
        flow: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let params = serde_json::json!({ "provider": self.id, "flow": flow });
            self.control(proto::methods::gateway::LOGIN_CANCEL, params).await.map(|_| ())
        })
    }

    fn exchange_login_code<'a>(
        &'a self,
        store: &'a AccountStore,
        code: &'a str,
        state: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // 旧调用方既可能传裸 code，也可能传整条 URL。新回调通道显式保留
            // 两份，避免标准 code 提取后丢掉 state 或厂商附加参数。
            let credential = url::Url::parse(code).ok().and_then(|url| {
                url.query_pairs().find(|(key, _)| key == "code" || key == "authorization_code")
                    .map(|(_, value)| value.into_owned())
            }).unwrap_or_else(|| code.to_string());
            let callback = proto::LoginCallback { flow: state.to_string(), code: credential, url: code.to_string() };
            match self.login_callback_poll_async(store, callback).await? {
                Some(proto::LoginPoll::Done { account }) => self.save_login_account(&account),
                Some(proto::LoginPoll::Failed { message }) => Err(GatewayError::with_status(400, message)),
                // 旧 String API 无法表达 pending；新路由一律走 callback-poll API。
                Some(proto::LoginPoll::Pending { .. }) | None => Err(GatewayError::with_status(
                    502, "插件尚未完成登录回调，请继续轮询登录任务",
                )),
            }
        })
    }

    /// 插件签到：`checkin.claim` RPC → 翻成 `{success, msg}`。
    ///
    /// ── 为什么在这里翻译而不是让插件直接给那个形状 ────────────────
    /// 协议里的 `CheckinReport` 有六档 outcome（`claimed` / `done` /
    /// `ineligible` / `inactive` / `captcha` / `failed`），比内置家那个
    /// 两字段形状**多一层语义**（「今天已签过」与「刚签到」必须分开：前者
    /// 不写 `checkinAt` 以外的状态，后者要播报积分）。网关侧把它们折成
    /// `{success, msg}` 时仍保留 outcome，Done 用 alreadyCompleted 表达，
    /// 完成判定与签到记录据此区分本次领取、已领取和无活动。
    fn checkin_claim<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>,
    > {
        self.checkin_claim_with_options(store, account_id, false)
    }

    fn plugin_account_view<'a>(
        &'a self,
        secret: &'a Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let mut params = self.base();
            params.insert("secret".into(), secret.clone());
            self.control(proto::methods::gateway::ACCOUNT_VIEW, Value::Object(params)).await
        })
    }

    fn checkin_claim_with_options<'a>(
        &'a self,
        store: &'a AccountStore,
        account_id: &'a str,
        manual: bool,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>,
    > {
        let (waiter, pending) = super::wasm::checkin_call::Waiter::new(self.id, account_id, NETWORK_TIMEOUT);
        Box::pin(waiter.wait(async move {
            let mut params = self.base();
            params.insert("account".into(), Value::String(account_id.to_string()));
            params.insert("manual".into(), Value::Bool(manual));
            let mut params = Value::Object(params);
            super::account_egress::apply(&mut params)?;
            let execution = self.execution().await?;
            let value = if execution.host.options.wasm.is_some() {
                let lease = execution.lease.clone().or_else(|| execution.host.activity.acquire())
                    .ok_or_else(|| super::activity::AvailabilityError::Unavailable.gateway())?;
                match pending.run(execution.host.clone(), lease, params, NETWORK_TIMEOUT).await? {
                    super::wasm::checkin_call::CallResult::Ordinary(value) => value,
                    super::wasm::checkin_call::CallResult::Unknown(settlement) => return Ok(settlement.claim()),
                }
            } else {
                let timeout = if self.host.options.script { Duration::from_secs(600) } else { NETWORK_TIMEOUT };
                self.call(proto::methods::gateway::CHECKIN_CLAIM, params, timeout).await?
            };
            let retry_at = value.get("retryAt").cloned();
            let checkin_now = crate::server::logging::now_ms();
            let checkin_until = (self.host.options.script || self.host.options.wasm.is_some())
                .then(|| effective_rolling_until(checkin_now, value.get("until").and_then(Value::as_i64), self.host.options.wasm.is_some()))
                .flatten();
            let details = value.get("details").cloned();
            let catalog = value.get("catalog").cloned();
            let refresh_catalog = value.get("catalogRefreshRequired").and_then(Value::as_bool) == Some(true);
            let report: proto::CheckinReport = serde_json::from_value(value).map_err(|e| {
                if strict::applies(self.id) { strict::fatal(self.id, 502, "runtime_protocol_error") }
                else { GatewayError::with_status(502, format!("插件返回的签到结果无法解析：{e}")) }
            })?;
            let (success, default_message) = match report.outcome {
                proto::CheckinOutcome::Claimed => (true, "签到成功"),
                proto::CheckinOutcome::Done => (false, "今天已经签过了"),
                proto::CheckinOutcome::Ineligible => (false, "该账号不参与签到"),
                proto::CheckinOutcome::Inactive => (false, "当前没有可领的活动"),
                proto::CheckinOutcome::Captcha => {
                    (false, "上游要求验证码，请到官方客户端手动签到")
                }
                proto::CheckinOutcome::Failed => (false, "签到失败"),
            };
            let message = if strict::applies(self.id) { default_message } else { report
                .message
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or(default_message) };
            let mut claim = serde_json::json!({
                "success": success,
                "alreadyCompleted": report.outcome == proto::CheckinOutcome::Done,
                "msg": message,
                "outcome": format!("{:?}", report.outcome).to_lowercase(),
                "credit": report.credit,
                "streak": report.streak,
            });
            if let Some(retry_at) = retry_at {
                claim["retryAt"] = retry_at;
            }
            if self.host.options.script || self.host.options.wasm.is_some() {
                let completed = matches!(report.outcome, proto::CheckinOutcome::Claimed | proto::CheckinOutcome::Done);
                let now = crate::server::logging::now_ms();
                let mut daily = serde_json::json!({
                    "at": now, "completed": completed, "completedCount": u8::from(completed),
                    "totalCount": 1, "sourcesComplete": true,
                    "status": format!("{:?}", report.outcome).to_lowercase(), "message": message,
                });
                if let Some(until) = checkin_until {
                    daily["kind"] = serde_json::json!("rolling");
                    daily["until"] = serde_json::json!(until);
                    claim["until"] = serde_json::json!(until);
                }
                claim["dailyCheckin"] = daily.clone();
                if let Err(message) = store.plugin_set_ledger(account_id, "dailyCheckin", &daily) {
                    crate::server::logging::verbose("[Checkin]", &message);
                }
            }
            if !strict::applies(self.id) {
                if let Some(details) = details {
                    if let Some(results) = details.get("results").and_then(Value::as_array) {
                        claim["results"] = Value::Array(results.clone());
                        if self.host.options.wasm.is_none()
                            && crate::server::core::providers::zcode::region::Region::from_provider_id(self.id).is_some() {
                            for row in results {
                                if row.get("success").and_then(Value::as_bool) == Some(true)
                                    || row.get("alreadyCompleted").and_then(Value::as_bool) == Some(true)
                                {
                                    let plan = row.get("planId").and_then(Value::as_str).unwrap_or("");
                                    let at = row.get("claimedAt").and_then(Value::as_i64)
                                        .filter(|at| *at > 0).unwrap_or_else(crate::server::logging::now_ms);
                                    if !plan.is_empty() && !store.mark_zcode_claim(account_id, plan, at) {
                                        crate::server::logging::verbose("[Checkin]", "套餐领取明细未能落盘");
                                    }
                                }
                            }
                        }
                    }
                    if let Some(state) = details.get("dailyCheckin").filter(|state| state.is_object()) {
                        let normalized = normalize_daily_checkin_state(checkin_now, state);
                        claim["dailyCheckin"] = normalized.clone();
                        if let Err(message) = store.plugin_set_ledger(account_id, "dailyCheckin", &normalized) {
                            crate::server::logging::verbose("[Checkin]", &message);
                        }
                    }
                }
            }
            if self.host.options.wasm.is_some() && matches!(report.outcome, proto::CheckinOutcome::Claimed | proto::CheckinOutcome::Done) {
                if let Some(list) = catalog.and_then(|value| serde_json::from_value::<proto::ModelList>(value).ok()).filter(|list| list.meta.remote) {
                    if super::wasm::catalog::enabled(self.id) {
                        if let Err(error) = super::wasm::catalog::save(self.id, account_id, serde_json::to_value(list).unwrap_or(Value::Null)) {
                            claim["catalogWarning"] = Value::String(error.message);
                        }
                    } else { super::rpc_cache::set_remote(self.id, list); }
                    crate::server::core::providers::adapter::seed_hidden_visibility_defaults();
                } else if refresh_catalog {
                    let outcome = self.refresh_models(store, account_id, true).await;
                    if !outcome.refreshed { claim["catalogWarning"] = Value::String("套餐已领取，但模型目录尚未刷新".into()); }
                }
            }
            Ok(claim)
        }))
    }

    /// 插件领取：`claim` RPC，结果原样透给调用方。
    fn claim<'a>(
        &'a self,
        _store: &'a AccountStore,
        account_id: &'a str,
        claim: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let mut params = self.base();
            params.insert("account".into(), Value::String(account_id.to_string()));
            params.insert("claim".into(), Value::String(claim.to_string()));
            if self.id == "doubaowork" && self.metadata().host.options.wasm.is_some() {
                let execution = self.execution().await?;
                return execution.host.call_wasm_doubao_rewards(Value::Object(params), NETWORK_TIMEOUT).await
                    .map_err(|error| rpc_error(self.id, error, proto::methods::gateway::CLAIM));
            }
            self.network(proto::methods::gateway::CLAIM, Value::Object(params))
                .await
        })
    }

    /// 插件领取状态：`claim.status` RPC（只读，结果原样透出）。
    fn claim_status<'a>(
        &'a self,
        _store: &'a AccountStore,
        account_id: &'a str,
        refresh: bool,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let mut params = self.with_account(account_id);
            if refresh {
                if let Some(object) = params.as_object_mut() {
                    object.insert("refresh".into(), Value::Bool(true));
                }
            }
            if self.id == "doubaowork" && self.metadata().host.options.wasm.is_some() {
                let execution = self.execution().await?;
                params["claim"] = Value::String(String::new());
                return execution.host.call_wasm_doubao_rewards(params, NETWORK_TIMEOUT).await
                    .map_err(|error| rpc_error(self.id, error, proto::methods::gateway::CLAIM_STATUS));
            }
            self.network(proto::methods::gateway::CLAIM_STATUS, params)
                .await
        })
    }
}

/// 把插件的 `UpstreamKind` 映射到网关的 `UpstreamResponse`。
///
/// ── 为什么这个映射必须穷举 ──────────────────────────────────
/// 漏一个变体在 `panic=abort` 下是编译期错误（穷举 match 会拦住），
/// 所以这里刻意不写 `_ =>` 兜底 —— 将来加协议时编译器会提醒。
pub(crate) fn upstream_response(kind: proto::UpstreamKind) -> UpstreamResponse {
    match kind {
        proto::UpstreamKind::Chat => UpstreamResponse::Chat,
        proto::UpstreamKind::Anthropic => UpstreamResponse::Anthropic,
        proto::UpstreamKind::Ndjson => UpstreamResponse::AiSdkNdjson,
        proto::UpstreamKind::Gemini => UpstreamResponse::AntigravityGemini,
        proto::UpstreamKind::ChatglmSnapshot => UpstreamResponse::ChatglmSnapshot,
    }
}

/// 把插件的 `ErrorClass` 映射到网关的 `UpstreamErrorClass`。
///
/// ── 两边的形状刻意一致 ──────────────────────────────────────
/// 协议里的四档与网关的四档是**同一套语义**（那是编排层唯一认识的四档，
/// 见 `ProviderAdapter::classify_error` 的说明）。这里只做字段搬运。
fn upstream_error_class(class: proto::ErrorClass) -> UpstreamErrorClass {
    match class {
        proto::ErrorClass::QuotaLimited { reset_at, message, upstream_code, status } => {
            UpstreamErrorClass::QuotaLimited { reset_at, message, upstream_code, status }
        }
        proto::ErrorClass::TokenExpired { message } => {
            UpstreamErrorClass::TokenExpired { message }
        }
        proto::ErrorClass::ContentBlocked { status, message, upstream_code } => {
            UpstreamErrorClass::ContentBlocked { status, message, upstream_code }
        }
        proto::ErrorClass::Fatal { status, message, upstream_code } => {
            UpstreamErrorClass::Fatal { status, message, upstream_code }
        }
    }
}

impl RpcAdapter {
    /// 把登录回调产出的账号落库。
    ///
    /// ── 为什么 id 由插件给 ──────────────────────────────────────
    /// 插件在登录完成时已经算出了稳定身份（uid / 邮箱 / 设备码）。用那个做
    /// id 才能让「同一账号登录两次」被识别成更新而不是新增 —— 而网关不知
    /// 道任何一家的身份规则。
    fn save_login_account(&self, account: &proto::NormalizedAccount) -> Result<String, GatewayError> {
        self.save_login_account_with_proxy(account, None)
    }

    fn save_login_account_with_proxy(
        &self,
        account: &proto::NormalizedAccount,
        proxy: Option<&Value>,
    ) -> Result<String, GatewayError> {
        let Some(store) = crate::server::core::account_store::plugin_accounts::shared() else {
            return Err(GatewayError::with_status(
                503,
                "账号库尚未就绪，无法保存登录结果",
            ));
        };
        let id = account.identity.clone();
        let name = account
            .public
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(self.label);
        let (record, _) = store
            .plugin_upsert_account_with_source_and_proxy(
                &id, self.id, name, &account.secret, &account.public, account.desktop, "plugin", proxy,
            )
            .map_err(|message| {
                if strict::applies(self.id) { GatewayError::with_status(500, "保存提供商登录结果失败，原始诊断已隐藏") }
                else { GatewayError::with_status(500, message) }
            })?;
        Ok(record.get("id").and_then(Value::as_str).unwrap_or(&id).to_string())
    }

    /// head 已到之后的三条分支：错误状态 / 非流式聚合 / 流式交出去。
    ///
    /// ── 为什么单独一个函数 ──────────────────────────────────────
    /// 这三条分支都要先拿到 head，而 head 可能来自「正常的第一条事件」或
    /// 「先到的正文」（见 `forward_conversation` 的说明）。把分支放在一处，
    /// 两条入口就不会各写一份 —— 那种分叉的症状是「某一种到达顺序下
    /// 错误处理被跳过」。
    async fn finish_stream(
        &self,
        id: i64,
        status: u16,
        stream: bool,
        events: super::StreamEvents,
        pending: Option<Vec<u8>>,
        wire_model: String,
        telemetry: &Arc<RequestTelemetry>,
        response_headers: Option<std::collections::BTreeMap<String, String>>,
        lease: Arc<super::activity::UsageLease>,
        mut conversation: Option<ConversationOwner>,
        workbuddy_failure: Option<super::stream::workbuddy::Owner>,
        tool_context: Option<crate::server::core::upstream::web_tools::Context>,
    ) -> Result<ForwardOutcome, GatewayError> {
        let workbuddy = workbuddy_failure.is_some();
        // ── 失败状态：先收齐正文再分类（与内置家的门控同一处置）────────
        // `status >= 400` 时插件仍会推 chunk（那是错误体的字节），但客户端
        // 要的是一份**完整的** JSON 错误，而不是一段 SSE。
        if status >= 400 {
            drop(conversation.take());
            let scope = ErrorBodyScope {
                host: self.host.clone(), id, abort_on_drop: true, lease: Some(lease.clone()), conversation: None,
            };
            let mut error_private = None;
            let collected = match collect(self.id, &self.host, id, events, pending, telemetry, &mut error_private).await {
                Ok(bytes) => {
                    scope.finish(); // 已收到正常终态，只清登记，不额外 abort。
                    bytes
                }
                Err(error) => {
                    scope.abort().await;
                    if strict::applies(self.id) && telemetry.is_cancelled() {
                        return Err(crate::server::core::upstream::cancellation::cancelled_error());
                    }
                    if let Some((error_status, detail)) = error_private {
                        let error_status = if matches!(status, 499 | 504) { status }
                            else if matches!(error_status, 499 | 504) { error_status }
                            else if status == 556 { status } else { error_status };
                        let class = self.classify_error_async(error_status, &detail).await;
                        return Err(strict::conversation(self.id, error_status, class, &detail, response_headers.as_ref()));
                    }
                    if strict::applies(self.id) && (matches!(status, 499 | 504)
                        || status == 556 && !matches!(error.status_code, 499 | 504)) {
                        let code = if status == 556 { proto::WireError::LOCAL_PRECONDITION } else { "runtime_stream_interrupted" };
                        return Err(strict::fatal(self.id, status, code));
                    }
                    if let Some(owner) = workbuddy_failure {
                        let mut error = error;
                        if telemetry.is_cancelled() {
                            error = crate::server::core::upstream::cancellation::cancelled_error();
                        } else if matches!(status, 499 | 504) {
                            error = GatewayError::with_status(i32::from(status), error.message);
                        } else if error.code.is_none() {
                            error.code = Some("runtime_stream_interrupted".into());
                        }
                        return Err(owner.finish(error).await);
                    }
                    return Err(error);
                }
            };
            let text = String::from_utf8_lossy(&collected);
            let error = match serde_json::from_str::<Value>(&text) {
                Ok(value) => value,
                // 不是 JSON：把原文塞进 message，分类器仍能按文案判（各家的
                // 错误页形态不同，逐家解析没有意义）。
                Err(_) => Value::String(text.to_string()),
            };
            if let Some(owner) = workbuddy_failure {
                return Err(owner.finish(super::errors::workbuddy_stream::response(status, &error)).await);
            }
            // 分类走同一个 RPC 入口（插件知道自己的业务码含义）。
            let class = self.classify_error_async(status, &error).await;
            if strict::applies(self.id) {
                return Err(strict::conversation(self.id, status, class, &error, response_headers.as_ref()));
            }
            let mut failure = conversation_error(status, class, &error);
            if failure.code.is_none() {
                if let Some(code) = error.get("code").or_else(|| error.get("providerCode"))
                    .or_else(|| error.pointer("/error/code")).and_then(Value::as_str)
                    .filter(|text| !text.is_empty() && text.len() <= 256)
                {
                    failure.code = Some(code.to_string());
                }
            }
            return Err(failure);
        }

        if self.id == "catpaw" && self.host.options.wasm.is_some()
            && (!(200..300).contains(&status) || response_headers.is_none()) {
            drop(conversation.take());
            return Err(GatewayError::with_status(502, "CatPaw 原响应头未确认，未以先到正文或非成功状态选择输出来源")
                .with_code("plugin_response_started"));
        }
        if let Some(owner) = &conversation { owner.select_output()?; }
        let strict = strict::applies(self.id);
        let bounded = strict || self.host.options.wasm.is_some() || tool_context.is_some();
        let failure = bounded.then(|| Arc::new(std::sync::Mutex::new(None)));
        let private_failure = strict.then(|| Arc::new(std::sync::Mutex::new(None)));
        let peek_initial_error =
            stream && !strict && !workbuddy && tool_context.is_none() && (200..300).contains(&status);
        let mut source = super::RpcStream::with_pending_deferred(
            self.id,
            self.host.clone(),
            id,
            events,
            pending,
            telemetry.clone(),
            failure.clone(),
            private_failure.clone(),
            lease,
            peek_initial_error,
        ).with_conversation(if stream { conversation.take() } else { None })
            .with_workbuddy(workbuddy_failure);
        if stream {
            source = source.with_idle_timeout(Duration::from_millis(
                crate::server::config::timeout_settings().stream_idle_ms(),
            ));
        }
        if peek_initial_error {
            if let Err(error) = source.peek_initial_inband_error().await {
                drop(source);
                if telemetry.is_cancelled() {
                    return Err(crate::server::core::upstream::cancellation::cancelled_error());
                }
                if error.code.as_deref() == Some("upstream_timeout") {
                    return Err(error);
                }
                return Err(self.classify_inband_stream_error(error).await);
            }
        }
        let source: futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>> = Box::pin(source);
        let has_tool_emulation = tool_context.is_some();
        let source = match tool_context {
            Some(context) => crate::server::core::upstream::web_tools::wrap(source, context, telemetry.clone(),
                failure.clone().ok_or_else(|| GatewayError::new("网页工具调用缺少可信终态观察"))?),
            None => source,
        };

        // ── 非流式：网关把帧聚合掉（插件恒按 stream:true 推）───────────
        // 客户端要不要流式是**网关**的事：非流式时网关自己聚合（与内置家
        // 同一份 `aggregate_frame_stream`）。插件作者因此只写一条路径，
        // 不必再实现一份「聚合成本」—— 两份规则迟早分叉，而症状是
        // 「流式与非流式的正文不一样」，极难排查。
        if !stream {
            let policy = crate::server::core::upstream::sse::FramePolicy::assembled(
                self.metadata().capabilities
                    .sse_model_rewrite
                    .then(|| crate::server::core::upstream::sse::ModelRewrite {
                        requested: wire_model,
                    }),
                self.metadata().capabilities.sse_strip_newline_chunks,
                crate::server::config::strip_newline_keepalive(),
            );
            let aggregated = crate::server::core::upstream::aggregate::aggregate_frame_stream(
                Box::pin(source),
                telemetry.clone(),
                policy,
            )
            .await;
            // 租约覆盖整个聚合 future；结束后先撤销，再做可能异步的错误分类。
            drop(conversation.take());
            // 输入流在聚合器丢弃 HTTP/业务元数据前保存错误；不重造聚合规则。
            if strict && telemetry.is_cancelled() {
                return Err(crate::server::core::upstream::cancellation::cancelled_error());
            }
            if strict && aggregated.as_ref().err().is_some_and(|error| error.message.starts_with("非流式响应超时(")) {
                return Err(strict::fatal(self.id, 504, "upstream_timeout"));
            }
            if workbuddy {
                if telemetry.is_cancelled() {
                    return Err(super::errors::workbuddy_stream::started(
                        crate::server::core::upstream::cancellation::cancelled_error()));
                }
                if let Some(error) = aggregated.as_ref().err().filter(|error| error.message.starts_with("非流式响应超时(")) {
                    return Err(super::errors::workbuddy_stream::started(
                        GatewayError::with_status(504, error.message.clone()).with_code("timeout")));
                }
            }
            let upstream = failure.and_then(|slot| {
                let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.take()
            });
            if let Some(error) = upstream {
                if workbuddy {
                    // 已由原流唯一Owner分类并尝试条件记账；包括未确认/取消，不再次RPC或冷却。
                    return Err(super::errors::workbuddy_stream::started(error));
                }
                if !strict {
                    // 标记响应已开始以禁止同请求重放/换号，但保留真实错误码以便编排层执行账号冷却/降级结算。
                    telemetry.note_transport_frame();
                    return Err(self.classify_inband_stream_error(error).await);
                }
                let private = private_failure.and_then(|slot| {
                    let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.take()
                });
                if strict::stopped(&error) || error.conversation_class.is_some() && private.is_none() {
                    return Err(strict::reproject(self.id, &error));
                }
                let status = u16::try_from(error.status_code).unwrap_or(502);
                let detail = strict::classification_input(&error, private.as_ref());
                let class = self.classify_error_async(status, &detail).await;
                let mut classified = strict::conversation(self.id, status, class, &detail, response_headers.as_ref());
                strict::preserve_retry(&mut classified, &error);
                return Err(classified);
            }
            // 流被 drop 时会 `close_stream` + abort（见 `RpcStream`）
            return match aggregated {
                Ok(done) => Ok(ForwardOutcome::Completion { body: done.body }),
                Err(error) => {
                    if self.host.options.wasm.is_some() || has_tool_emulation { return Err(error.with_code("plugin_response_started")); }
                    if strict { return Err(strict::reproject(self.id, &error)); }
                    Err(error)
                }
            };
        }

        Ok(ForwardOutcome::Stream { status, stream: Box::new(source) })
    }

    async fn classify_inband_stream_error(&self, error: GatewayError) -> GatewayError {
        let status = u16::try_from(error.status_code).unwrap_or(502);
        let mut detail = serde_json::json!({
            "message": error.message,
            "code": error.code,
            "providerCode": error.code,
            "upstreamCode": error.upstream_code,
        });
        if let Some(meta) = &error.plugin_metadata {
            if let Some(reset_at) = meta.reset_at {
                detail["resetAt"] = Value::from(reset_at);
            }
            if let Some(scope) = &meta.credential_scope {
                detail["credentialScope"] = Value::String(scope.clone());
            }
            if let Some(code) = &meta.provider_code {
                detail["providerCode"] = Value::String(code.clone());
            }
        }
        if let Some(reset_at) = error
            .code
            .as_deref()
            .and_then(|code| code.strip_prefix("provider_http:"))
            .and_then(|metadata| serde_json::from_str::<Value>(metadata).ok())
            .and_then(|metadata| metadata["resetAt"].as_i64())
        {
            detail["resetAt"] = Value::from(reset_at);
        }
        if let Some(secs) = error.retry_after_secs {
            detail["retryAfterSecs"] = Value::from(secs);
        }
        let class = self.classify_error_async(status, &detail).await;
        let mut classified = conversation_error(status, class, &detail);
        classified = classified.with_optional_code(error.upstream_code);
        if classified.code.is_none() {
            classified.code = error.code;
        }
        if classified.plugin_metadata.is_none() {
            classified.plugin_metadata = error.plugin_metadata;
        }
        if classified.retry_after_secs.is_none() {
            classified.retry_after_secs = error.retry_after_secs;
        }
        classified
    }
}

/// 把一批运行期字符串泄漏成 `&'static [&'static str]`。
///
/// ── 为什么需要它 ────────────────────────────────────────────
/// trait 的 `stream_refusal_finishes` / `stream_refusal_markers` 返回
/// `&'static [&'static str]`（内置家返回字面量）。插件给的是运行期数据。
/// 每次握手泄漏几十字节、一个适配器只做一次 —— 这是「不改 21 家签名」与
/// 「跨进程拿运行期数据」之间最小的代价。
fn leak_slice(values: Vec<String>) -> &'static [&'static str] {
    let leaked: Vec<&'static str> = values.into_iter().map(leak_str).collect();
    Box::leak(leaked.into_boxed_slice())
}

/// 单个字符串的泄漏版（见 [`leak_all`]）。
fn leak_str(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

/// 把网关解析好的出口转成线上形态。
///
/// ── 为什么不复用 `proxy_of` ──────────────────────────────────
/// 那个函数从**账号会话形态**里取（JSON），而 `forward_conversation` 拿到
/// 的是已经解析好的结构体（编排层在选路时就解好了）。多绕一趟 JSON 只会
/// 多一次可能失败的转换 —— 失败时静默降级成直连，而用户明明配了代理。
fn wire_proxy(proxy: ResolvedProxy) -> Result<Value, GatewayError> {
    crate::server::core::proxies::chain::wire_json(&proxy)
        .map_err(|message| GatewayError::with_status(502, message))
}

/// 从入站头取客户端会话标识（`x-session-id`）。
///
/// 归一化规则与内置家逐字一致（见 `catpaw::conversation::session_id_from_headers`）：
/// 空 / 超 256 字符一律当「没有会话 id」—— 超长 id 截断会让两个不同的
/// 客户端会话在前 256 位相同时碰撞，那比「没有会话」更坏。
fn session_of(headers: &HeaderMap) -> String {
    let value = headers
        .get("x-session-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .trim();
    if value.is_empty() || value.chars().count() > 256 {
        return String::new();
    }
    value.to_string()
}

/// 错误正文尚未正常收齐时，即使调用 Future 被 drop 也要取消 producer 并清登记。
pub(super) struct ErrorBodyScope {
    host: Arc<Host>,
    id: i64,
    abort_on_drop: bool,
    lease: Option<Arc<super::activity::UsageLease>>,
    conversation: Option<ConversationOwner>,
}

impl ErrorBodyScope {
    pub(super) fn new(host: Arc<Host>, id: i64, lease: Arc<super::activity::UsageLease>) -> Self {
        Self { host, id, abort_on_drop: true, lease: Some(lease), conversation: None }
    }

    pub(super) fn handoff(mut self) {
        self.abort_on_drop = false;
        self.id = 0; // 后续 RpcStream/ErrorBodyScope 接管正数 id，不能此刻清登记。
    }

    fn handoff_conversation(mut self) -> Option<ConversationOwner> {
        self.abort_on_drop = false;
        self.id = 0;
        self.conversation.take()
    }

    fn close_conversation(&mut self) { drop(self.conversation.take()); }

    fn finish(mut self) {
        self.close_conversation();
        self.abort_on_drop = false;
    }

    async fn abort(mut self) {
        self.close_conversation();
        self.abort_on_drop = false;
        let host = self.host.clone();
        let id = self.id;
        let lease = self.lease.take();
        let abort = crate::spawn_task(async move {
            let _lease = lease;
            host.abort(id).await;
            host.close_stream(id);
        });
        let _ = tokio::time::timeout(CONTROL_TIMEOUT, abort).await;
    }
}

impl Drop for ErrorBodyScope {
    fn drop(&mut self) {
        self.close_conversation();
        if self.id == 0 { return; }
        self.host.close_stream(self.id);
        if self.abort_on_drop {
            let host = self.host.clone();
            let id = self.id;
            let lease = self.lease.take();
            crate::spawn_task(async move {
                let _lease = lease;
                host.abort(id).await;
            });
        }
    }
}

/// 收齐失败响应的正文；只在 Done(Ok) 后返回，不把超限/中断的部分正文当完整响应。
async fn collect(
    provider: &str,
    host: &Arc<Host>,
    id: i64,
    mut events: super::StreamEvents,
    pending: Option<Vec<u8>>,
    telemetry: &RequestTelemetry,
    private_failure: &mut Option<(u16, Value)>,
) -> Result<Vec<u8>, GatewayError> {
    const MAX_ERROR_BODY_BYTES: usize = 1 << 20;
    let settings = crate::server::config::timeout_settings();
    let body = Duration::from_millis(settings.body_ms());
    let idle = Duration::from_millis(settings.stream_idle_ms());
    let started = tokio::time::Instant::now();
    let deadline = started + body;
    let mut idle_deadline = started + idle;
    let body_timeout = || GatewayError::with_status(
        if strict::applies(provider) { 504 } else { 502 }, format!("读取提供商错误响应体超时（{}秒）", body.as_secs()),
    );
    let idle_timeout = || GatewayError::with_status(
        if strict::applies(provider) { 504 } else { 502 }, format!("读取提供商错误响应体空闲超时（{}秒）", idle.as_secs()),
    );
    let token = telemetry.cancel_token();
    let cancelled = async move {
        match token {
            Some(token) => token.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(cancelled);
    let mut pending = pending.map(super::StreamEvent::Chunk);
    let mut out = Vec::new();
    loop {
        let event = tokio::select! {
            biased;
            _ = &mut cancelled => return Err(crate::server::core::upstream::cancellation::cancelled_error()),
            _ = tokio::time::sleep_until(deadline) => return Err(body_timeout()),
            _ = tokio::time::sleep_until(idle_deadline) => return Err(idle_timeout()),
            event = async {
                match pending.take() {
                    Some(event) => Some(event),
                    None => events.recv().await,
                }
            } => event,
        };
        match event {
            Some(super::StreamEvent::Chunk(bytes)) => {
                // 每个已消费 chunk（含 pending 首片）只还一次，绝不采信插件提供的 id/n。
                // credit 写帧独立完成；等待仍受总 deadline、数据空闲与取消保护。
                let n = bytes.len() + proto::FRAME_OVERHEAD_BYTES;
                let credit_host = host.clone();
                let credit = tokio::spawn(async move { credit_host.credit(id, n).await });
                if bytes.len() >= MAX_ERROR_BODY_BYTES.saturating_sub(out.len()) {
                    return Err(GatewayError::with_status(502, "提供商错误响应体达到 1 MiB 上限，已停止读取"));
                }
                if !bytes.is_empty() {
                    idle_deadline = tokio::time::Instant::now() + idle;
                }
                out.extend_from_slice(&bytes);
                tokio::select! {
                    biased;
                    _ = &mut cancelled => return Err(crate::server::core::upstream::cancellation::cancelled_error()),
                    _ = tokio::time::sleep_until(deadline) => return Err(body_timeout()),
                    _ = tokio::time::sleep_until(idle_deadline) => return Err(idle_timeout()),
                    result = credit => result.map_err(|_| GatewayError::with_status(
                        502, "提供商错误响应体额度归还任务中断",
                    ))?,
                }
            }
            Some(super::StreamEvent::Done(Ok(_))) => return Ok(out),
            Some(super::StreamEvent::Done(Err(error))) => {
                if strict::applies(provider) { *private_failure = strict::private_control(&error); }
                if provider == "workbuddy" && host.options.wasm.is_some() {
                    return Err(super::errors::workbuddy_stream::control(error));
                }
                return Err(rpc_error(provider, error, proto::methods::gateway::CONVERSATION));
            }
            Some(super::StreamEvent::Failed(message)) => {
                return Err(if strict::applies(provider) { strict::fatal(provider, 502, "runtime_stream_interrupted") }
                    else { GatewayError::with_status(502, message) });
            }
            None => return Err(GatewayError::with_status(502, "提供商错误响应体在终态之前中断")),
            // 重复 head / 空 chunk 不延长无数据保护；总 deadline 永不重置。
            Some(super::StreamEvent::Head(_)) => {}
        }
    }
}

/// 把「上游失败状态 + 分类结果」组装成网关错误。
///
/// ── 与编排层同一组装口径 ────────────────────────────────────
/// 见 `upstream::provider_loop` 的 `OutboundFailure` 构造：状态码取分类里
/// 那个（分类器可能把它改小，例如 402 → 429），文案原样用，上游码带上。
pub(super) fn conversation_error(status: u16, class: UpstreamErrorClass, body: &Value) -> GatewayError {
    let mut error = match &class {
        UpstreamErrorClass::QuotaLimited { status, message, upstream_code, .. }
        | UpstreamErrorClass::ContentBlocked { status, message, upstream_code }
        | UpstreamErrorClass::Fatal { status, message, upstream_code } => {
            let text = if message.is_empty() { describe_body(body) } else { message.clone() };
            GatewayError::with_status(i32::from(*status), text).with_optional_code(*upstream_code)
        }
        UpstreamErrorClass::TokenExpired { message } => {
            let text = if message.is_empty() { describe_body(body) } else { message.clone() };
            GatewayError::with_status(i32::from(status), text)
        }
    };
    if let UpstreamErrorClass::QuotaLimited { reset_at: Some(at), .. } = &class {
        error.retry_after_secs = u64::try_from(at.saturating_sub(crate::server::logging::now_ms())).ok().map(|ms| (ms + 999) / 1000);
    }
    error.conversation_class = Some(class);
    error
}

/// 错误体没有可读文案时的兜底（与内置家的 `上游返回 {status}: …` 同形态）。
fn describe_body(body: &Value) -> String {
    match body {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 从转发会话里取账号库主键；空串表示默认登录态。
///
/// 上游 `account.uid` 不一定等于账号主键，不能用它索引账号库。
fn account_id_of(account: &Value) -> String {
    account
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 从账号会话形态里取代理（转成线上形态）。
fn proxy_of(account: &Value) -> Result<Value, GatewayError> {
    if account.pointer("/proxy/source").and_then(Value::as_str) == Some("direct") { return Ok(Value::Null); }
    ResolvedProxy::from_json(account.get("proxy").unwrap_or(&Value::Null))
        .map_err(|message| GatewayError::with_status(502, message))?
        .map(wire_proxy).transpose().map(|proxy| proxy.unwrap_or(Value::Null))
}

/// 把客户端入站头转成协议里的 `BTreeMap<String, String>`。
///
/// ── 为什么要小写化 ──────────────────────────────────────────
/// 协议里约定头名小写（与 HTTP/2 一致）。插件按小写键查，网关按小写键给 ——
/// 两边各写一套大小写规则的下场是「插件收不到某个头」而没有任何报错。
fn headers_json(headers: &HeaderMap) -> Value {
    let mut map = serde_json::Map::new();
    for (name, value) in headers {
        if let Ok(text) = value.to_str() {
            map.insert(name.as_str().to_ascii_lowercase(), Value::String(text.to_string()));
        }
    }
    Value::Object(map)
}

#[cfg(test)]
mod rolling_until_tests {
    use super::*;

    #[test]
    fn effective_rolling_until_ignores_next_beijing_midnight() {
        let now_ms = chrono::DateTime::parse_from_rfc3339("2026-12-17T16:56:00+08:00")
            .unwrap()
            .timestamp_millis();
        let next_midnight_ms = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:00:00+08:00")
            .unwrap()
            .timestamp_millis();
        let rolling_24h_ms = chrono::DateTime::parse_from_rfc3339("2026-12-18T16:56:00+08:00")
            .unwrap()
            .timestamp_millis();

        assert_eq!(effective_rolling_until(now_ms, Some(next_midnight_ms), false), None);
        assert_eq!(effective_rolling_until(now_ms, Some(next_midnight_ms), true), None);
        assert_eq!(
            effective_rolling_until(now_ms, Some(rolling_24h_ms), false),
            Some(rolling_24h_ms)
        );
        assert_eq!(
            effective_rolling_until(now_ms, Some(rolling_24h_ms), true),
            Some(rolling_24h_ms)
        );
    }

    #[test]
    fn normalize_daily_checkin_state_strips_midnight_rolling_marker() {
        let at_ms = chrono::DateTime::parse_from_rfc3339("2026-12-17T08:30:00+08:00")
            .unwrap()
            .timestamp_millis();
        let next_midnight_ms = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:00:00+08:00")
            .unwrap()
            .timestamp_millis();
        let rolling_24h_ms = chrono::DateTime::parse_from_rfc3339("2026-12-18T08:30:00+08:00")
            .unwrap()
            .timestamp_millis();

        let midnight_state = serde_json::json!({
            "at": at_ms,
            "kind": "rolling",
            "until": next_midnight_ms,
            "completed": true,
            "completedCount": 1,
            "totalCount": 1,
            "sourcesComplete": true,
        });
        let normalized = normalize_daily_checkin_state(at_ms, &midnight_state);
        assert!(normalized.get("kind").is_none());
        assert!(normalized.get("until").is_none());

        let rolling_state = serde_json::json!({
            "at": at_ms,
            "kind": "rolling",
            "until": rolling_24h_ms,
            "completed": true,
            "completedCount": 1,
            "totalCount": 1,
            "sourcesComplete": true,
        });
        let kept = normalize_daily_checkin_state(at_ms, &rolling_state);
        assert_eq!(kept.get("kind").and_then(Value::as_str), Some("rolling"));
        assert_eq!(kept.get("until").and_then(Value::as_i64), Some(rolling_24h_ms));
    }
}
