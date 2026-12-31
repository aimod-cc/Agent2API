//! 对话转发主链路（对照 Node 版 workbuddy-upstream-client.mjs 的转发部分）。
//!
//! ── 一次转发的完整流程 ────────────────────────────────────────
//!   ① 去重排队：相同 body 的快速重试在代理内等前一个完成（防风控）
//!   ② 选谁去发：provider 轮询（候选链）→ 每家内部走账号选路循环
//!      （优先级 → 429 降级 → 11128 退避）→ 全失败才报错
//!   ③ 流式：SSE 透传（reasoning 帧合并）；非流式：内部流式聚合成 JSON
//!
//! ── 文件分工（单文件行数约定）────────────────────────────
//!   mod.rs          转发编排入口：去重槽位、SSE 透传流（ForwardStream）、
//!                   账号/provider 的展示辅助函数
//!   payload.rs      一次转发的输入（ProviderContext）+ 发送体选择（按 provider
//!                   的脱敏作用范围逐家决定用原始 body 还是处理副本）
//!   provider_loop.rs provider 轮询 + 账号选路循环 + 错误分类动作 + 退避重试
//!   rotate.rs       账号选路与 429 轮换：selectTargetAccount / 限额标记 /
//!                   429 与 provider 切换的结构化事件上报
//!   request.rs      传输层：请求发送、上游错误解析、追踪 id（**不认识 provider**）
//!   sse.rs          SSE reasoning 帧合并（跨 chunk 半行缓冲）+ usage 旁路提取
//!   aggregate.rs    非流式聚合（SSE → 完整 chat.completion）+ usage 旁路提取
//!   translate.rs    上游响应协议翻译（Anthropic / NDJSON / Gemini 三条翻译流）
//!                    ——ZCode 活动套餐、Command Code、Antigravity 三家各一台
//!   usage.rs        usage 旁路槽：token 用量 / 承载 provider+账号 / 尝试次数
//!
//! ── provider 差异去哪了（Agent2API 改造 W2b-T3）───────────────
//! 本目录**不含任何 provider 分支**：请求头/URL/system 注入/错误码判定/
//! token 刷新全在 `core::providers` 的适配器里（`workbuddy.rs`），
//! 本目录只通过 `ProviderAdapter` 契约（`providers::adapter`）使用它们。
//! 这里出现的 `ProviderKind` 只作**身份标识**使用（候选链的元素、
//! 日志里的 provider id、记账槽里的 provider 字段），没有任何
//! 「如果 provider 是 X 就怎么做」的分支 —— 各家 provider 在 `adapter_for`
//! 里都已接上真身适配器（那个 match 是穷举的，加新 kind 会在编译期被拦住），
//! 编排层不需要为任何一家写特判。
//!
//! ── 与 Node 版的两处结构差异（都是为了 Rust 的所有权模型）────
//!   1. Node 是「先 writeHead、再一边读上游一边写 res」的回调推进模式；
//!      Rust 侧必须一次性把 `Response` 交还给 axum，所以流式转发把
//!      「上游响应 + 合并器 + 在途槽位」打包成一个 `Stream`，由 axum 拉取。
//!      好处是**客户端断开自动传播**：响应体被 drop 时整条 Stream 被 drop，
//!      reqwest 的 `bytes_stream` 随之 drop，hyper 检测到 body 接收端消失后
//!      会直接 `close_read()` 关掉上游连接（详见 `ForwardStream` 的注释）。
//!   2. Node 的 `pipeSse` 在 res close 时 abort controller；Rust 侧不需要
//!      那个 controller —— drop 传播已经覆盖，且没有「忘了 abort」的风险。
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：本模块**绝不** unwrap/expect/panic。
//! SSE 流的中断（客户端断开、上游断开）是**正常路径**，一律用 Result/Option。

mod account_admission;
pub mod account_queue;
pub mod aggregate;
pub mod cancellation;
pub mod connections;
pub mod rate_limiter;
pub mod continuation;
mod image_tasks;
mod images;
pub mod image_compress;
mod multipart;
mod native_tools;
pub(crate) mod http_dns;
mod network_fallback;
pub mod refusal;
pub mod request;
pub mod stream_timing;
pub mod native;
mod native_payload;
mod payload;
mod stop_normalize;
mod parallel_exec;
mod parallel_loop;
mod provider_loop;
mod plugin_forward;
pub(crate) mod replay_guard;
pub(crate) mod retry_after;
mod rotate;
mod route_state;
mod route_context;
mod conversation_ids;
mod route_sticky;
pub use route_sticky::StickyEntryInfo;
pub mod sse;
pub mod stall;
pub mod translate;
mod responses_translate;
pub mod usage;
mod usage_normalize;
pub(crate) mod error_policy;
mod error_policy_finish;
mod error_policy_send;
pub(crate) mod vision_compat;
pub(crate) mod web_tools;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures::Stream;
use serde_json::{json, Value};

use axum::http::HeaderMap;

use crate::server::core::account_store::AccountStore;
use crate::server::core::auth::AuthService;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::protocol::LINE_TOO_LONG_MESSAGE;
use crate::server::errors::GatewayError;
use crate::server::logging;

use self::account_queue::AccountQueue;
use self::connections::{ConnectionGuard, Connections};
use self::rate_limiter::AccountRateLimiter;
use self::sse::{FramePolicy, ReasoningCoalescer, REASONING_COALESCE_MAX_WAIT};

#[cfg(test)]
mod capture_tests;

/// 去重等待上限（对照 Node 的 INFLIGHT_WAIT_MS）
const INFLIGHT_WAIT_MS: u64 = 45_000;

/// 选路循环的最大轮数（防病态数据下的无限回环）。
///
/// 与 `config::error_policy::MAX_SWITCHES`（100）对齐，让高账号数部署在配置到
/// 100 时不会在转发层被提前截断。
pub(super) const MAX_ROUTE_ATTEMPTS: usize = 100;

/// 在途请求的完成信号（去重队列用）。
///
/// ── 为什么不是一个裸 `Notify` ──────────────────────────────
/// `notify_waiters()` 只唤醒**当时已登记**的等待者、且不留凭证，
/// 所以「等的人在 notify 之后才登记」就会白等到超时。完成标志与通知
/// 拆成两步（先置位、后唤醒）后，等待者「先登记等待、再看标志」即可覆盖两条路径：
///   - 置位在登记之前 → 看标志即可立刻返回；
///   - 置位在登记之后 → notify 一定能唤醒已登记的等待者。
/// 顺序上两者不可能都落空，这就是无竞态的判据。
struct InFlight {
    done: AtomicBool,
    signal: tokio::sync::Notify,
}

impl InFlight {
    fn new() -> Self {
        Self { done: AtomicBool::new(false), signal: tokio::sync::Notify::new() }
    }

    /// 标记完成并唤醒所有等待者（调用方保证：先置位、后唤醒）
    fn complete(&self) {
        self.done.store(true, Ordering::SeqCst);
        self.signal.notify_waiters();
    }

    fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

/// 在途槽位的持有凭证：**drop 即放行**（含「流式响应还在下发」的阶段）。
///
/// ── 为什么要有它（与 Node 对齐的关键点）────────────────────
/// Node 的 `trackInFlight(key, promise)` 存的是 `doForwardChatCompletions()`
/// 这个 **async 函数返回的 promise**，而那个函数要等 `pipeSse` 跑完才 resolve
/// —— 也就是说槽位一直占到大半个响应体发完。如果 Rust 侧在「拿到响应头」
/// 就放行，一个失败重试就可能与仍在流式输出的上一个请求并发打到上游，
/// 正好是去重队列要防的事。
///
/// 因此这里把「槽位」从选路函数里延长到流本身：流式分支把本凭证交给
/// `ForwardStream`，流跑完（或客户端断开、流被 drop）时凭证析构，
/// 槽位才释放。非流式分支的凭证在 `forward()` 返回时析构 —— 与 Node 一致。
///
/// 可见性是 `pub(crate)`（而非 `pub(super)`）：自定义提供商的转发入口
/// （`providers::custom::forward`，pub 函数）的签名里带着它 —— 类型比
/// 调用面窄会触发 `private_interfaces` 告警；持凭证的永远是 `upstream`
/// 内部的编排层，这个类型本身没有更多暴露面。
pub(crate) struct InFlightGuard {
    table: Arc<Mutex<HashMap<String, Arc<InFlight>>>>,
    key: String,
    signal: Arc<InFlight>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        // 先置位再唤醒（顺序是 InFlight 的判据，别调换）
        self.signal.complete();
        // 表项可能已被后来的同 body 请求覆盖 —— 只在仍指向自己时移除
        let mut guard = lock_table(&self.table);
        let is_self = guard
            .get(&self.key)
            .map(|entry| Arc::ptr_eq(entry, &self.signal))
            .unwrap_or(false);
        if is_self {
            guard.remove(&self.key);
        }
    }
}

/// 转发器句柄：账号存储 + 鉴权 + 在途请求表。
#[derive(Clone)]
pub struct UpstreamService {
    pub(super) store: AccountStore,
    pub(super) auth: AuthService,
    /// 在途请求表：sha256(body) → 完成信号（去重队列，见 `wait_for_in_flight`）
    in_flight: Arc<Mutex<HashMap<String, Arc<InFlight>>>>,
    /// 账号级活跃连接计数（账号页「连接数」列的数据源，见 `connections.rs`）
    connections: Connections,
    /// 账号并发 / 本地 RPM 公平 FIFO 排队器（与 `connections` 共享同一份实例）
    account_queue: AccountQueue,
    /// 账号级每分钟请求速率限制器（纯内存 60 秒滑动窗口，见 `rate_limiter.rs`）
    rate_limiter: AccountRateLimiter,
    /// 网关停机/排空取消令牌（持续排队请求在停机时立即唤醒退出）
    shutdown: tokio_util::sync::CancellationToken,
    /// 账号路由的运行期状态（轮转游标 / 粘性 / 退避 / 垫底 / 熔断，
    /// 见 `route_state.rs`）。转发选路读它的快照、请求收尾写它。
    /// 字段刻意保持**私有**：子孙模块（rotate / provider_loop）本就看得到，
    /// 模块外一律走 `route_queue_facts` 的只读快照 —— 状态只该被两条钩子
    /// 路径改写。Arc 是给 `#[derive(Clone)]` 的：克隆服务句柄（入请求上下文）
    /// 时状态必须仍是同一份 —— 游标与粘性表分叉就失去意义了。
    route: std::sync::Arc<route_state::RouteState>,
}

/// 单次请求的出网代理临时覆盖（目前仅模型测试 `api::model_test` 使用）。
#[derive(Clone, Debug)]
pub enum ProxyOverride {
    /// 强制走当前操作系统系统代理（忽略账号自身绑定）。
    SystemProxy,
    /// 强制直连（绕过系统代理，忽略账号自身绑定）。
    Direct,
    /// 强制走指定代理节点。
    Proxy(ResolvedProxy),
}

impl ProxyOverride {
    pub fn resolved(&self) -> Option<&ResolvedProxy> {
        match self {
            Self::Proxy(proxy) => Some(proxy),
            Self::SystemProxy | Self::Direct => None,
        }
    }

    pub fn is_direct(&self) -> bool {
        matches!(self, Self::Direct)
    }

    pub fn is_system_proxy(&self) -> bool {
        matches!(self, Self::SystemProxy)
    }
}

/// 一次转发的入参
pub struct ForwardRequest {
    /// 客户端请求体（是否补默认 system 消息在内部判断）
    pub body: Value,
    /// 客户端是否要流式（`body.stream === true`）
    pub stream: bool,
    /// 请求体 sha256（去重键；空串表示不去重）
    pub dedupe_key: String,
    /// 客户端入站请求头（适配器契约的一部分，见 `ProviderAdapter::build_chat_request`）
    pub client_headers: HeaderMap,
    /// usage / 尝试次数的旁路槽。
    ///
    /// 为什么走「调用方建好、随请求传进来」而不是由 responder 自己造一个：
    /// 流式转发的收尾发生在 handler 返回之后（流被 axum 拉完才算结束），
    /// 那时数据必须落在**调用方仍持有**的句柄里才拿得到。调用方（记账点）
    /// 拿同一个 `Arc` 的另一份克隆，就能在流收尾时读到最终值。
    pub telemetry: Arc<usage::RequestTelemetry>,
    /// 本次请求命中的网关 Key 所带来的**可用提供商**限制（R9）。
    ///
    /// `None` = 已鉴权且没有白名单限制（环境变量 Key，见 `core::key_scope`）。
    /// 为什么**放在入参里**而不是让转发层自己去
    /// 请求头里再解析一次：转发层不该认识「网关 Key」这个概念（它只认识上游与
    /// 账号），而且 handler 手里已经有 `KeyScope`（中间件放进请求扩展的那份），
    /// 再解析一次就是两处实现同一件事。传值（`Option<KeyScope>`）而不是引用：
    /// 它要活过整个转发过程，而 handler 的栈帧可能在流式路径上先返回。
    ///
    /// **只有提供商白名单进这里**：模型白名单是**入口校验**（handler 在解析
    /// 模型名时就判、以 404 拒绝），不该等到了转发层才按家过滤 —— 那条路
    /// 会把请求打到上游再失败，而正确的语义是「这个模型对你这把 Key 不存在」。
    ///
    /// 写成完整路径 `crate::server::core::key_scope::KeyScope` 而不是 `super::`：
    /// 本文件在 `server::core::upstream` 下，`super::key_scope` 指的是
    /// `server::core::upstream::key_scope`（不存在）—— 这里跨了一层模块。
    pub allowed_providers: Option<crate::server::core::key_scope::KeyScope>,
    /// **只准用这个账号**转发（`None` = 走正常的全局优先级队列）。
    ///
    /// 目前唯一的调用方是模型测试（`api::model_test`）：它问的是「这一行的这个
    /// 模型、用这个账号，现在到底行不行」，所以必须把选路收窄到一个账号上，
    /// 并且**不顺延**（`pick_next_account` 在同池里找不到第二个候选）。
    /// 生产链路一律传 `None` —— 这条字段不是「指定账号」的通用入口，
    /// 它没有「账号被禁用 / 已被删除时换一个」的兜底语义（见
    /// `rotate::accounts_in_providers` 的说明）。
    pub pinned_account: Option<String>,
    /// **跳过按模型路由的启停门禁**，候选提供商直接取 [`Self::allowed_providers`]
    /// 白名单（目前也是模型测试的专用开关，与 `pinned_account` 同一调用方）。
    ///
    /// ── 为什么要有它 ─────────────────────────────────────────
    /// 模型管理页那颗「测试」的用法是「先测通、再决定要不要启用」：被测的行
    /// 往往就是关着的。生产链路上「承载家全被关闭」的模型以 404
    /// 「模型已在网关中关闭」拒之门外（`route_for_forward` 不回落默认家），
    /// 那道门对测试是把被测对象挡在门外 —— 测试已经把家与账号都钉死了，
    /// 它问的正是「这一家、这个账号、这个名字现在通不通」，路由门禁在语义上
    /// 不参与这个问题。
    ///
    /// 发送侧的按家改写**照常生效**：关闭的默认绑定解析不出目标（
    /// `builtin_target` 要求启用），回落成「名字原样直发」—— 这正是测试要的
    /// 形态（目录里的原始 ID 发给被钉住的那家），思考等级也因此不注入，
    /// 与「映射关闭 = 这条别名不存在」的生产语义一致。
    ///
    /// 生产链路一律传 `false`；白名单为空（未限制）时本标记给不出候选链，
    /// 会走「没有可用的提供商」—— 唯一调用方恒带 `provider_only`，不会触发。
    pub ignore_model_gate: bool,
    /// 单次请求的出网代理临时覆盖（目前仅模型测试 `api::model_test` 使用）。
    ///
    /// - `None`（生产链路恒为此值）：跟随选中账号自身绑定的代理配置；
    /// - `Some(ProxyOverride::SystemProxy)`：本次强制走系统代理；
    /// - `Some(ProxyOverride::Direct)`：本次强制直连（绕过系统代理）；
    /// - `Some(ProxyOverride::Proxy(proxy))`：本次强制走指定代理节点。
    pub proxy_override: Option<ProxyOverride>,
}

pub(crate) fn plugin_session_id(headers: &HeaderMap, body: &Value) -> String {
    let valid = |value: &str| value.len() <= 1024 && !value.contains('\0');
    route_state::RouteState::explicit_conversation_id(headers, body)
        .filter(|value| valid(value))
        .or_else(|| {
            body.get("prompt_cache_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty() && valid(value))
                .map(str::to_string)
        })
        .or_else(|| {
            headers
                .get("x-deepseek-harness-session-id")
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty() && valid(value))
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// 转发结果：要么是可直接下发的流，要么是聚合好的 JSON
pub enum ForwardOutcome {
    /// 流式：上游状态码 + SSE 帧流（已经过 reasoning 合并）
    Stream {
        status: u16,
        stream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    },
    /// 非流式：聚合后的完整 JSON
    Completion { body: Value },
    /// 已与客户端协议一致的原生响应，不再进入 Chat 转换链。
    Native(native::NativeResponse),
}

/// 一次选路的结果（对应 Node 的 `{ accountId, account, proxy, proxyError }`）
#[derive(Clone)]
pub(super) struct RouteTarget {
    /// 本次要用的 provider id：全局队列里选出来的账号决定这一次发给哪家；
    /// 没有任何账号记录时是「候选集合里第一家」（回落到它的默认登录态）
    pub provider: String,
    pub account_id: Option<String>,
    /// 账号公开形态（限额事件与日志用；无账号列表时为 null）
    pub account: Option<Value>,
    pub proxy: Option<ResolvedProxy>,
    pub priority: Option<i64>,
    /// 选路阶段的提示（目前只有「账号代理不可用、本次回退直连」）。
    ///
    /// ── 为什么由选路层带到转发层，而不是当场打一行日志 ──────────
    /// 它是**逐请求**的事实（代理配错的账号上，每一条请求都会发生一次），
    /// 改造前按请求往运行日志里灌一行 —— 用户看到的是刷屏，而请求日志那边
    /// 又看不到「这条请求其实是直连出去的」。带到这里之后，转发层把它记进
    /// **本轮尝试明细**的 `notice`，请求日志一次悬停就能看到，运行日志不再写。
    pub proxy_notice: Option<String>,
    /// 本次选路的**决策快照**（候选怎么排的、谁被跳过、为什么选中它 ——
    /// `routing::plan_route` 的输出；请求详情页的「路由回放」读它）。
    ///
    /// `None` = 没走到账号选路（候选集合为空、用默认登录态直发）。
    /// 由转发层挂进 telemetry 落进请求日志；这里只是**捎带**，不参与转发。
    pub decision: Option<Value>,
}

impl RouteTarget {
    pub(super) fn attempt_key(&self) -> Option<String> {
        self.account.as_ref().map(crate::server::core::routing_groups::attempt_key).or_else(|| self.account_id.clone())
    }
}

impl UpstreamService {
    pub fn new(store: AccountStore, auth: AuthService) -> Self {
        let account_queue = AccountQueue::new();
        let connections = Connections::with_queue(account_queue.clone());
        Self {
            store,
            auth,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            connections,
            account_queue,
            rate_limiter: AccountRateLimiter::new(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            route: std::sync::Arc::new(route_state::RouteState::new()),
        }
    }

    /// 绑定网关停机排空令牌（停机时自动唤醒所有持续排队中的请求）。
    pub fn with_shutdown(mut self, shutdown: tokio_util::sync::CancellationToken) -> Self {
        self.shutdown = shutdown;
        self
    }

    pub(super) fn account_queue(&self) -> AccountQueue {
        self.account_queue.clone()
    }

    pub(super) fn shutdown_token(&self) -> tokio_util::sync::CancellationToken {
        self.shutdown.clone()
    }

    #[cfg(test)]
    pub(super) fn with_rate_limiter(mut self, rate_limiter: AccountRateLimiter) -> Self {
        self.rate_limiter = rate_limiter;
        self
    }

    /// 路由运行期状态的**只读快照**（`api::routing` 的队列端点用）。
    ///
    /// 返回纯 std 容器（沉底表 / 休息表 / 熔断集合），不把本模块的私有类型
    /// 漏出去；面板只看不写，粘性查找不在此做（预演不该刷新会话计时）。
    pub fn route_queue_facts(
        &self,
        now: i64,
    ) -> (
        HashMap<String, i64>,
        HashMap<String, i64>,
        std::collections::HashSet<String>,
    ) {
        let snapshot = self.route.snapshot("", now, 0);
        (snapshot.sunk, snapshot.resting, snapshot.open)
    }

    /// 账号级熔断明细（账号 id → 到期时刻 / 连续失败次数），供账号列表和详情展示。
    pub fn breaker_facts(&self, now: i64) -> HashMap<String, (i64, u32)> {
        self.route.breaker_facts(now)
    }

    /// 手动测试成功时清除该账号的运行期熔断状态（不动限流与冷却）。
    pub fn clear_breaker(&self, account_id: &str) {
        self.route.breaker_clear(account_id);
    }

    pub fn route_queue_facts_for(
        &self,
        accounts: &[Value],
        keys: &crate::server::core::routing::CooldownKeys<'_>,
        now: i64,
    ) -> (
        HashMap<String, i64>,
        HashMap<String, i64>,
        std::collections::HashSet<String>,
    ) {
        let mut snapshot = self.route.snapshot("", now, 0);
        self.route.merge_scoped_sunk(accounts, keys, now, &mut snapshot.sunk);
        (snapshot.sunk, snapshot.resting, snapshot.open)
    }

    pub fn route_sticky_sessions(&self, model: Option<&str>, now: i64) -> Vec<Value> {
        self.route.sticky_list(model, now)
    }

    pub fn clear_route_sticky(&self, id: Option<&str>, model: Option<&str>) -> usize {
        self.route.sticky_clear(id, model)
    }

    pub fn route_sticky_entry(&self, id: &str, now: i64) -> Option<route_sticky::StickyEntryInfo> {
        self.route.sticky_get(id, now)
    }

    pub fn rebind_route_sticky(&self, id: &str, candidate_id: &str, now: i64) -> Option<route_sticky::StickyEntryInfo> {
        self.route.sticky_rebind(id, candidate_id, now)
    }

    /// 账号级活跃连接计数句柄（`api::accounts` 的 `/api/accounts/connections` 读它）。
    ///
    /// 返回克隆（内部 `Arc`）而不是引用：`ServerState` 的 handler 各持一份克隆，
    /// 读到的都是同一张表。
    pub fn connections(&self) -> Connections {
        self.connections.clone()
    }

    /// 账号级内存滑动窗口请求速率限制器句柄（供选路、队列展示与准入排队共用）。
    pub fn rate_limiter(&self) -> AccountRateLimiter {
        self.rate_limiter.clone()
    }

    /// 转发一次对话请求。
    ///
    /// 去重语义（对照 Node 的 waitForInFlight / trackInFlight）：
    ///   - **只等一个**在途请求完成（不是全串行）：相同 body 的第 2、3 个请求
    ///     等到第 1 个结束就各自开跑。Node 里 `waitForInFlight` 是与「当前表里的
    ///     那个 promise」赛跑，多个后来者等的是同一个 promise，语义相同。
    ///   - 等待有 45 秒上限（Node 同值），超时后照常发请求 —— 不能让用户因为
    ///     一个卡住的前序请求被无限期挂住。
    ///   - **槽位一直占到大半个响应结束**（流式请求也一样，见 InFlightGuard）。
    pub async fn forward(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, false, false, false, None, false, None).await
    }

    pub async fn forward_native(&self, request: ForwardRequest, native: crate::server::core::protocol::native::NativeRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, false, false, false, None, false, Some(native)).await
    }

    pub async fn forward_assistant(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, false, false, false, None, true, None).await
    }

    pub async fn generate_images(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, Some(crate::server::core::providers::images::ImageOperation::Generate), false, false, false, false, None, false, None).await
    }

    pub async fn edit_images(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, Some(crate::server::core::providers::images::ImageOperation::Edit), false, false, false, false, None, false, None).await
    }

    pub async fn create_embeddings(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, true, false, false, false, None, false, None).await
    }

    /// 语音合成：OpenAI 形状的 `POST /v1/audio/speech`（见 `api::tts`）。
    pub async fn create_speech(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, false, true, false, None, false, None).await
    }

    /// 语音转写：OpenAI 形状的 `POST /v1/audio/transcriptions`（见 `api::transcriptions`）。
    pub async fn create_transcription(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, false, false, true, None, false, None).await
    }

    pub async fn create_rerank(&self, request: ForwardRequest) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, true, false, false, None, false, None).await
    }

    pub async fn create_decisions(
        &self,
        request: ForwardRequest,
        protocol: crate::server::core::protocol::decisions::DecisionProtocol,
    ) -> Result<ForwardOutcome, GatewayError> {
        self.forward_request(request, None, false, false, false, false, Some(protocol), false, None).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_request(
        &self,
        mut request: ForwardRequest,
        images: Option<crate::server::core::providers::images::ImageOperation>,
        embeddings: bool,
        rerank: bool,
        tts: bool,
        transcription: bool,
        decision: Option<crate::server::core::protocol::decisions::DecisionProtocol>,
        preserve_system_prompt: bool,
        native: Option<crate::server::core::protocol::native::NativeRequest>,
    ) -> Result<ForwardOutcome, GatewayError> {
        if let Some(rule) = super::update::required_update() {
            return Err(GatewayError::with_status(426, rule["message"].as_str().unwrap_or("当前版本需要强制更新")).with_code("update_required"));
        }
        // ── 调试模式：为本次请求装一个原始报文采集器 ─────────────────
        // 装在这里（转发入口）而不是各家适配器里：四条路径（流式 / 非流式 ×
        // 无状态 / 有状态）都要采，装一次全都覆盖到。开关关着时**不创建**
        // 采集器 —— 后续所有 `capture()` 都返回 None，采集代码整段跳过。
        // 只带 id：URL / 头 / 体等真正发送时才由 `reset_request` 填上。
        let debug_mode = crate::server::core::debug_traffic::mode();
        if debug_mode.is_enabled() {
            let id = request.telemetry.id();
            if !id.is_empty() {
                request.telemetry.set_capture(std::sync::Arc::new(
                    crate::server::core::debug_traffic::TrafficCapture::begin_with_mode(&id, debug_mode),
                ));
            }
        }
        // 手动终止的取消令牌（入口 handler 装入；None = 未接线）。取一次、
        // 走完全程：去重排队与流式轮询都要用它，中途不会再变
        let cancel = request.telemetry.cancel_token();
        // 已受理终止（罕见：登记之后、转发之前就被点了）——立刻返回，
        // 不必白跑一次选路
        if cancel.as_ref().is_some_and(|token| token.is_cancelled()) {
            return Err(cancellation::cancelled_error());
        }
        let non_chat = images.is_some() || embeddings || tts || transcription || rerank || decision.is_some();
        let resumed_vision = if !non_chat { vision_compat::resume(&mut request)? } else { None };
        let route_model = request.body.get("model").and_then(Value::as_str).unwrap_or("").to_string();
        let route_store = self.store.clone();
        let route_body = request.body.clone();
        let route_scope = request.allowed_providers.clone();
        let ignore_route = request.ignore_model_gate || non_chat;
        let vision = if resumed_vision.is_none() && !non_chat && !request.ignore_model_gate {
            vision_compat::RequestVision::capture(&request.body)?
        } else { None };
        let route_vision = vision.clone();
        let routing = if let Some(resumed) = &resumed_vision { resumed.routing.clone() } else {
            crate::server::core::blocking::run(move || {
                route_context::RequestRouting::capture_request_with_vision(&route_model, &route_store, &route_body, route_scope.as_ref(), ignore_route,
                    route_vision.as_ref().map(|vision| &vision.settings))
            }).await??
        };
        let mut slot = self.begin_slot(&request.dedupe_key, cancel.as_ref()).await;
        // 账号级活跃连接计数：**本请求**的凭证，随选路改绑到实际使用的账号。
        // 建在这里（而不是选路处）是因为它必须活到响应体发完 —— 流式路径由
        // `handoff()` 把归属移进响应流，非流式路径随本函数返回而析构释放。
        // 于是「连接数」与去重槽位共享同一条生命周期，不会有第二条释放路径。
        let mut connections = ConnectionGuard::new(self.connections.clone());
        // 对话统一向上游请求流式；Images 保留独立的请求形态。
        let mut upstream_body = request.body.clone();
        let compact_route = super::compact_routing::take_route(&mut upstream_body);
        // 标题路由的痕迹同样在发送前摘掉；它与压缩互斥（一条请求最多命中一层）。
        let title_route = super::title_routing::take_route(&mut upstream_body);
        // 改写记录要进请求日志的 route 快照，回放页据此回答「这次到底改没改写」。
        // 放在选路之前写：即使后面全失败，这条事实仍然成立。
        if let Some(record) = compact_route.clone().or_else(|| title_route.clone()) {
            let key = if compact_route.is_some() { "compactRoute" } else { "titleRoute" };
            let mut decision = request.telemetry.route_decision().unwrap_or_else(|| json!({}));
            if let Some(object) = decision.as_object_mut() { object.insert(key.into(), record); }
            request.telemetry.set_route_decision(decision);
        }
        if let Some(object) = upstream_body.as_object_mut() {
            object.remove("_wb_route_group_id");
            object.remove("_wb_route_continue");
        }
        if !non_chat {
            if let Some(object) = upstream_body.as_object_mut() {
                object.insert("stream".to_string(), Value::Bool(true));
            }
        }
        // ── 历史 sanitize（客户端带来的畸形工具历史）─────────────────
        // 客户端会把上游偶发产出的畸形工具调用（空 name、丢配对、把别的消息
        // 插在调用与结果之间）原样写进会话历史，之后每次请求都重放这段坏历史
        // —— 严格上游对之后每一条用户消息都返回 400，整条会话报废。修在这里
        // （转发入口、选路之前）而不是各家适配器里：所有家、所有协议、所有
        // 重试轮次看到的历史因此完全一致。规则见 `protocol::history`。
        if !non_chat {
            let history = crate::server::core::protocol::history::sanitize_history(&mut upstream_body);
            if history.notable() {
                logging::verbose(
                    "[Upstream]",
                    &format!("历史 sanitize：{}", history.describe()),
                );
            }
        }
        // 内容处理的两个开关**按请求取一次快照**：同一次请求里各 provider 的判定用同一
        // 份值（请求进行中改设置不会让语义漂移）。上面那两处改动（stream 归一、
        // 历史 sanitize）之后 body 才算「待发送的定稿」—— 提示词/脱敏等逐家处理
        // 发生在「某一家即将发送之前」，见 payload.rs。
        //
        // 配置快照必须在本栈帧里活到转发结束：提示词文本是以**借用**形式随
        // `ProviderContext` 传下去的（见 `ProviderContext::prompt`），提前释放
        // 会让它悬空 —— 所以先取一份快照、再从它取两个读数值。
        let config = crate::server::config::current();
        let sanitize = config.sanitize_settings();
        let privacy = config.privacy_settings();
        if privacy.settings.enabled
            && privacy.settings.ephemeral_placeholders
            && native.as_ref().is_some_and(|n| {
                n.protocol == crate::server::core::protocol::native::WireProtocol::Responses
                    && crate::server::core::privacy::is_stateful_responses_request(&n.body)
            })
        {
            return Err(GatewayError::bad_request(
                "已开启「每次请求随机占位符」，不支持引用上游历史（previous_response_id / conversation）；请关闭该选项或发送完整上下文，未转发",
            )
            .with_code("privacy_stateful_responses"));
        }
        let privacy_vault = crate::server::core::privacy::RequestVault::for_ephemeral_mode(
            privacy.settings.enabled && privacy.settings.ephemeral_placeholders,
        );
        let privacy_json_output = if let Some(native_req) = native.as_ref() {
            crate::server::core::privacy::request_expects_json_output(
                &native_req.body,
                native_req.protocol,
            )
        } else {
            crate::server::core::privacy::request_expects_json_output(
                &upstream_body,
                crate::server::core::protocol::native::WireProtocol::Chat,
            )
        };
        let developer_role_compat = config.developer_role_compat();
        let prompt_request = request.telemetry.prompt_request().unwrap_or_else(|| {
            let snapshot = crate::server::config::client_identification::current();
            let defaults = crate::server::core::client::ClientSettings::default();
            let (_, evidence) = crate::server::core::client::identify(
                crate::server::core::client::ClientEvidence::capture(&request.client_headers),
                snapshot.settings.as_ref().unwrap_or(&defaults),
            );
            crate::server::core::prompt::rules::Request {
                client: if evidence.client_id.is_empty() { "other".into() } else { evidence.client_id },
                model: request.body.get("model").and_then(Value::as_str).unwrap_or("").into(),
            }
        });
        let prompt = config.prompt_plan().with_request(&prompt_request);
        // 图片压缩设置是 `Copy`，拷一份随上下文带下去（不借用 config，省去生命周期约束）
        let image_compress = *config.image_compress_settings();
        // Key 的提供商白名单随请求带进转发上下文：它要活过整条转发链
        //（含流式 —— 但流本身不需要它，只在选路与重试时读）。
        // 这里把 request 的字段**移出来**再借给 context：`request` 的其它部分
        // （body / headers）同样以借用形式进了 context，直接 `&request.allowed_providers`
        // 会因为「同时持有 request 的可变借用（上面改过 body）」而借不过 ——
        // 移出后所有权清晰，也不必再多一次克隆。
        let key_scope = request.allowed_providers;
        // 钉住的账号与它同样处理：ownership 移出来、借给 context，
        // 于是 `request` 在下面不再被借用（理由同上一条）
        let pinned_account = request.pinned_account;
        let proxy_override = request.proxy_override;
        let context = payload::ProviderContext {
            body: &upstream_body,
            native: native.as_ref(),
            routing,
            error_policy: config.error_policy_snapshot(),
            parallel_policy: config.parallel_policy_snapshot(),
            vision,
            direct_provider: resumed_vision.as_ref().map(|resumed| resumed.provider.clone()),
            direct_model: resumed_vision.as_ref().map(|resumed| resumed.model.clone()),
            compact_routed: compact_route.is_some(),
            title_routed: title_route.is_some(),
            stream: request.stream,
            images,
            embeddings,
            tts,
            transcription,
            rerank,
            decision,
            client_headers: &request.client_headers,
            telemetry: &request.telemetry,
            sanitize,
            privacy: privacy.clone(),
            privacy_vault: privacy_vault.clone(),
            developer_role_compat,
            image_compress,
            prompt,
            preserve_system_prompt,
            key_scope: key_scope.as_ref(),
            pinned_account: pinned_account.as_deref(),
            // bool 是 Copy，直接读：不存在上面那两条的借用问题
            ignore_model_gate: request.ignore_model_gate,
            proxy_override: proxy_override.as_ref(),
        };
        let outcome = vision_compat::forward(self, context, &mut slot, &mut connections).await?;
        let outcome = if let Some(resumed) = resumed_vision {
            vision_compat::rewrite(outcome, &resumed.requested, self, request.telemetry.clone())
        } else { outcome };
        let outcome = if !non_chat {
            usage_normalize::normalize_outcome(outcome, request.telemetry.clone())
        } else {
            outcome
        };
        let should_restore = !non_chat
            && privacy.settings.enabled
            && privacy.settings.reversible
            && (request.telemetry.needs_privacy_restore()
                || (!privacy_vault.is_ephemeral() && privacy_vault.stats() > 0));
        Ok(if should_restore {
            crate::server::core::privacy::unmask_outcome_with_options(
                outcome,
                request.telemetry.clone(),
                privacy_vault,
                privacy_json_output,
            )
        } else {
            outcome
        })
    }

    /// 等待同 body 的在途请求完成，然后占住槽位。
    ///
    /// 返回 None 表示不需要去重（dedupe_key 为空）。
    ///
    /// `cancel` 是手动终止的令牌（None = 未接线）：等待期间被置位就提前返回
    /// 且**不占槽位** —— 转发链紧接着会在循环顶查到令牌并收尾，不占槽位是为了
    /// 不给一次已经作废的转发留下需要清理的去重登记。
    async fn begin_slot(
        &self,
        dedupe_key: &str,
        cancel: Option<&Arc<cancellation::CancelToken>>,
    ) -> Option<InFlightGuard> {
        if dedupe_key.is_empty() {
            return None;
        }
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return None;
        }
        self.wait_for_in_flight(dedupe_key, cancel).await;
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return None;
        }
        let signal = Arc::new(InFlight::new());
        lock_table(&self.in_flight).insert(dedupe_key.to_string(), signal.clone());
        Some(InFlightGuard {
            table: self.in_flight.clone(),
            key: dedupe_key.to_string(),
            signal,
        })
    }

    /// 等待同 body 的在途请求完成（最多 45 秒；被手动终止则立即返回）
    async fn wait_for_in_flight(
        &self,
        key: &str,
        cancel: Option<&Arc<cancellation::CancelToken>>,
    ) {
        let signal = lock_table(&self.in_flight).get(key).cloned();
        let Some(signal) = signal else {
            return;
        };
        // 只在终端：这是**网关内部的排队协调**（相同 body 的请求撞在一起），
        // 不是转发结果 —— 请求日志那边没有它的落点（等待发生在选路之前，
        // 那时还没有任何尝试明细可挂），所以它既不进请求日志、也不再进运行
        // 日志页，只在终端留一行供排障时确认「这条请求为什么慢」。
        logging::console_line("[Upstream]", "⏳ 检测到相同请求正在处理，排队等待（防重试风暴）");
        // 先注册等待、再检查完成标志：notify_waiters 只唤醒「当时已登记」的
        // 等待者，这个顺序保证「置位在前」与「置位在后」两种情况都不会漏
        let mut notified = std::pin::pin!(signal.signal.notified());
        if notified.as_mut().enable() {
            return;
        }
        if signal.is_done() {
            return;
        }
        let wait_started = std::time::Instant::now();
        let wait = tokio::time::timeout(Duration::from_millis(INFLIGHT_WAIT_MS), notified);
        tokio::pin!(wait);
        let timed_out = match cancel {
            // 排队期间被手动终止：立即醒来（返回后由 begin_slot 放弃占位、
            // 转发链在循环顶收尾）
            Some(token) => tokio::select! {
                result = &mut wait => result.is_err(),
                _ = token.cancelled() => false,
            },
            None => wait.await.is_err(),
        };
        if timed_out {
            logging::log_with_level(
                "[Upstream]",
                &format!(
                    "⚠️ 相同请求去重排队已达 {}s 上限（等待 {}ms），停止等待并继续转发",
                    INFLIGHT_WAIT_MS / 1000,
                    wait_started.elapsed().as_millis(),
                ),
                "warn",
            );
        }
    }
}

/// 取在途表锁；锁中毒不致命（与账号存储同一策略）
fn lock_table<'a>(
    table: &'a Mutex<HashMap<String, Arc<InFlight>>>,
) -> std::sync::MutexGuard<'a, HashMap<String, Arc<InFlight>>> {
    match table.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 收到 `data: [DONE]` 后等待上游自然关闭的最大宽限期。
/// 略长于插件内层 `RpcStream` 的 2 秒宽限期，天然错开双层同时到期竞态；
/// 正常上游会在毫秒内关闭（零延迟），若上游发完 `[DONE]` 后一直不关流或持续发心跳注释，
/// 到期后排空已就绪项即按正常 200 收口并断开上游，防止请求长期滞留在「响应中」。
const DONE_GRACE_DEFAULT: Duration = Duration::from_secs(3);

/// `[DONE]` 宽限期到期后最多尝试排空内层就绪项的步数（防心跳洪泛或无限就绪帧导致饿死）。
const MAX_DONE_GRACE_DRAIN: usize = 16;

/// SSE 透传流：上游字节 → reasoning 合并 → 客户端。
///
/// ── 客户端断开如何传播（本切片的实现方式与依据）───────────────
/// 这里**不显式取消**上游请求，而是依赖 drop 传播，依据是两层实现细节：
///   1. `reqwest::Response::bytes_stream()` 返回的流持有 hyper 的 body 接收端
///      （`Incoming` 的 data channel）。该流被 drop 时接收端消失，hyper 的
///      h1 dispatch 在 `try_send_data` 上拿到 `Err(_canceled)`，执行
///      `self.conn.close_read()`（hyper 1.x `proto/h1/dispatch.rs` 里
///      「body receiver dropped before eof, closing」那段），上游 TCP 连接
///      随之关闭 —— 上游侧看到的正是「客户端断开」。
///   2. axum 在客户端断开时会把正在发送的响应体 future 丢掉（连接任务结束），
///      本流的 `poll_next` 不再被调用、随后被 drop。
/// 所以「下游断开 → 上游取消」是自动且无漏点的。
/// 与 Node 的差别：Node 用 AbortController 显式 abort（undici 主动断连），
/// 效果一致（上游都会看到断连），只是触发路径不同。
///
/// ── 上游流式传输中断（headers 已发出）────────────────────────
/// Node 版此时补写一帧 `data: {"error": {...}}` + `data: [DONE]`（见
/// server.mjs 551-554）。这里做同一件事：把两帧塞进流再正常结束 ——
/// 对 OpenAI SDK 来说，这比「连接被截断」更容易识别成一次失败的补全。
pub struct ForwardStream {
    /// 上游字节流（已 consume 掉 Response，流自身是 'static）。
    ///
    /// 错误统一成 `io::Error`：`new`（reqwest 直连）在 map 时就把错误用
    /// `describe_error_detail` 描述成文案折进去（那个函数只认 reqwest::Error，
    /// 转换后 poll_next 只拿得到文案）；`from_translated`（翻译协议）的转换层
    /// 同样上抛 io::Error。两个来源在 poll_next 里共用同一条「错误帧 + [DONE]」
    /// 收尾，描述口径也一致。
    inner: Option<futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>>,
    coalescer: ReasoningCoalescer,
    /// 思考帧定时冲刷器：绑定到 `ReasoningCoalescer::pending_reasoning_batch()` 批次号，
    /// 仅在新一批思考进入空缓冲时武装，避免不足字符阈值时长时间停顿。
    reasoning_flush_timer: Option<(u64, std::pin::Pin<Box<tokio::time::Sleep>>)>,
    /// 收到 `data: [DONE]` 后等待上游自然结束的短宽限时长
    done_grace: Duration,
    /// 一次性武装的 `[DONE]` 后收尾宽限定时器（武装后绝不被后续心跳或分片重置）
    done_grace_sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
    /// `[DONE]` 宽限期已到期：到期后先有限步排空内层已就绪项，避免背压下绕过内层（如 `RpcStream`）吞掉尾错误
    done_grace_expired: bool,
    /// 宽限期到期后已尝试排空内层的次数（受 `MAX_DONE_GRACE_DRAIN` 限制）
    done_grace_drained: usize,
    /// 上游已结束（不再 poll 上游，只把 pending 吐完）
    upstream_done: bool,
    /// 缓存的待下发帧（一个上游 chunk 可能产出多帧）
    pending: std::collections::VecDeque<Bytes>,
    /// 在途槽位凭证：本流被 drop 时释放（含客户端断开、上游断开两条路径）。
    /// `Option` 只是为了让它能在结构里可选传入，实际总是 Some。
    _slot: Option<InFlightGuard>,
    /// 账号级活跃连接凭证：与槽位同一生命周期 —— 本流跑完 / 被 drop 时才把
    /// 该账号的计数 -1。**不是** `Option` 的语义区别，它同样总是 Some，
    /// 只是「无账号的转发」（环境变量旁路）里那个凭证的 `account_id` 是 None，
    /// 增减都是空操作，所以不必特判。
    _connection: ConnectionGuard,
    /// usage / 尝试次数的旁路槽：与合并器共用同一份（见 `ForwardStream::new`）
    telemetry: Arc<usage::RequestTelemetry>,
    /// 调试模式的采集器（构造时取一次，None = 未开启调试模式）。
    ///
    /// 在这里缓存而不是每个分片现取（`telemetry.capture()`）：采集发生在
    /// **每个上游 chunk** 上，每次都加锁取一遍是纯浪费；而一条请求的采集器
    /// 在转发开始时就装好了，中途不会变。
    capture: Option<Arc<crate::server::core::debug_traffic::TrafficCapture>>,
    /// 思考合并前的上游流式采样器：在 `ReasoningCoalescer` 攒帧前捕获真实到着节奏。
    upstream_timing: Option<self::stream_timing::StreamTimingTracker>,
}

impl ForwardStream {
    /// `policy` 由适配器的 `sse_model_rewrite()` / `sse_strip_newline_chunks()`
    /// 装配（见 `sse::FramePolicy`）：两项都关时下发帧的字节与接入前完全一致
    /// （workbuddy 的透传逐字节不变是硬要求）。
    pub(super) fn new(
        response: reqwest::Response,
        slot: Option<InFlightGuard>,
        connection: ConnectionGuard,
        telemetry: Arc<usage::RequestTelemetry>,
        policy: FramePolicy,
    ) -> Self {
        use futures::StreamExt;
        // reqwest 错误在这里就地描述成文案（`describe_error_detail` 认的是
        // reqwest::Error；折进 io::Error 之后 poll_next 只能拿到文本）
        let inner = response.bytes_stream().map(|item| {
            item.map_err(|error| {
                std::io::Error::other(crate::server::core::egress::describe_error_detail(&error))
            })
        });
        // 流式响应空闲超时（设置页「请求超时」第三项）：逐分片计时，
        // 收到新数据即重置；计时器在流启动时就武装（见 stall 的模块头）
        let guarded = stall::idle_guard(
            Box::pin(inner),
            std::time::Duration::from_millis(
                crate::server::config::timeout_settings().stream_idle_ms(),
            ),
        );
        let capture = telemetry.capture();
        let mut stream = Self::from_translated(guarded, slot, connection, telemetry, policy);
        stream.capture = capture;
        stream
    }

    /// 翻译协议的构造入口：`inner` 已经是**标准 chat SSE** 帧流。
    ///
    /// 自定义家的 responses / anthropic 上游先过 `providers::custom` 的
    /// `ProtocolTranslateStream`（上游协议事件 → chat 帧），再进本流的
    /// reasoning 合并 / usage 提取 / model 回写 / 保活换行丢弃 —— 这几层只认
    /// chat 帧，不需要知道上游原本是什么协议。
    pub(super) fn from_translated(
        inner: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>>,
        slot: Option<InFlightGuard>,
        connection: ConnectionGuard,
        telemetry: Arc<usage::RequestTelemetry>,
        policy: FramePolicy,
    ) -> Self {
        // ── 手动终止的旁路流（本次新增）────────────────────────────
        // 把令牌的等待挂成一条「只产出一个错误项」的旁路：置位后 poll 立刻
        // 拿到 Err，**不必等下一个上游分片**（上游停滞时正是这个场景，光靠
        // 轮询顶部的同步检查会拖到下一片数据才反应）。
        // 不额外起任务 —— 合成器随本流一起被丢弃，没有「唤醒谁来收尾」的
        // 悬空问题（对比：spawn 一个等待任务需要 Weak 反查防止任务泄漏）。
        // 错误项的文案就是手动终止原文，poll_next 的错误分支据此不加
        // 「上游流式传输中断」前缀（那会把它说成上游的问题）。
        //
        // 合成器是 `cancellation::cancellable` 而**不是** `stream::select`：
        // 后者的收尾判据是「两条都结束」，旁路流在上游正常结束时永不产出，
        // 于是本流的 `poll_next` 拿不到 `Ready(None)` —— 客户端收全帧后
        // 连接不关闭、一直等在那里（详见 `cancellable` 的说明）。
        let inner = cancellation::cancellable(inner, telemetry.cancel_token());
        Self {
            inner: Some(inner),
            coalescer: ReasoningCoalescer::with_telemetry(telemetry.clone())
                .with_policy(policy),
            reasoning_flush_timer: None,
            done_grace: DONE_GRACE_DEFAULT,
            done_grace_sleep: None,
            done_grace_expired: false,
            done_grace_drained: 0,
            upstream_done: false,
            pending: std::collections::VecDeque::new(),
            _slot: slot,
            _connection: connection,
            telemetry,
            // 原始字节已由翻译流采集，不能把生成的 chat 帧再次混入报文。
            capture: None,
            upstream_timing: Some(self::stream_timing::StreamTimingTracker::new()),
        }
    }

    #[cfg(test)]
    pub(super) fn with_done_grace(mut self, grace: Duration) -> Self {
        self.done_grace = grace;
        self
    }

    /// 一次性武装 `[DONE]` 后收尾宽限定时器（后续任何分片/心跳均不得重置）。
    fn arm_done_grace(&mut self) {
        if self.coalescer.done_seen()
            && !self.done_grace_expired
            && self.done_grace_sleep.is_none()
        {
            self.done_grace_sleep = Some(Box::pin(tokio::time::sleep(self.done_grace)));
        }
    }

    /// 按正常 200 收口上游连接并冲刷合并器尾帧。
    fn finish_upstream_normally(&mut self) {
        drop(self.inner.take());
        self.reasoning_flush_timer = None;
        self.done_grace_sleep = None;
        self.upstream_done = true;
        self.finish_upstream_timing();
        for frame in self.coalescer.finish() {
            self.pending.push_back(frame);
        }
    }

    fn finish_upstream_timing(&mut self) {
        if let Some(timing) = self.upstream_timing.take() {
            self.telemetry.commit_upstream_stream_timing(timing.finish());
        }
    }

    /// 同步思考帧定时冲刷器：缓冲清空时撤销；进入新批次时按最大等待时长武装；
    /// 同一批次继续追加字符时不重置，保证最迟经过 `REASONING_COALESCE_MAX_WAIT` 必下发。
    fn sync_reasoning_timer(&mut self) {
        match self.coalescer.pending_reasoning_batch() {
            None => {
                self.reasoning_flush_timer = None;
            }
            Some(batch_id) => {
                let already_armed = matches!(
                    self.reasoning_flush_timer,
                    Some((armed_id, _)) if armed_id == batch_id
                );
                if !already_armed {
                    self.reasoning_flush_timer = Some((
                        batch_id,
                        Box::pin(tokio::time::sleep(REASONING_COALESCE_MAX_WAIT)),
                    ));
                }
            }
        }
    }
}

impl Drop for ForwardStream {
    fn drop(&mut self) {
        self.finish_upstream_timing();
    }
}

impl Stream for ForwardStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use futures::StreamExt;
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return std::task::Poll::Ready(Some(Ok(frame)));
            }
            if self.upstream_done {
                return std::task::Poll::Ready(None);
            }
            // `[DONE]` 宽限期到期后不直接丢弃 `self.inner`，而是先有限步尝试排空内层已就绪项
            // （如背压期间内层 `RpcStream` 已入队的尾错误事件或 `finish_done_grace` 收口）；
            // 仅当内层返回 `Pending` 或达到排空步数上限时才按正常 200 收口，兼顾不吞尾错与防饿死。
            if !self.done_grace_expired {
                if let Some(timer) = self.done_grace_sleep.as_mut() {
                    if std::future::Future::poll(timer.as_mut(), context).is_ready() {
                        self.done_grace_sleep = None;
                        self.done_grace_expired = true;
                    }
                }
            }
            if self.done_grace_expired {
                if self.done_grace_drained >= MAX_DONE_GRACE_DRAIN {
                    self.finish_upstream_normally();
                    continue;
                }
                self.done_grace_drained += 1;
            }
            let next = match self.inner.as_mut() {
                Some(inner) => inner.poll_next_unpin(context),
                None => std::task::Poll::Ready(None),
            };
            match next {
                std::task::Poll::Pending => {
                    if self.done_grace_expired {
                        self.finish_upstream_normally();
                        continue;
                    }
                    if let Some((_, timer)) = self.reasoning_flush_timer.as_mut() {
                        if std::future::Future::poll(timer.as_mut(), context).is_ready() {
                            self.reasoning_flush_timer = None;
                            if let Some(frame) = self.coalescer.flush_reasoning() {
                                return std::task::Poll::Ready(Some(Ok(frame)));
                            }
                        }
                    }
                    return std::task::Poll::Pending;
                }
                std::task::Poll::Ready(None) => {
                    // 先释放真实来源并收口合并前计时，再排收尾帧；外层记账槽仍保留到响应流结束。
                    self.finish_upstream_normally();
                }
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    // 调试模式：把**上游原始字节**旁路给采集器 —— 在合并器
                    // 之前，因为用户要看的是上游原样吐出来的东西，而不是
                    // 我们改写 / 合并后的帧（那正是「上游到底发了什么」要回答的）
                    if let Some(capture) = &self.capture {
                        capture.push(&bytes);
                    }
                    if let Some(timing) = &mut self.upstream_timing {
                        let _ = timing.feed(&bytes);
                    }
                    for frame in self.coalescer.push(&bytes[..]) {
                        self.pending.push_back(frame);
                    }
                    self.sync_reasoning_timer();
                    self.arm_done_grace();
                    // 单行超过上限（见 `protocol::MAX_LINE_BYTES`）：合并器已丢弃滞留的
                    // 半行，这条流不可能再完整。就地断流：丢掉上游（不再读它），换成
                    // 一条只吐一个错误的流，下一轮就走下面传输中断那条收尾路径（已累积
                    // 的思考 → 错误帧 → [DONE]）；同一行走非流式聚合器时的 502 同一结论。
                    if self.coalescer.overflowed() {
                        drop(self.inner.take());
                        self.reasoning_flush_timer = None;
                        self.done_grace_sleep = None;
                        self.done_grace_expired = false;
                        let failure: futures::stream::BoxStream<
                            'static,
                            Result<Bytes, std::io::Error>,
                        > = Box::pin(futures::stream::iter([Err(std::io::Error::other(
                            LINE_TOO_LONG_MESSAGE,
                        ))]));
                        self.inner = Some(failure);
                    }
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    let text = error.to_string();
                    // 边界保护：已经收到并下发 `data: [DONE]` 后内层再触发空闲超时
                    // （如用户将流空闲超时设得短于 2s 宽限期），按正常 200 收口，
                    // 不记错、不补错误帧、不清零 Token。
                    if self.coalescer.done_seen() && text.starts_with(stall::IDLE_TIMEOUT_PREFIX) {
                        self.finish_upstream_normally();
                        continue;
                    }
                    // 上游流式传输中断：那是**正常路径**（客户端断开、上游主动结束），
                    // 不 panic。先把已累积的 reasoning 冲刷出去，再补上
                    // 「错误帧 + [DONE]」收尾（与 Node 一致）。
                    drop(self.inner.take());
                    self.reasoning_flush_timer = None;
                    self.done_grace_sleep = None;
                    self.upstream_done = true;
                    self.finish_upstream_timing();
                    for frame in self.coalescer.finish() {
                        self.pending.push_back(frame);
                    }
                    // 错误描述已在构造时折进 io::Error（见 inner 字段说明）
                    // 手动终止的旁路流给的就是原文（见 from_translated）；
                    // 空闲守卫给的也是自带前缀的原文（见 stall::IDLE_TIMEOUT_PREFIX）
                    // —— 两者都不加「上游流式传输中断」前缀：那不是上游的不正常中断。
                    // 单行超限的文案同样原样用（见上面 Ok 分支的说明）：它自己已经说完
                    let message = if text == cancellation::MANUAL_TERMINATED
                        || text.starts_with(stall::IDLE_TIMEOUT_PREFIX)
                        || text == LINE_TOO_LONG_MESSAGE
                    {
                        text
                    } else {
                        format!("上游流式传输中断: {error}")
                    };
                    // 只在终端：这条原因由下面的 `note_error` 进请求日志
                    // （客户端此时已收到部分内容，HTTP 状态早就是 200，
                    // 只有请求日志的「错误」列能解释「为什么这条是失败的」）。
                    logging::console_line("[Model]", &format!("❌ {message}"));
                    // 旁路记账：断流原因要进请求日志（客户端此时已收到部分内容，
                    // HTTP 状态早就是 200，只有这里能解释「为什么这条是失败的」）
                    self.telemetry.note_error(&message);
                    self.pending.push_back(self::sse::sse_frame(&json!({
                        "error": {
                            "message": message,
                            "type": "proxy_error",
                        }
                    })));
                    if !self.coalescer.done_seen() {
                        self.pending.push_back(Bytes::from_static(b"data: [DONE]\n\n"));
                    }
                }
            }
        }
    }
}

/// 会话是否带 accessToken（Node: `session?.auth?.accessToken` 真值判定）
pub(super) fn has_access_token(session: &Value) -> bool {
    session
        .get("auth")
        .and_then(|auth| auth.get("accessToken"))
        .and_then(Value::as_str)
        .map(|token| !token.is_empty())
        .unwrap_or(false)
}

/// 账号展示名（Node 的 `account.name || account.id`）。
///
/// **优先读 `displayName`**（`store_view::public_account` 注入的统一展示名，
/// 与前端 `displayNameOf` 同口径 —— 「以邮箱报名字」的三家在日志里也显示邮箱）；
/// 快照缺该键（旧快照缓存 / 手工构造的账号对象）时按旧口径回落 `name || id`。
pub(super) fn account_display(account: &Value) -> String {
    account
        .get("displayName")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            account
                .get("name")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .or_else(|| account.get("id").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

/// 限额日志里的账号文案：展示名 → 会话昵称 → 账号 id
/// （对应 Node 的 `target.account?.name || session.account?.nickname || accountId`）。
///
/// `displayName` 优先的理由见 [`account_display`]：账号页显示什么，日志里
/// 就是什么。会话昵称只在账号对象缺席（手工构造的会话）时兜底 —— 老代码
/// 的 `session.account.nickname` 形态保留不动。
pub(super) fn account_label(account: Option<&Value>, account_id: &str, session: &Value) -> String {
    account
        .map(account_display)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            session
                .get("account")
                .and_then(|account| account.get("nickname"))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| account_id.to_string())
}

/// 出口的可读描述（日志用）
pub(super) fn describe_proxy(proxy: Option<&ResolvedProxy>, system_proxy: bool) -> String {
    match proxy {
        Some(proxy) if !proxy.label.is_empty() => proxy.label.clone(),
        Some(proxy) => proxy.host.clone(),
        None if system_proxy => "系统代理".to_string(),
        None => "直连".to_string(),
    }
}

/// 账号公开形态里的优先级（日志里打的 `priority=N`）
pub(super) fn priority_of(account: &Value) -> Option<i64> {
    account.get("priority").and_then(Value::as_i64)
}

/// 限额文案里的恢复时间片段：`（<时间> 恢复）`，空串表示没有明确恢复时间
pub(super) fn reset_hint(reset_text: &str) -> String {
    if reset_text.is_empty() {
        String::new()
    } else {
        format!("（{reset_text} 恢复）")
    }
}

/// 恢复时间的本地化展示（对应 Node 的 `toLocaleString('zh-CN', { hour12:false })`）。
/// 与 errors.rs 的 reset_at_text 同口径：统一按 UTC+8 渲染，
/// 因为上游给的恢复时间本身就是 UTC+8 标定的，用本机时区会让用户对不上原文。
pub(super) fn format_reset_text(reset_at: f64) -> String {
    if !(reset_at > 0.0) {
        return String::new();
    }
    let Some(utc) = chrono::DateTime::from_timestamp_millis(reset_at as i64) else {
        return String::new();
    };
    // 固定偏移 +8 一定能构造成功；万一失败就给空串（这条只是日志文案，
    // 绝不能因为一个格式化失败把整个请求带崩 —— release 是 panic=abort）
    let Some(offset) = chrono::FixedOffset::east_opt(8 * 3600) else {
        return String::new();
    };
    utc.with_timezone(&offset)
        .format("%Y/%m/%d %H:%M:%S")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把一条转发流收干，返回下发给客户端的全部字节
    async fn drain(mut stream: ForwardStream) -> String {
        use futures::StreamExt;
        let mut output = Vec::new();
        while let Some(frame) = stream.next().await {
            output.extend_from_slice(&frame.unwrap());
        }
        String::from_utf8(output).unwrap()
    }

    /// 上游发完一帧正常数据后吐出一行不带换行的超长数据，后面还有内容：
    /// 单行超过上限时转发流必须就地断流 —— 已完整的帧照常下发，随后是
    /// 「错误帧 + [DONE]」，超限之后的内容一个字节都不再下发。
    #[tokio::test]
    async fn forward_stream_closes_with_an_error_frame_at_the_line_buffer_limit() {
        use crate::server::core::protocol::MAX_LINE_BYTES;
        let upstream = futures::stream::iter(vec![
            Ok::<_, std::io::Error>(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"before\"},\"finish_reason\":null}]}\n\n",
            )),
            Ok(Bytes::from(vec![b'a'; MAX_LINE_BYTES + 1])),
            Ok(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"after\"},\"finish_reason\":null}]}\n\n",
            )),
        ]);
        let stream = ForwardStream::from_translated(
            Box::pin(upstream),
            None,
            ConnectionGuard::new(Connections::new()),
            Arc::new(usage::RequestTelemetry::new()),
            FramePolicy::default(),
        );
        let output = drain(stream).await;
        let error_at = output
            .find("上游返回的单行数据过大，已中断")
            .expect("单行超限后必须下发错误帧");
        assert!(
            output.find("before").expect("超限之前已完整的帧照常下发") < error_at,
            "错误帧必须排在已下发的内容之后"
        );
        assert!(!output.contains("after"), "超限之后的内容不该再下发");
        assert!(output.ends_with("data: [DONE]\n\n"), "错误帧之后以 [DONE] 收尾");
    }

    #[tokio::test]
    async fn forward_stream_records_pre_coalesce_reasoning_timing_before_buffering() {
        let telemetry = Arc::new(usage::RequestTelemetry::new());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let producer = tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think1 \"}}]}\n\n",
            )));
            tokio::time::sleep(std::time::Duration::from_millis(240)).await;
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think2\"}}]}\n\n",
            )));
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{}\"}}]}}]}\n\n",
            )));
            let _ = tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n")));
        });
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let stream = ForwardStream::from_translated(
            Box::pin(upstream),
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry.clone(),
            FramePolicy::default(),
        );
        let output = drain(stream).await;
        let _ = producer.await;
        assert!(
            output.contains("think1 ") && output.contains("think2"),
            "输出应包含完整思考内容: {output}"
        );

        let snap = telemetry.snapshot();
        assert_eq!(snap.upstream_timing_rounds, 1);
        let summary = snap.upstream_stream_timing.expect("应当记录合并前上游计时摘要");
        let first = summary.first_reasoning_at.expect("应捕获首帧思考时刻");
        let last = summary.last_reasoning_at.expect("应捕获末帧思考时刻");
        assert!(
            last.saturating_sub(first) >= 200,
            "合并前思考跨度应保留真实间隔: {}ms",
            last.saturating_sub(first)
        );
    }
    #[tokio::test]
    async fn forward_stream_flushes_buffered_reasoning_after_max_wait() {
        use futures::StreamExt;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let _ = tx.send(Ok(Bytes::from_static(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"短思考\"}}]}\n\n".as_bytes(),
        )));
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut stream = ForwardStream::from_translated(
            Box::pin(upstream),
            None,
            ConnectionGuard::new(Connections::new()),
            Arc::new(usage::RequestTelemetry::new()),
            FramePolicy::default(),
        );
        // 即使上游保持打开且未凑满字符阈值，超过最大等待时间后也应立刻下发
        let first = tokio::time::timeout(
            std::time::Duration::from_millis(600),
            stream.next(),
        )
        .await
        .expect("定时冲刷应在等待窗口内触发")
        .expect("流不应提前结束")
        .expect("不应产生错误");
        let text = String::from_utf8_lossy(&first);
        assert!(text.contains("短思考"), "定时冲刷应下发已攒的思考文本: {text}");
        drop(tx);
    }

    #[tokio::test]
    async fn forward_stream_finishes_cleanly_after_done_grace_even_with_keepalives() {
        let telemetry = Arc::new(usage::RequestTelemetry::new());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let sender = tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
            )));
            let _ = tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n")));
            // `[DONE]` 之后持续发心跳注释且永不关流
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(12)).await;
                if tx.send(Ok(Bytes::from_static(b": keepalive\n\n"))).is_err() {
                    break;
                }
            }
        });
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let stream = ForwardStream::from_translated(
            Box::pin(upstream),
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry.clone(),
            FramePolicy::default(),
        )
        .with_done_grace(Duration::from_millis(60));
        let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
            .await
            .expect("[DONE] 后持续心跳应在短宽限期到期后立刻收口");
        sender.abort();
        assert!(output.contains("\"content\":\"ok\""), "正文应完整下发: {output}");
        assert_eq!(output.matches("data: [DONE]\n\n").count(), 1, "应恰好包含一个 [DONE]: {output}");
        assert!(!output.contains(": keepalive"), "[DONE] 后的心跳注释不应转发给客户端: {output}");
        assert!(!output.contains("\"proxy_error\""), "不应补错误帧: {output}");
        let snap = telemetry.snapshot();
        assert!(snap.error.is_none(), "正常收口不应记录错误: {:?}", snap.error);
        assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (10, 5, 15));
    }

    #[tokio::test]
    async fn forward_stream_treats_post_done_idle_timeout_as_normal_completion() {
        // 模拟用户将 stream_idle_seconds 设得比 done_grace 更短的场景
        let telemetry = Arc::new(usage::RequestTelemetry::new());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let _keep_open = tx.clone();
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":8,\"total_tokens\":20}}\n\ndata: [DONE]\n\n",
        )));
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let guarded = stall::idle_guard(Box::pin(upstream), Duration::from_millis(30));
        let stream = ForwardStream::from_translated(
            guarded,
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry.clone(),
            FramePolicy::default(),
        )
        .with_done_grace(Duration::from_millis(300));
        let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
            .await
            .expect("空闲超时早于 done_grace 时应立即按正常完成收口");
        assert!(output.contains("\"content\":\"done\""), "正文应完整保留: {output}");
        assert_eq!(output.matches("data: [DONE]\n\n").count(), 1, "不得重复补发 [DONE]: {output}");
        assert!(!output.contains("流式响应空闲超时"), "已完成响应不得被误报超时: {output}");
        let snap = telemetry.snapshot();
        assert!(snap.error.is_none(), "不应写入 telemetry.error: {:?}", snap.error);
        assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (12, 8, 20));
    }

    #[tokio::test]
    async fn forward_stream_does_not_duplicate_done_on_non_idle_error_after_done() {
        let telemetry = Arc::new(usage::RequestTelemetry::new());
        let upstream = futures::stream::iter(vec![
            Ok::<_, std::io::Error>(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
            )),
            Err(std::io::Error::other("connection reset by peer")),
        ]);
        let stream = ForwardStream::from_translated(
            Box::pin(upstream),
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry.clone(),
            FramePolicy::default(),
        );
        let output = drain(stream).await;
        assert_eq!(output.matches("data: [DONE]\n\n").count(), 1, "已发过 [DONE] 后不得追加第二个 [DONE]: {output}");
        assert!(output.contains("connection reset by peer"), "非空闲超时错误帧仍应下发: {output}");
        assert!(telemetry.snapshot().error.is_some(), "非空闲超时错误仍应记入 telemetry");
    }

    #[tokio::test]
    async fn forward_stream_drains_ready_inner_tail_error_after_done_grace_expires_under_backpressure() {
        use futures::StreamExt;

        // 场景 A：模拟背压超过 done_grace 时，内层（如 RpcStream::finish_done_grace）已就绪尾错误帧并记错
        let telemetry = Arc::new(usage::RequestTelemetry::new());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let inner_tel = telemetry.clone();
        struct BackpressuredInner {
            rx: tokio::sync::mpsc::UnboundedReceiver<Result<Bytes, std::io::Error>>,
            telemetry: Arc<usage::RequestTelemetry>,
            notified_on_close: bool,
        }
        impl Stream for BackpressuredInner {
            type Item = Result<Bytes, std::io::Error>;
            fn poll_next(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<Self::Item>> {
                match self.rx.poll_recv(cx) {
                    std::task::Poll::Ready(None) if !self.notified_on_close => {
                        self.notified_on_close = true;
                        // 模拟内层 RpcStream::finish_done_grace 在最后一次 poll 中排空 Done(Err) 并写入 telemetry
                        self.telemetry.note_error("插件收尾校验失败");
                        std::task::Poll::Ready(None)
                    }
                    other => other,
                }
            }
        }

        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
        )));
        let mut stream = ForwardStream::from_translated(
            Box::pin(BackpressuredInner {
                rx,
                telemetry: inner_tel,
                notified_on_close: false,
            }),
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry.clone(),
            FramePolicy::default(),
        )
        .with_done_grace(Duration::from_millis(30));

        // 消费完正文与 [DONE]，武装 done_grace_sleep
        let mut head = Vec::new();
        while !String::from_utf8_lossy(&head).contains("data: [DONE]\n\n") {
            let chunk = stream.next().await.expect("应产出帧").expect("不应出错");
            head.extend_from_slice(&chunk);
        }

        // 背压停顿期间内层已入队尾错误帧并关闭（同时外层 done_grace 已到期）
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"error\":{\"message\":\"tail plugin frame err\"}}\n\n",
        )));
        drop(tx);
        tokio::time::sleep(Duration::from_millis(70)).await;

        let mut tail = Vec::new();
        while let Some(frame) = stream.next().await {
            tail.extend_from_slice(&frame.expect("尾错误帧应按 Ok(Bytes) 排空下发"));
        }
        let tail_text = String::from_utf8(tail).unwrap();
        assert!(
            tail_text.contains("tail plugin frame err"),
            "宽限期到期后必须先排空内层已就绪的尾错误帧，不能抢先丢弃内层: {tail_text}"
        );
        assert_eq!(
            telemetry.snapshot().error.as_deref(),
            Some("插件收尾校验失败"),
            "必须给内层完成排空收尾的机会，不得吞掉内层错误"
        );

        // 场景 B：背压超过 done_grace 时，内层已有就绪的 Err(io::Error)
        let telemetry_b = Arc::new(usage::RequestTelemetry::new());
        let (tx_b, rx_b) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let _ = tx_b.send(Ok(Bytes::from_static(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
        )));
        let upstream_b = futures::stream::unfold(rx_b, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut stream_b = ForwardStream::from_translated(
            Box::pin(upstream_b),
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry_b.clone(),
            FramePolicy::default(),
        )
        .with_done_grace(Duration::from_millis(30));

        let mut head_b = Vec::new();
        while !String::from_utf8_lossy(&head_b).contains("data: [DONE]\n\n") {
            let chunk = stream_b.next().await.expect("应产出帧").expect("不应出错");
            head_b.extend_from_slice(&chunk);
        }
        let _ = tx_b.send(Err(std::io::Error::other("tail rpc failure")));
        tokio::time::sleep(Duration::from_millis(70)).await;

        let mut tail_b = Vec::new();
        while let Some(frame) = stream_b.next().await {
            tail_b.extend_from_slice(&frame.expect("错误应折成 SSE 错误帧"));
        }
        let tail_b_text = String::from_utf8(tail_b).unwrap();
        assert!(tail_b_text.contains("tail rpc failure"), "已就绪的 io::Error 不得被宽限期吞掉: {tail_b_text}");
        assert!(!tail_b_text.contains("data: [DONE]"), "已发过 [DONE] 后不得重复补发: {tail_b_text}");
        assert!(telemetry_b.snapshot().error.is_some(), "错误应记入 telemetry");
    }

    #[tokio::test]
    async fn forward_stream_bounds_ready_keepalive_drain_after_done_grace_expires() {
        use futures::StreamExt;

        let telemetry = Arc::new(usage::RequestTelemetry::new());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let _keep_open = tx.clone();
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":4,\"total_tokens\":10}}\n\ndata: [DONE]\n\n",
        )));
        let upstream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut stream = ForwardStream::from_translated(
            Box::pin(upstream),
            None,
            ConnectionGuard::new(Connections::new()),
            telemetry.clone(),
            FramePolicy::default(),
        )
        .with_done_grace(Duration::from_millis(30));

        let mut head = Vec::new();
        while !String::from_utf8_lossy(&head).contains("data: [DONE]\n\n") {
            let chunk = stream.next().await.expect("应产出帧").expect("不应出错");
            head.extend_from_slice(&chunk);
        }

        // 预先在通道塞入远超 MAX_DONE_GRACE_DRAIN 的同步就绪心跳，验证不会死循环或饿死
        for _ in 0..(MAX_DONE_GRACE_DRAIN * 4) {
            let _ = tx.send(Ok(Bytes::from_static(b": keepalive\n\n")));
        }
        tokio::time::sleep(Duration::from_millis(70)).await;

        let tail = tokio::time::timeout(Duration::from_millis(500), async {
            let mut buf = Vec::new();
            while let Some(frame) = stream.next().await {
                buf.extend_from_slice(&frame.expect("正常收口不应报错"));
            }
            buf
        })
        .await
        .expect("排空应受步数上限约束并迅速收口");
        assert!(tail.is_empty(), "心跳注释不应下发，且应在排空步数上限内干净收口: {:?}", String::from_utf8_lossy(&tail));
        let snap = telemetry.snapshot();
        assert!(snap.error.is_none(), "正常收口不应记错: {:?}", snap.error);
        assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (6, 4, 10));
    }

    #[test]
    fn plugin_session_id_supports_prompt_cache_key_and_dsh_header() {
        let empty = HeaderMap::new();
        let body_key = json!({ "prompt_cache_key": "codex-thread-1" });
        assert_eq!(plugin_session_id(&empty, &body_key), "codex-thread-1");

        let mut dsh_headers = HeaderMap::new();
        dsh_headers.insert(
            axum::http::header::HeaderName::from_static("x-deepseek-harness-session-id"),
            axum::http::HeaderValue::from_static("dsh-session-42"),
        );
        assert_eq!(plugin_session_id(&dsh_headers, &json!({})), "dsh-session-42");

        // 超过长度上限时忽略回落，避免异常超长会话键透传到插件
        let long_key = "a".repeat(1025);
        assert_eq!(
            plugin_session_id(&empty, &json!({ "prompt_cache_key": long_key })),
            ""
        );
        let mut long_headers = HeaderMap::new();
        long_headers.insert(
            axum::http::header::HeaderName::from_static("x-deepseek-harness-session-id"),
            axum::http::HeaderValue::from_str(&long_key).unwrap(),
        );
        assert_eq!(plugin_session_id(&long_headers, &json!({})), "");
    }
}
