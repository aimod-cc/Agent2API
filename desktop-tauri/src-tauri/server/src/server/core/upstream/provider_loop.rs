//! 全局账号队列的转发循环（从 `mod.rs` 拆出）。
//!
//! ── 一条队列，两层动作 ────────────────────────────────────
//! `mod.rs` 的 `forward()` 负责**协议无关的一次转发**：去重排队 → 交给本模块
//! → 把结果（流 / 聚合体）交还 axum。本模块负责**选谁去发**：
//!
//! ```text
//! 候选家 = 清单里有这个模型名的 provider（router::route_for_forward）
//! 账号循环：在候选家的全部账号里按**全局优先级**选一个
//!   └ 一次发送（该账号所属 provider 的适配器；含退避重试 + 401 刷新后重试一次）
//!        └ 429 → 标记该账号对该模型冷却，回到账号循环选下一个（可能换了一家）
//! ```
//!
//! 曾经是「外层按 provider 路由优先级轮询、内层在该家账号里选路」两层循环；
//! 现在各家的账号排在同一条队里，先用哪一家由账号优先级本身决定，provider
//! 只是每个账号的属性（决定用哪个适配器发）。候选池按 provider 过滤只剩一个
//! 目的：不把不提供该模型的家的账号放进来。
//!
//! ── 错误分类怎么驱动控制流（架构文档 §4.2 的三个动作）────────
//!   1. `QuotaLimited` → 标记该账号对该模型冷却 + 换下一个候选账号；
//!   2. `TokenExpired` → 调 `refresh_access_token` 刷新凭证，**同一账号**
//!      原样重试一次（只一次：再失败按普通失败处理，不会空转）；
//!   3. `Fatal` → 原样透传给客户端。
//!
//! 分类由适配器给出，本模块只按这三档行动 —— 于是「11128 要退避、6004 是限额」
//! 这类 provider 知识全在适配器里，本文件对「上游是哪一家」一无所知。
//!
//! ── 退避重试（11128）为什么留在这里 ─────────────────────────
//! 架构文档 §4.3 明确要求「11128 退避逻辑保持在转发层」：**循环**在这里
//! （打日志、睡、再发），而「哪个码要退避、退多久、文案怎么写」由适配器的
//! `retry_advice` 给出。这样既能满足契约，又不会让具体错误码漏进本文件。
//!
//! ── 有状态 provider 的分流（W5-T-d4，架构文档 §4.2.1）─────────
//! 有状态 provider（如 CatPaw；清单见各自 `mod.rs` 的 `is_stateful`）
//! **只替换「一次发送」，不替换账号循环**：选路、
//! telemetry 记账全部共用；不走 `build_chat_request` 那条路，因为会话式协议的
//! 「一次发送」是 round + turn + 工具循环，产出的是同形的 `ForwardOutcome`
//! 而不是 `reqwest::Response`。分流点是账号循环里的一处 `if adapter.is_stateful()`，
//! 实现见 `attempt_stateful`（只做「凭证 → 记账 → 转发 → 错误透传」；
//! 无状态路径的重试 / 刷新动作不套用，适配器给的 `classify_conversation_error`
//! 只取其中的限额**记账**语义，标记冷却后仍按队列顺延）。
//!
//! ── 内容处理（系统提示词 + 脱敏）在哪一步生效 ─────────────────
//! 见 `payload.rs`：两层处理只在某一家即将发送前落到**副本**上。本文件负责
//! 在正确时机调 [`send_body`]（选路与凭证就绪之后、构造请求之前），同一家
//! 同池同降级状态的发送体在本次请求内只算一次（换到同一家的另一个账号时复用）。
//!
//! ── 内容拦截的补救（动作 0）为什么也在本文件 ──────────────────
//! 上游按**逐字**匹配审核，撞上就是 HTTP 400 —— 那多半是客户端 system 模板
//! 的指纹误报（见 `core::sanitize`）。补救分两步：**换最小中性提示词立刻重发
//! 一次**（就在下面的账号内发送循环里，与 401 刷新重试同一位置），并触发降级
//! 状态机（`core::degrade`）让后续请求直接带中性提示词出门。两步都不换账号、
//! 不罚账号 —— 内容问题不是账号问题（照搬参考项目的 `ErrContentBlocked`）。
//!
//! ── 旁路记账（usage）────────────────────────────────────────
//! 每一轮账号尝试都 `telemetry.note_attempt(...)`，并带上 provider id ——
//! 报表按「实际承载这次请求的家」记账，而不是按客户端请求的模型名猜。
//!
//! 同一处还要配一次 `note_attempt_started(provider_id, account)`，并在本轮定局时
//! `finish_last_attempt(status, error)` —— 那一对写的是**尝试明细链**
//! （请求日志「重试」列的弹层要显示「A → B → C」），与 `note_attempt` 的
//! 「最后一次为准」不同，它是追加式历史。两个出口（成功 `break response`、
//! 失败 `Err(failure)`）各记一次，所以明细条数恒等于 `attempts`。
//! **改这里的任何一条出口路径时都要一并检查那两处**：漏一处就会让明细
//! 比 attempts 少一条（前端会显示一条「无状态码、无错误」的悬空项）。
//!
//! ── 逐请求的日志一律不进运行日志页（本次改造）───────────────────
//! 本文件里凡是「每转发一次就会发生」的事件（换号顺延、退避重试、401 刷新、
//! 限额降级、上游报错、代理回退）都只写**终端**（`console_line`）或**请求
//! 日志**（明细的 `error` / `retries` / `notice`）—— 运行日志页只留「不随
//! 请求量增长的网关自身状态事件」（启动、登录、账号增删改、凭证维护、
//! 模型目录刷新、定时任务、账号被标记限额）。判断一条日志该去哪边，就看
//! **它的条数会不会跟着用户发请求一起涨**。

use std::collections::HashMap;
#[cfg(test)]
use std::time::Duration;

use serde_json::{json, Value};

use crate::server::config;
use crate::server::core::account_store::policy_cooldowns::ClearedCooldown;
use crate::server::core::custom_providers;
use crate::server::core::protocol::strip_internal_fields;
use crate::server::core::providers::adapter::{
    ProviderAdapter, UpstreamErrorClass,
};
use crate::server::core::providers::custom::forward as custom_forward;
#[cfg(test)]
use crate::server::core::providers::adapter::{RetryAdvice, RetryDecision};
use crate::server::core::providers::readiness;
use crate::server::core::providers::{kind_from_id, meta};
#[cfg(test)]
use crate::server::core::providers::adapter::adapter_for;
// `ProviderKind` 只被 `provider_loop/tests.rs` 通过 `super::*` 用到；
// 生产代码已经不再需要它（分派改成 `adapter_by_id`）。留着这个 re-import
// 比让测试自己写全路径更贴合既有写法。
#[allow(unused_imports)]
use crate::server::core::providers::ProviderKind;
use crate::server::errors::{parse_quota_reset_at, GatewayError};
use crate::server::logging;

use super::payload::{send_body, ProviderContext, SendBody};
use super::request::TransportRequest;
use super::{
    account_display, account_label, cancellation, connections::ConnectionGuard, describe_proxy,
    refusal, rotate, ForwardOutcome, InFlightGuard, RouteTarget,
    UpstreamService,
    MAX_ROUTE_ATTEMPTS, MAX_ROUTE_ROUNDS, ROUTE_ROUND_WAIT_MS,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod retry_tests;

/// 上游一次请求的失败（已分类 + 已构好给客户端的错误）。
pub(super) struct OutboundFailure {
    /// 适配器给出的分类（决定编排动作）
    pub(super) class: UpstreamErrorClass,
    /// 给客户端的网关错误（状态码 / 文案 / 上游码）。
    ///
    /// 限额记录与事件上报也读它的 `message` —— 改造前 `markAccountLimited`
    /// 收的就是 `error.message`（`上游返回 429: {上游原文}`），
    /// accounts.json 里落的那段文案因此逐字不变。
    pub(super) error: GatewayError,
    /// 插件明确终止本次请求；不再刷新凭证、降级提示词或换账号。
    pub(super) stop: bool,
    pub(super) policy: crate::server::core::providers::policy::ErrorPolicy,
}

/// **原地重发**的退避预算（见 `send_with_retry` 的说明）。
///
/// 整份请求共用一份：从第一个账号开始扣，扣完后面的账号就不再原地重发。
/// 这就是「同一账号重试 N 次」在本实现里的口径（见 `config::RetrySettings`）。
///
/// 与「还能换几个账号」是**两套独立的预算**：那份归 `attempt_queue` 的
/// `switches_left` 管，两者互不抵扣。
///
/// `total` 只用于日志里的「第 n/N 次」，不参与判定 —— 判定看 `remaining`。
#[derive(Clone, Debug)]
pub(super) struct RetryBudget {
    /// 总共几次（日志用）
    pub(super) total: usize,
    /// 还剩几次
    pub(super) remaining: usize,
    wait_remaining_ms: u64,
    pub(super) policy: std::sync::Arc<config::error_policy::ErrorPolicySnapshot>,
    pub(super) model: String,
}

impl RetryBudget {
    #[cfg(test)]
    fn new(total: usize) -> Self {
        let policy = config::error_policy::snapshot();
        Self { total, remaining: total, wait_remaining_ms: policy.settings.wait_budget_seconds.saturating_mul(1000), policy, model: String::new() }
    }

    pub(super) fn from_snapshot(policy: std::sync::Arc<config::error_policy::ErrorPolicySnapshot>) -> Self {
        let total = policy.settings.resends as usize;
        Self { total, remaining: total, wait_remaining_ms: policy.settings.wait_budget_seconds.saturating_mul(1000), policy, model: String::new() }
    }

    pub(super) fn zero_resends(policy: std::sync::Arc<config::error_policy::ErrorPolicySnapshot>) -> Self {
        Self { total: 0, remaining: 0, wait_remaining_ms: 0, policy, model: String::new() }
    }

    pub(super) fn take_retry(&mut self, delay_ms: u64) -> bool {
        if self.remaining == 0 || delay_ms > self.wait_remaining_ms { return false; }
        self.remaining -= 1;
        self.wait_remaining_ms -= delay_ms;
        true
    }

    /// 已经用掉几次（适配器要这个来写文案）
    pub(super) fn used(&self) -> usize {
        self.total.saturating_sub(self.remaining)
    }

    pub(super) fn can_wait(&self, delay_ms: u64) -> bool {
        self.remaining > 0 && delay_ms <= self.wait_remaining_ms
    }
}

/// 换账号前扣一次预算：还能换返回 true，已经换满返回 false。
///
/// 换满时顺手写一行终端日志 —— 这是「为什么这次只试了 N 个账号就收尾」的
/// 唯一落点（请求日志的尝试链只显示试过谁，不回答为什么停在那个数）。
///
/// 所有失败顺延都计入同一份上限，429 也不例外。
pub(super) fn take_switch(switches_left: &mut usize, total: usize) -> bool {
    if *switches_left == 0 {
        logging::console_line(
            "[Upstream]",
            &format!("⚠️ 换账号次数已用尽（最多 {total} 个），不再顺延，返回本次错误"),
        );
        return false;
    }
    *switches_left -= 1;
    true
}

/// 一轮候选扫完之后：前两轮等 3 秒再清空本轮已试集合重扫；第三轮不再重扫，
/// 转入最后的并发准入队列（是否真的能排队由 `account_admission` 判定）。
///
/// `exhausted` 只会在 `finish_failure` 确认「没有下一个可用对象」时置 true；
/// 硬终止 / 指定账号 / 回放拦截不会走到这里，避免把不可重试的失败误重试三轮。
async fn route_round_after_exhaustion(
    ctx: &ProviderContext<'_>,
    tried_ids: &mut Vec<String>,
    switches_left: &mut usize,
    switch_total: usize,
    round: &mut usize,
    queue_phase: &mut bool,
    exhausted: bool,
) -> Result<bool, GatewayError> {
    if !exhausted || *queue_phase { return Ok(false); }
    if *round < MAX_ROUTE_ROUNDS {
        logging::console_line("[Upstream]", &format!(
            "路由第 {}/{} 轮候选耗尽，等待 {}ms 后重扫",
            *round, MAX_ROUTE_ROUNDS, ROUTE_ROUND_WAIT_MS));
        wait_route_round(ctx).await?;
        *round += 1;
        tried_ids.clear();
        *switches_left = switch_total;
        logging::console_line("[Upstream]", &format!("路由进入第 {}/{} 轮，本轮已试集合已清空", *round, MAX_ROUTE_ROUNDS));
        return Ok(true);
    }
    *queue_phase = true;
    tried_ids.clear();
    *switches_left = switch_total;
    let queue_wait = crate::server::core::runtime_capacity::limits().queue_wait_seconds;
    logging::console_line("[Upstream]", &format!(
        "路由 {} 轮候选均耗尽：转入并发准入队列，等待槽位最多 {} 秒；没有并发满的候选则直接 429",
        MAX_ROUTE_ROUNDS, queue_wait));
    Ok(true)
}

async fn wait_route_round(ctx: &ProviderContext<'_>) -> Result<(), GatewayError> {
    let token = ctx.telemetry.cancel_token();
    let delay = std::time::Duration::from_millis(ROUTE_ROUND_WAIT_MS);
    match token {
        Some(token) => tokio::select! {
            biased;
            _ = token.cancelled() => Err(cancellation::cancelled_error()),
            _ = tokio::time::sleep(delay) => Ok(()),
        },
        None => { tokio::time::sleep(delay).await; Ok(()) },
    }
}

fn route_rounds_exhausted_error(error: &GatewayError) -> GatewayError {
    let mut out = GatewayError::with_status(429,
        "连续 3 轮路由均未找到可用账号，且当前没有并发已满、可排队等待的候选；请稍后重试")
        .with_code("route_unavailable").with_retry_after_seconds(1);
    if let Some(snapshot) = error.route_snapshot() {
        out = out.with_route_snapshot(snapshot.clone());
    }
    out
}

fn select_error_can_wait_round(error: &GatewayError) -> bool {
    matches!(error.code.as_deref(), Some("route_empty" | "routing_cooldown" | "account_cooling_down"))
}

/// 失败处理统一入口：先跑统一错误规则，再决定是继续换号、进入下一轮，
/// 还是交给调用方收尾。返回 `true` = 调用方应 `continue 'accounts`。
#[allow(clippy::too_many_arguments)]
async fn handle_upstream_failure(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    providers: &[&str],
    keys: &rotate::CooldownKeys<'_>,
    target: &RouteTarget,
    error: &mut GatewayError,
    tried_ids: &mut Vec<String>,
    switches_left: &mut usize,
    switch_total: usize,
    sticky: super::error_policy_finish::StickyContext<'_>,
    route_round: &mut usize,
    queue_phase: &mut bool,
) -> Result<bool, GatewayError> {
    let mut exhausted = false;
    if super::error_policy_finish::finish_failure(
        service, ctx, providers, keys, target, error, tried_ids, switches_left, switch_total,
        sticky, &mut exhausted,
    ) {
        return Ok(true);
    }
    route_round_after_exhaustion(ctx, tried_ids, switches_left, switch_total, route_round, queue_phase, exhausted).await
}

/// 失败之后往队列的下一个账号**顺延**：动作 3 与「构造期本地失败」共用的一条路。
///
/// 做四件事，顺序与原来逐字一致：把这一轮的账号记进 `tried_ids` → 问队列还有没有
/// 没试过的账号 → 扣一次换号预算 → 打一行顺延日志。返回 `true` = 调用方应当
/// `continue 'accounts`；返回 `false` = 「没有下一个账号」或「换号预算用尽」，
/// 调用方把本次错误原样返回客户端。
///
/// ── 为什么预算在「问完有没有下一个」之后才扣 ────────────────
/// 队列里没人时这次失败就是终态，不该白吃一个换号额度。反过来写的话，「最后一个
/// 账号失败」也会把额度扣光，而同一份请求后面的判定读的就是这个额度。
///
/// ── 为什么这两个调用点共用一个函数 ─────────────────────────
/// 判据与记账必须完全同源 —— 「一次请求最多牵连几个账号」这条闸门迟早只在一处
/// 生效。两处各写一遍的话，改预算口径的人要同时记得两个地方。
/// （**不含** 429 降级与会话式/自定义那两条：429 那条不受换号预算管、还要写限额
/// 事件，会话式与自定义的措辞与记账号的时机也不同 —— 见各自的代码处说明。）
///
/// `stage` 只影响日志措辞（「转发失败」/「在本机就发不出去」），不参与任何判定。
#[allow(clippy::too_many_arguments)]
fn defer_to_next_account(
    service: &UpstreamService,
    provider_ids: &[&str],
    cooldown_keys: &rotate::CooldownKeys<'_>,
    tried_ids: &mut Vec<String>,
    target: &RouteTarget,
    session: &Value,
    provider_id: &str,
    model: &str,
    stage: &str,
    status_code: i32,
    switches_left: &mut usize,
    switch_total: usize,
    pinned: Option<&str>,
    request_routing: &super::route_context::RequestRouting,
) -> bool {
    if let Some(account_id) = target.attempt_key() {
        if !tried_ids.contains(&account_id) {
            tried_ids.push(account_id);
        }
    }
    let Some(next) =
        rotate::pick_next_account(service, provider_ids, cooldown_keys, tried_ids, pinned, request_routing)
    else {
        return false;
    };
    if !take_switch(switches_left, switch_total) {
        return false;
    }
    let next_home = {
        let next_provider = rotate::provider_of(&next);
        if next_provider == provider_id {
            String::new()
        } else {
            format!(
                "，切换提供商 → {}",
                kind_from_id(next_provider)
                    .map(|kind| meta(kind).label)
                    .unwrap_or(next_provider)
            )
        }
    };
    // 只在终端：请求日志那侧由「本轮明细（账号 + 错误）+ 下一轮的明细」完整表达
    // 这条顺延链 —— 这行日志里除了这两者之外没有第三个信息。
    logging::console_line(
        "[Upstream]",
        &format!(
            "⚠️ 账号 {} 对模型 {model} {stage}（HTTP {status_code}），\
             按队列顺延 → {}（优先级 {}{next_home}）",
            account_label(target.account.as_ref(), &target.account_id.clone().unwrap_or_default(), &session),
            account_display(&next),
            next.get("priority")
                .and_then(Value::as_i64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
        ),
    );
    true
}

/// 瞬时 HTTP 状态码：适配器没声明专属重试时，按全局重试设置原样重发再看一眼。
///
/// 只收 408（请求超时）与 5xx（网关 / 服务器错误）—— 都是上游或链路自己的
/// 抖动，重试才有意义。**不含 429**：那是限额，走「账号冷却 + 换号」的分类
/// 动作（见模块头的三个动作），对同一账号原地重试只会白等一个间隔。
/// **也不含 [`readiness::LOCAL_PRECONDITION_STATUS`]（556）**：那个码说的是
/// 「这一次转发从未发生」，原地重发第二次与第一次的结果必然是同一个失败 ——
/// 它的出路只有换号一条（见 [`defer_to_next_account`]）。
#[cfg(test)]
const TRANSIENT_RETRY_STATUSES: &[u16] = &[408, 500, 502, 503, 504];

/// 按**请求体字节数**拒收的状态码：这一档的结论只由「这份 body 有多大」决定，
/// 重发同一份字节必然得到同一个失败 ⇒ 不进原地重发（见 [`fallback_retry_advice`]）。
///
/// 与 [`TRANSIENT_RETRY_STATUSES`] 相反：那三个码说的是「上游或链路自己抖了一下」，
/// 再看一眼有意义；413 没有任何会变的量。
#[cfg(test)]
const PAYLOAD_SIZE_REJECTION_STATUSES: &[u16] = &[413];

/// 按**请求的路由 / 模型名**拒收的状态码：上游在解析请求时就没找到目标
/// （模型不在这一家的套餐里、路由不存在），结论只由「这份 body 长什么样」决定，
/// 同一账号重发同一份 body 必然得到同一个 404 ⇒ 不进原地重发，
/// 换账号才是有意义的动作（别的账号可能有这个模型）。
///
/// 实测形状（issue #255）：OfficeAce 对目录里有、套餐里没有的名字回
/// `404 {"code":null,"message":"Invalid model."}`，旧判据把它当普通 Fatal，
/// 原地重发 3 次 × 5 秒才换号——客户端白等 15 秒，换来的还是同一个 404。
///
/// 与 [`PAYLOAD_SIZE_REJECTION_STATUSES`] 分成两个常量而不是合一：
/// 一个是「字节」，一个是「名字」，出处与措辞不同，将来各自的排除面也可能变。
#[cfg(test)]
const DETERMINISTIC_NOT_FOUND_STATUSES: &[u16] = &[404];

/// 轮询出网档（`core::proxy_rotate`）在 429 时**原地换出口**的次数上限。
///
/// 为什么是 3：OpenCode Zen 免费档的 429 按 IP 判（这个出口的额度用完），换出口
/// 就有机会过；但一次请求也不该无限换下去 —— 池里几十个出口全试一遍意味着
/// 几十次往返，客户端白等。换满 3 个仍 429，按「这台账号此刻确实被上游拒了」
/// 收尾（走既有的按模型冷却 + 顺延下一个账号），与没有轮询时的行为一致。
const MAX_ROTATE_EXIT_RETRIES: usize = 3;

/// 这次的失败状态码是否命中「指定错误码直接换号」名单（设置页「通用 → 请求重试」）。
///
/// 命中的失败**跳过本账号**：不进 [`send_with_retry`] 的原地重发，也不做同
/// 账号的补救动作（内容拦截换提示词、401 刷新凭证 —— 那两个同样是「同一账号
/// 再发一次」），直接换下一个账号继续试（与动作 3 同一条顺延路，受「切换
/// 账号重试次数」管）。换满或队列里没有没试过的账号时，错误才原样给客户端。
/// 所以判定点放在那两个补救动作之前。
///
/// 传输层失败（DNS / 代理 / 连接）没有上游状态码，不受名单管。
/// `status_code` 是 `i64` 形态（GatewayError 存的是 `i32`，这里统一收宽），
/// 负值 / 越界不可能是 HTTP 状态码，按「不在名单」处理。
#[cfg(test)]
fn direct_switch_status(status: i64) -> bool {
    u16::try_from(status)
        .map(|code| config::retry_settings().no_retry(code))
        .unwrap_or(false)
}

/// 瞬时 HTTP 错误的统一退避建议（设置页「请求重试」的全局兜底）。
///
/// `remaining` 是原地重发**还剩几次**（见 [`RetryBudget`] 的说明）；
/// 用尽即返回 None，由调用方收敛成终态错误。
#[cfg(test)]
pub(super) fn transient_retry_advice(status: u16, remaining: usize) -> Option<RetryAdvice> {
    if remaining == 0 || !TRANSIENT_RETRY_STATUSES.contains(&status) {
        return None;
    }
    Some(RetryAdvice {
        delay_ms: config::retry_settings().delay_ms(),
        reason: format!("上游瞬时错误（HTTP {status}）"),
    })
}

/// 传输层失败（DNS / 代理 / 连接）的统一退避建议：与瞬时 HTTP 错误同一套设置。
///
/// 原因取错误自带的简短形态（`UpstreamRequestError::reason`）：连接超时与
/// 等待响应头超时各自带设置页旋钮名与实际秒数，其余统一「上游连接失败」。
#[cfg(test)]
fn transport_retry_advice(error: &super::request::UpstreamRequestError, remaining: usize) -> Option<RetryAdvice> {
    if remaining == 0 {
        return None;
    }
    Some(RetryAdvice {
        delay_ms: config::retry_settings().delay_ms(),
        reason: error.reason.clone(),
    })
}

/// 兜底退避建议：**非限额**的上游错误，在换账号之前先在同一账号上重发。
///
/// ── 为什么需要这一档 ────────────────────────────────────────
/// 前两档都有明确的适用面：适配器专属判定只覆盖它认识的那几个码
/// （workbuddy 只认 11128 敏感词），瞬时状态码只收 408/5xx。两者都不命中时，
/// 请求会直接跳到「换账号」—— 而设置页那个「同一账号重试次数」**一次都没用上**。
/// 用户实测：填了 3，一次 400 却看到 6 个账号各试一次、重试链里
/// `retries` 全空（2026-09）。
///
/// 语义上这就是该设置项的字面承诺：**先在这个账号上多试几次，不行再换人**。
/// 判据放在「分类之后」而不是「按状态码硬编码」，是因为 400 这类码的含义
/// 完全由上游决定（同一个 400 可能是报文非法、也可能是上游自己状态不一致），
/// 网关无从分辨 —— 而重发的代价只是一个间隔，换号的代价是消耗另一个账号的
/// 额度与一次可能的限额标记。先重发更划算。
///
/// ── 排除项（各自有更合适的动作）─────────────────────────────
///   - `QuotaLimited`（429 / 限额码）：那是账号级限额，走「标记冷却 + 换号」，
///     在原地重发只会白等一个间隔（与 [`TRANSIENT_RETRY_STATUSES`] 不收 429
///     同一条理由）；
///   - `TokenExpired`（401）：有专属动作（刷新凭证后同账号重试一次），
///     走到这里说明已经刷过一轮仍失败，重发没有新变量；
///   - `ContentBlocked`（内容策略拦截）：也有专属动作（换中性提示词重发一次，
///     见 `attempt_queue` 的动作 0），走到这里说明那次补救已经用掉 ——
///     再原地重发同一份 body 结论不变（拦的是字节，不是账号）；
///   - `Fatal` + **413**（见 [`PAYLOAD_SIZE_REJECTION_STATUSES`]）：上游入口按请求体
///     字节数拒收（实测 Loomy 的网关回 `{"error_code":"APIG.0201","error_msg":
///     "Request entity too large"}`），判据里没有任何会变的量。而代价不对称：
///     每次往返约 13 秒 + 一个 5 秒间隔，三次下来客户端的 60 秒等待墙先到，
///     面板里只剩下「408 客户端在响应完成前断开」，真实成因埋在 attempt_details。
#[cfg(test)]
pub(super) fn fallback_retry_advice(
    class: &UpstreamErrorClass,
    remaining: usize,
    status: u16,
) -> Option<RetryAdvice> {
    if remaining == 0 {
        return None;
    }
    match class {
        UpstreamErrorClass::QuotaLimited { .. }
        | UpstreamErrorClass::TokenExpired { .. }
        | UpstreamErrorClass::ContentBlocked { .. } => None,
        // 体积被入口拒收：重发同一份字节只会得到同一个 413（换号也一样，但那是
        // 编排层的事，这里只撤「原地再发一次」这一件事）
        UpstreamErrorClass::Fatal { .. }
            if PAYLOAD_SIZE_REJECTION_STATUSES.contains(&status)
                || DETERMINISTIC_NOT_FOUND_STATUSES.contains(&status) =>
        {
            None
        }
        UpstreamErrorClass::Fatal { .. } => Some(RetryAdvice {
            delay_ms: config::retry_settings().delay_ms(),
            reason: format!("上游错误（HTTP {status}），换账号前先原地重发"),
        }),
    }
}

/// 退避重试的运行日志行：`⚠️ {原因}；{n} 秒后重试（第 {i}/{N} 次）`。
///
/// 原因来自 `RetryAdvice::reason`（provider 专属措辞），进度由这里补 ——
/// 「第几次 / 共几次」只有编排层知道（预算归 [`RetryBudget`]，适配器只看到
/// 一个已经算好的数）。改造前这句整句由适配器与两个兜底函数各自拼好，
/// 措辞与现在一致，只是分隔符统一成「；」（原先瞬时错误与连接失败那两句用「，」）。
#[cfg(test)]
fn retry_log_line(reason: &str, delay_ms: u64, used: usize, total: usize) -> String {
    format!("⚠️ {reason}；{} 秒后重试（第 {used}/{total} 次）", delay_ms / 1000)
}

/// 转发入口：在候选家的全部账号里按全局优先级逐个尝试。
///
/// `slot` 是在途槽位凭证（`&mut` 是因为它只在**成功转为流式**时才被取走，
/// 失败重试时仍由本函数持有；见 `InFlightGuard` 的说明）。
/// `connections` 同理是账号级活跃连接的凭证：本函数按选中的账号改绑它，
/// 成功转流式时移交给响应流。
pub(super) async fn forward_with_providers(
    service: &UpstreamService,
    ctx: ProviderContext<'_>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<ForwardOutcome, GatewayError> {
    let model = model_of(ctx.body);
    if ctx.routing.group.is_some() {
        // 路由组请求的初始占位快照：真正选到账号后会被 `target.decision` 覆盖，
        // 但「一个都没选中就失败」时留下的就是这一份 —— 所以这里必须把成员级
        // blocked 全量（不是前 12 条）和按原因聚合一起带上，否则事后只能看到
        // 「都没有可用」却不知道是熔断、并发还是模型权限。
        let blocked: Vec<_> = ctx.routing.group_projection.blocked.iter().cloned().collect();
        let mut by_reason = serde_json::Map::new();
        for entry in &ctx.routing.group_projection.blocked {
            let Some(state) = entry.get("state").and_then(Value::as_str) else { continue; };
            let count = by_reason.get(state).and_then(Value::as_u64).unwrap_or(0) + 1;
            by_reason.insert(state.to_string(), Value::from(count));
        }
        ctx.telemetry.set_route_decision(json!({ "scope": ctx.routing.scope, "configSnapshot": ctx.routing.json(),
            "strategy": ctx.routing.settings.strategy.as_str(), "sticky": ctx.routing.settings.sticky.as_str(),
            "ordered": [], "blocked": blocked, "blockedByReason": by_reason,
            "orderedTotal": ctx.routing.group_projection.accounts.len(), "blockedTotal": ctx.routing.group_projection.blocked.len() }));
    }
    // 候选家来自 `route_for_forward`（目录里没有这个模型名时会回落成默认
    // provider 一家；模型有家承载但全被禁用时**不回落**，见那个函数）——
    // 本函数是唯一消费方，日志也打在这里。
    //
    // 例外：`ignore_model_gate`（模型测试的直达跳）不走按模型路由 —— 被测的行
    // 可能还没启用（先测通、再决定启不启用是测试的用法），「全被关闭 → 空链」
    // 的门禁会把被测对象挡在门外。候选直接取 Key 白名单（测试恒带
    // `provider_only`，就是被钉住的那一家）；发送侧的按家改写照常走生产语义，
    // 关闭的默认绑定解析不出目标、名字原样直发，见 `ForwardRequest` 的说明。
    let candidates = if let Some(provider) = &ctx.direct_provider {
        vec![provider.clone()]
    } else if ctx.routing.group.is_some() {
        if ctx.images.is_some() { return Err(GatewayError::bad_request("对话路由组不能用于图片生成")); }
        if ctx.embeddings { return Err(GatewayError::bad_request("对话路由组不能用于嵌入向量请求")); }
        if ctx.rerank { return Err(GatewayError::bad_request("对话路由组不能用于重排请求")); }
        ctx.routing.providers(Vec::new())
    } else if ctx.ignore_model_gate {
        ctx.key_scope
            .map(crate::server::core::key_scope::KeyScope::allowed_provider_ids)
            .unwrap_or_default()
    } else if let Some(operation) = ctx.images {
        ctx.routing.providers(crate::server::core::providers::images::operation_providers(&model, operation))
    } else if ctx.embeddings {
        ctx.routing.providers(crate::server::core::providers::embeddings::embedding_providers(&model))
    } else if ctx.rerank {
        ctx.routing.providers(crate::server::core::providers::rerank::rerank_providers(&model))
    } else {
        let available = crate::server::core::providers::catalog::forwarding_providers(&model);
        // 压缩目标在入口校验后被删除时应报错，不能落到普通请求的默认提供商兜底。
        let available = if !ctx.compact_routed && available.is_empty() && crate::server::core::providers::catalog::providers_for_model(&model).is_empty() {
            vec![crate::server::core::providers::DEFAULT_PROVIDER_ID.to_string()]
        } else { available };
        ctx.routing.providers(available)
    };
    let candidates: Vec<_> = if ctx.images.is_some() || ctx.embeddings || ctx.rerank || ctx.routing.group.is_some() {
        candidates
    } else {
        candidates.into_iter().filter(|provider| {
            !crate::server::core::providers::images::provider_model_is_image(provider, &model)
                && !crate::server::core::providers::embeddings::provider_model_is_embedding(provider, &model)
                && !crate::server::core::providers::rerank::provider_model_is_rerank(provider, &model)
        }).collect()
    };
    if !ctx.compact_routed && ctx.routing.group.is_none() && crate::server::core::providers::catalog::providers_for_model(&model).is_empty() {
        logging::verbose(
            "[Upstream]",
            &format!(
                "模型 {} 不在聚合目录中，按默认提供商转发",
                if model.is_empty() { "(未指定)" } else { &model },
            ),
        );
    }
    if candidates.is_empty() {
        if ctx.routing.group.is_some() {
            return Err(GatewayError::with_status(503, "此路由组没有参与成员，请在路由页加入模型；未回退全局或默认提供商").with_code("route_empty"));
        }
        // 空链有两条来源（见 `route_for_forward`）：注册表里连默认 provider 都
        // 没有，或者这个名字的承载家**全被关闭**（那时不回落默认家）。后者是
        // 用户可操作的，文案要指出去哪儿改，不能只说「没有可用的提供商」。
        if crate::server::core::providers::catalog::model_blocked_everywhere(&model) {
            return Err(GatewayError::with_status(
                404,
                format!(
                    "模型已在网关中关闭: {model}。完整列表见 GET /v1/models"
                ),
            )
            .with_code("model_not_found"));
        }
        if let Some(profile) = &ctx.routing.profile {
            let hint = if !ctx.routing.scope.is_empty() {
                "请在路由页该模型的独立配置中添加或启用提供商"
            } else if profile.scope() == config::RoutingProviderScope::Selected {
                "请在路由页「全局配置 → 参与范围」中改为自动参与，或将提供商加入指定名单"
            } else {
                "请在路由页「全局配置」中恢复已停用的提供商"
            };
            return Err(GatewayError::with_status(
                503,
                format!("模型 {model} 没有可参与转发的提供商：当前路由的参与范围将候选全部排除。{hint}"),
            ));
        }
        if ctx.compact_routed {
            return Err(GatewayError::with_status(404, format!(
                "压缩目标模型 {model} 已不可用，未回退默认提供商或原模型"
            )).with_code("model_not_found"));
        }
        return Err(GatewayError::new("没有可用的提供商，无法转发"));
    }
    // ── Key 的可用提供商白名单（R9，参考 OmniProxy 的 `filterRoutesForKey`）──
    // 位置照抄 OmniProxy：**在候选链与选路之间**过滤 —— 候选链仍然是「哪些家
    // 能提供这个模型」（能力事实），白名单只把其中不被允许的那几家剔除。
    // 过滤与「全被排除时的错误」都在 `filter_by_key_scope` 里（它要能提前返回
    // 错误，所以返回 Result）。
    let candidates = filter_by_key_scope(candidates, ctx.key_scope, &model)?;
    let candidates = super::native_payload::filter_candidates(&ctx, candidates)?;
    // 候选链已是 id 空间（`route_for_forward` 的返回值，见 router 的模块头）：
    // 内置家与自定义家的 id 同列，自定义 id 直接透传给选路与分派。
    let provider_ids: Vec<&str> = candidates.iter().map(String::as_str).collect();
    // 映射扩池的提示：链比本名承载家长，说明追加了映射的提供商（选路顺序仍是
    // 原生优先）。用户看到请求落到映射家时，这里与发送侧的改写日志对得上。
    let with_mapping = crate::server::core::model_rules::shared()
        .mappings_of(&model)
        .len() > 0;
    logging::verbose(
        "[Upstream]",
        &format!(
            "候选提供商 {}（按账号全局优先级选路{}）",
            provider_ids.join(" / "),
            if with_mapping { "，含映射" } else { "" },
        ),
    );
    if ctx.images.is_none()
        && !ctx.embeddings
        && !ctx.rerank
        && ctx.pinned_account.is_none()
        && !ctx.ignore_model_gate
        && !ctx.compact_routed
        && !ctx.title_routed
        && !ctx.routing.requires_account()
        && ctx.direct_provider.is_none()
        && ctx.vision.is_none()
    {
        let group_id = ctx.routing.group.as_ref().map(|group| group.id.as_str());
        if let Some(parallel) = ctx.parallel_policy.settings.resolve_for(group_id, &model) {
            if let Some(outcome) = super::parallel_loop::try_forward_parallel(
                service,
                &ctx,
                &provider_ids,
                &parallel,
                slot,
                connections,
            )
            .await?
            {
                return Ok(outcome);
            }
        }
    }
    crate::server::core::plugin_host::account_egress::scope(
        ctx.telemetry,
        attempt_queue(service, &ctx, &provider_ids, slot, connections),
    ).await
}

/// 按网关 Key 的**可用提供商**白名单过滤候选链（R9，照抄 OmniProxy 的
/// `filterRoutesForKey` 在「候选链与选路之间」的位置）。
///
/// 不把这个过滤塞进 `route_for_forward`：那个函数的返回值还背着别的语义
///（「未知模型」与「全被禁用」的区分，见它的模块头），而白名单是**逐请求**的
/// 东西，混进去会让「路由结果」变成与请求相关的量。
///
/// 候选链是 id 空间（内置家 + 自定义家同列）：`KeyScope` 的提供商白名单本来
/// 就是 id 字符串数组（见 `core::key_scope`），两种 id 直接可比 —— 自定义 id
/// 在这里不需要任何转换，勾了就放行、没勾就被剔除，与内置家同一判据。
///
/// ── 白名单把候选全部排除时给一条**可读错误**（本需求明确要求的一条）──
/// 照抄 OmniProxy「空候选必有明确 404」的做法（它那里也是
/// `fail(res, ..., 404, 'model_not_found')`），但文案要点出真正的原因：
/// 不是模型不存在，而是这把 Key 不允许提供它的那些家 —— 后者会让人去查
/// 「模型管理」页的启停，而真正要改的是 Key 的可用提供商。
///
/// 与同文件其它错误路径一样：**绝不静默失败、绝不 panic**
///（release 是 panic=abort，落到那个分支会带走整个桌面应用）。
fn filter_by_key_scope(
    candidates: Vec<String>,
    scope: Option<&crate::server::core::key_scope::KeyScope>,
    model: &str,
) -> Result<Vec<String>, GatewayError> {
    let Some(scope) = scope.filter(|scope| scope.restricts_providers()) else {
        // 没有 scope / 这个维度不限制 —— 原样放行（绝大多数请求走这条）
        return Ok(candidates);
    };
    let kept: Vec<String> = candidates
        .iter()
        .filter(|id| scope.allows_provider(id))
        .cloned()
        .collect();
    if !kept.is_empty() {
        return Ok(kept);
    }
    // 只在**终端**留痕：这条拒绝会作为 GatewayError 一路抛回入口，
    // 由 `api::chat` / `api::protocol` 记进请求日志的「错误」列（同一个原因、
    // 更完整的措辞），运行日志页因此不再为每一次被拒的请求写一行。
    logging::console_line(
        "[Security]",
        &format!(
            "🚫 请求被网关 Key 的可用提供商拒绝: 模型 {model}（{}）",
            scope.describe()
        ),
    );
    Err(GatewayError::with_status(
        404,
        format!(
            "模型 '{model}' 不可用：提供它的提供商都不在这把网关 Key 的可用提供商列表里（{}）",
            scope.describe()
        ),
    )
    .with_code("model_not_found"))
}

/// 账号循环：每一轮从候选池里按全局优先级选一个账号，用它所属家的适配器发一次。
///
/// 按 `is_stateful` 分流（架构文档 §4.2.1）：
///   - 无状态（workbuddy / 小浣熊 / AutoClaw）→ 下面这段「构造请求 → 发送 →
///     按分类动作」；
///   - 有状态（CatPaw）→ [`attempt_stateful`]（一次会话式转发；外层分类记账并顺延）。
async fn attempt_queue(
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
    let conv_key = super::route_state::RouteState::conversation_key(ctx.client_headers, &ctx.body);
    let sticky_generation = service.route.sticky_generation();
    let sticky = super::error_policy_finish::StickyContext {
        key: &conv_key,
        model: &model,
        generation: sticky_generation,
    };
    let sticky_source = super::route_state::RouteState::conversation_source(ctx.client_headers, &ctx.body);
    if !conv_key.is_empty() {
        let mut decision = json!({
            "sessionId": super::route_sticky::entry_id(&conv_key, &model), "sessionSource": sticky_source,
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
    // 一轮 = 把当前可用候选扫一遍。前两轮扫完等 3 秒重扫，第三轮之后进入
    // 并发准入队列；这样 100 个账号不会在旧的 100 次总上限下「刚好一轮就结束」。
    let mut route_round = 1usize;
    let mut queue_phase = false;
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
    // ── 换号预算的**下限**是整条候选队列 ─────────────────────────
    // 用户填的 `switches` 表达「最多换几次」，但它不能比候选队列还短：
    // 队列里有 N 个没试过的候选时提前收尾，就是把「换一个本来能答上来的
    // 账号/提供商」变成「直接 400 给下游」。生产上的形状就是 21 个候选、
    // 默认 10 次预算 —— 试到第 10 个（全是同一家的工具预算 400）就收尾，
    // 而排在第 12 位、不做工具模拟的那家其实一条就 200。
    //
    // 所以取 `max(用户值, 队列规模)`，再受转发层的 `MAX_ROUTE_ATTEMPTS`
    // 约束（那才是防死循环的硬闸）。
    let queue_cap = rotate::scoped_account_cap(service, provider_ids, cooldown_keys.request_model(),
        ctx.pinned_account, Some(&ctx.routing));
    // 配成 0 是显式的「不换号」，尊重它；其余情况一律按队列规模兜底。
    let configured = ctx.error_policy.settings.switches as usize;
    let switch_total = if configured == 0 { 0 } else { configured.max(queue_cap).min(MAX_ROUTE_ATTEMPTS) };
    let mut switches_left = switch_total;
    let mut decision = ctx.telemetry.route_decision().unwrap_or_else(|| json!({}));
    decision["errorPolicyConfig"] = json!({ "revision": config::error_policy::revision(&ctx.error_policy),
        "resends": budget.total, "switches": switch_total, "waitBudgetSeconds": ctx.error_policy.settings.wait_budget_seconds });
    // 路由轮次与最终排队预算是两套独立口径：`switches` 是一轮内的换号上限，
    // `maxAttempts` 是 3 轮的总硬上限，`queueWaitSeconds` 是第 3 轮后的准入排队。
    decision["routeRetryConfig"] = json!({
        "rounds": MAX_ROUTE_ROUNDS, "roundWaitMs": ROUTE_ROUND_WAIT_MS,
        "maxAttempts": MAX_ROUTE_ATTEMPTS,
        "queueWaitSeconds": crate::server::core::runtime_capacity::limits().queue_wait_seconds,
    });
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

    // 标签是必需的：下面「429 降级到下一个账号」发生在**内层发送循环**里，
    // 裸 `continue` 会回到内层（用同一个账号再发一次，正好是要避免的事）。
    // `continue 'accounts` 才表达「换队列里的下一个账号」。
    'accounts: for _ in 0..=MAX_ROUTE_ATTEMPTS {
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(super::replay_guard::blocked_error));
        }
        // ── 手动终止：每一轮选路之前先看令牌 ────────────────────────
        // 覆盖「回到循环」的所有时刻：去重排队、退避睡眠、换号顺延、上游
        // 响应之后的下一轮。更细的等待点（等响应头、退避）由 `send_with_retry`
        // 各自 select 令牌，这里兜住其余（含会话式 / 自定义家的两轮之间）。
        // 此刻没有在途尝试需要定稿（上一轮的两个出口都已记过明细），直接返回。
        if ctx.telemetry.is_cancelled() {
            return Err(cancellation::cancelled_error());
        }
        let mut target = match super::account_admission::select(
            service, provider_ids, &cooldown_keys, &tried_ids, ctx.pinned_account,
            &conv_key, &ctx.routing, connections, ctx.telemetry,
        ).await {
            Ok(target) => target,
            Err(error) => {
                // 选路阶段就收尾时，把决策快照交给 telemetry：请求日志的 route
                // 才不会只剩一份占位快照（「谁可试 / 谁被什么挡住」全在这里）。
                if let Some(snapshot) = error.route_snapshot() {
                    ctx.telemetry.set_route_decision(snapshot.clone());
                }
                // 选路阶段也可能「一个都选不出来」（全冷却 / 全熔断 / 全被限制器
                // 拦下）。这同样算一轮扫完：前两轮等 3 秒再扫，第三轮仍空则按
                // 约定 429；并发满不在这里处理，交给准入队列等槽位。
                if route_round < MAX_ROUTE_ROUNDS && select_error_can_wait_round(&error) {
                    logging::console_line("[Upstream]", &format!(
                        "路由第 {}/{} 轮选路为空（{}），等待 {}ms 后重扫",
                        route_round, MAX_ROUTE_ROUNDS, error.message, ROUTE_ROUND_WAIT_MS));
                    wait_route_round(ctx).await?;
                    route_round += 1;
                    tried_ids.clear();
                    switches_left = switch_total;
                    continue 'accounts;
                }
                // 第三轮之后队列只剩「全部不可用」，且没有并发满的候选可排：
                // 按约定直接 429，不再把 route_empty 伪装成 503。
                if (queue_phase || route_round >= MAX_ROUTE_ROUNDS)
                    && error.code.as_deref() == Some("route_empty")
                {
                    return Err(route_rounds_exhausted_error(&error));
                }
                return Err(error);
            }
        };
        if let Some(override_proxy) = ctx.proxy_override {
            target.proxy = override_proxy.clone();
            target.proxy_notice = None;
        } else if target.proxy_notice.is_some()
        {
            return Err(GatewayError::with_status(400,
                "指定账号的代理不可用；未回退直连、系统代理或其他账号")
                .with_code("account_proxy_unavailable"));
        }
        let direct = match ctx.proxy_override {
            Some(proxy) => proxy.is_none(),
            None => target.account.as_ref().and_then(|account| account.pointer("/proxy/source"))
                .and_then(Value::as_str) == Some("direct"),
        };
        crate::server::core::plugin_host::account_egress::select(
            &target.provider, target.account_id.as_deref().unwrap_or(""), target.proxy.as_ref(), direct,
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
        if let Some(outcome) = super::vision_compat::before_target(service, ctx, &target, slot, connections).await? {
            return Ok(outcome);
        }
        if ctx.telemetry.replay_guard().blocked() {
            return Err(last_error.unwrap_or_else(super::replay_guard::blocked_error));
        }
        let attempt_key = target.attempt_key().unwrap_or_default();
        let selected_model = target.account.as_ref().and_then(crate::server::core::routing_groups::candidate_model)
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
                            &conv_key, &model, &attempt_key, sticky_source, logging::now_ms(),
                            ctx.routing.settings.sticky.ttl_ms().unwrap_or(0), sticky_generation,
                        );
                        service.route.backoff_clear(account_id);
                        service.route.sink_clear_scoped(account_id, &failed_target.provider, &clear_model);
                    }
                    return Ok(outcome);
                },
                Err(error) => {
                    if error.code.as_deref() == Some("privacy_blocked") { return Err(error); }
                    // 回放拦截：只有「这一轮确实没有活动调用」时才解除，否则才是真·硬终止
                    if ctx.telemetry.replay_guard().blocked() && !reopen_after_rejection(ctx, &error) { return Err(error); }
                    if super::vision_compat::handles_error(ctx, &error) { return Err(error); }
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
                    if handle_upstream_failure(service, ctx, provider_ids, &cooldown_keys,
                        &failed_target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky,
                        &mut route_round, &mut queue_phase).await? {
                        last_error = Some(error); continue 'accounts;
                    }
                    // 兜底也没能给出下一个：这时**不再把上游的 4xx 原样透给下游**
                    // —— 见 `exhausted_error`（换过 ≥2 个对象一律收成可重试的 503）。
                    return Err(exhausted_error(Some(error), tried_ids.len()));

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
            return Err(last_error.unwrap_or_else(super::replay_guard::blocked_error));
        }
        let adapter = adapter_handle.as_ref();
        let provider_id = adapter.provider_id();
        if target.proxy.is_none() && !direct && !adapter.system_proxy_when_unset() {
            crate::server::core::plugin_host::account_egress::select(
                provider_id, target.account_id.as_deref().unwrap_or(""), None, true,
            );
        }
        let subscription_native = ctx.native.filter(|native| ctx.images.is_none()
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
                            &conv_key, &model, &attempt_key, sticky_source, logging::now_ms(),
                            ctx.routing.settings.sticky.ttl_ms().unwrap_or(0), sticky_generation,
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
                    if ctx.telemetry.replay_guard().blocked() && !reopen_after_rejection(ctx, &error) { return Err(error); }
                    // ── 这一支以前「忙 / 插件协议错 / 插件崩了」一律直接抛回下游 ──
                    // 现在只有「响应字节已经在往客户端写」（`plugin_response_started`）
                    // 例外。实测（2026-11-21 21:34，`pro` 组）：WorkBuddy 回 400
                    // 「Illegal API invocation from an unapproved channel」，走的就是
                    // 这张名单 → 直接 `return Err`，明细里那一轮的 `errorPolicy` 是
                    // null（统一错误规则压根没跑）。结果请求在 4 次尝试后断在这家，
                    // 下游拿到 400 —— 而同一时刻 autoclaw / codearts / quwork 都能答
                    // （紧随其后的那条请求就是 quwork 200 的）。
                    //
                    // 忙（`plugin_busy` / `gateway_busy` / `account_busy`）、资源满
                    // （`plugin_resource_limit`）、插件协议错 / 插件崩了（`plugin_trap`）
                    // 都属于「换一个候选仍可能有救」，交给下面的统一规则顺延：
                    // 顺延的前提是没救，而这几种恰恰是「这次没发成」而不是「这条请求死了」。
                    if error.code.as_deref() == Some("plugin_response_started") { return Err(error); }
                    let account_unavailable = matches!(error.code.as_deref(),
                        Some("account_model_unavailable" | "account_model_permissions_unknown"));
                    if ctx.images.is_some() && !account_unavailable { return Err(error); }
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
                    if super::vision_compat::handles_error(ctx, &error) { return Err(error); }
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
                    if handle_upstream_failure(service, ctx, provider_ids, &cooldown_keys,
                        &failed_target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky,
                        &mut route_round, &mut queue_phase).await? {
                        last_error = Some(error); continue 'accounts;
                    }
                    return Err(exhausted_error(Some(error), tried_ids.len()));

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
            return Err(last_error.unwrap_or_else(super::replay_guard::blocked_error));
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
                    super::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                    return Err(error);
                }
                Err(error) if crate::server::core::providers::subscriptions::contains(provider_id) => {
                    let name = account_label(target.account.as_ref(), &account_id, &session);
                    ctx.telemetry.note_attempt(Some(&account_id), &name, provider_id);
                    ctx.telemetry.note_attempt_started(provider_id, &name);
                    ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    super::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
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
            return Err(last_error.unwrap_or_else(super::replay_guard::blocked_error));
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
        // 代理回退提示：选路时记下的「代理不可用、本次直连」跟着这一轮走
        // （改造前它是一行运行日志，见 `with_proxy_notice`）
        if let Some(notice) = target.proxy_notice.as_deref() {
            ctx.telemetry.note_attempt_notice(notice);
        }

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
        let (response, wire_model, response_protocol, antigravity_session) = loop {
            if ctx.telemetry.replay_guard().blocked() {
                let error = last_error.unwrap_or_else(super::replay_guard::blocked_error);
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
                    let mut prepared = match super::native_payload::prepare(ctx, native, provider_id, target.account.as_ref(), degraded) {
                        Ok(prepared) => prepared,
                        Err(error) => {
                            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                            return Err(error);
                        }
                    };
                    let requested = model_of(ctx.body);
                    let wire = crate::server::core::providers::catalog::wire_target_for_provider(&requested, provider_id, target.account.as_ref());
                    if ctx.direct_model.is_none() && target.account.as_ref().and_then(crate::server::core::routing_groups::candidate_model).is_none() {
                        prepared.wire_model = wire.model;
                        prepared.body.to_mut()["model"] = json!(prepared.wire_model);
                        prepared.wire_reasoning = super::payload::apply_reasoning(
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
                    session["proxy"] = override_proxy.as_ref().map(|proxy| json!({
                        "protocol": proxy.protocol, "host": proxy.host, "port": proxy.port,
                        "username": proxy.username, "password": proxy.password, "nonDirect": proxy.non_direct,
                    })).unwrap_or_else(|| json!({ "source": "direct" }));
                    session["proxyError"] = Value::Null;
                }
            }
            let planned = if let Some(operation) = ctx.images {
                adapter.build_image_request_async(&session, body, ctx.client_headers, operation).await
            } else if subscription_native.is_some() {
                crate::server::core::providers::subscriptions::build_native_request(provider_id, &session, body, ctx.client_headers)
            } else {
                adapter.build_chat_request_async(&session, body, ctx.client_headers).await
            };
            let mut plan = match planned {
                Ok(plan) => plan,
                Err(error) => {
                    ctx.telemetry.finish_last_attempt(
                        Some(i64::from(error.status_code)),
                        Some(&error.message),
                    );
                    super::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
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
                    // 其余构造期错误（网页工具字符预算超限这类 400、账号对模型无
                    // 权限、转换失败）同样交给**统一错误规则**判定（#644）：规则会
                    // 区分「换一个账号仍可能好」（换号）、「同一家换账号也没用」（跳过
                    // 这一家）与「再发一次可能重复执行」（硬终止）。在这里写死
                    // `return Err` 等于绕过用户的整套错误处理设置。
                    if i32::from(readiness::LOCAL_PRECONDITION_STATUS) != error.status_code {
                        let mut error = error;
                        if handle_upstream_failure(service, ctx, provider_ids, &cooldown_keys,
                            &target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky,
                            &mut route_round, &mut queue_phase).await? {
                            last_error = Some(error); continue 'accounts;
                        }
                        return Err(exhausted_error(Some(error), tried_ids.len()));
                    }
                    if ctx.telemetry.replay_guard().blocked() && !reopen_after_rejection(ctx, &error) { return Err(error); }
                    if defer_to_next_account(
                        service,
                        provider_ids,
                        &cooldown_keys,
                        &mut tried_ids,
                        &target,
                        &session,
                        provider_id,
                        &model,
                        "在本机就发不出去",
                        error.status_code,
                        &mut switches_left,
                        switch_total,
                        ctx.pinned_account,
                        &ctx.routing,
                    ) {
                        last_error = Some(error);
                        continue 'accounts;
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
                    let error = super::retry_after::with_reset(
                        GatewayError::with_status(429, format!(
                            "上游要求等待，当前账号对模型 {wire_model} 仍在冷却期，{} 后可重试；未向上游重复发送",
                            crate::server::errors::format_reset_at_text(reset),
                        )).with_code("model_cooling_down"),
                        Some(reset),
                    );
                    ctx.telemetry.finish_last_attempt(Some(429), Some(&error.message));
                    super::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
                    if !tried_ids.contains(&attempt_key) {
                        tried_ids.push(attempt_key.clone());
                    }
                    if ctx.telemetry.replay_guard().blocked() && !reopen_after_rejection(ctx, &error) { return Err(error); }
                    if target.account_id.as_deref().is_some_and(|id| rotate::allows_route_skip(service, id))
                        && rotate::pick_next_account(service, provider_ids, &cooldown_keys,
                            &tried_ids, ctx.pinned_account, &ctx.routing).is_some()
                        && take_switch(&mut switches_left, switch_total)
                    {
                        last_error = Some(error);
                        continue 'accounts;
                    }
                    return Err(error);
                }
            }
            if plan.policy.stable_conversation {
                if conversation_ids.is_none() {
                    conversation_ids = Some(match super::conversation_ids::resolve(ctx.client_headers, ctx.body) {
                        Ok(ids) => ids,
                        Err(error) => {
                            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                            return Err(error);
                        }
                    });
                }
                if let Some(ids) = &conversation_ids { ids.apply(&mut plan.headers); }
            }
            let user_agent = crate::server::core::user_agent::override_value(
                provider_id,
                session.get("userAgent").and_then(Value::as_str).unwrap_or(""),
            );
            crate::server::core::user_agent::apply(&mut plan.headers, user_agent);
            native_tools = if plan.policy.repair_native_tools {
                super::native_tools::declared_tools(&plan.body)
            } else { Vec::new() };
            if ctx.images.is_none() {
                let reasoning = plan.reasoning.clone().unwrap_or_else(|| {
                    super::payload::outbound_reasoning_of(provider_id, &plan.body)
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
                    describe_proxy(target.proxy.as_ref()),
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
                // 能力位由适配器给；账号已配代理或本次显式指定了直连/节点时它不参与
                system_proxy_when_unset: ctx.proxy_override.is_none()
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
                let error = last_error.unwrap_or_else(super::replay_guard::blocked_error);
                ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error);
            }
            budget.model = wire_model.clone();
            match super::error_policy_send::send_with_retry(
                adapter,
                &transport,
                &mut budget,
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
                        // 熔断的「开关与阈值」以错误规则那份设置为准：失败计数在
                        // `error_policy_finish` 里读的是 `error_policy.settings`，
                        // 成功恢复若还读 `routing.settings`，升级后两边一旦不同步，
                        // 失败计数就永远清零不了 —— 于是一个历史失败的账号每失败
                        // 一次都被当成「刚攒够阈值」，反复熔断。
                        let policy = &ctx.error_policy.settings;
                        if policy.breaker {
                            service.route.breaker_success(account_id, policy.breaker_successes as i64);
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
                    break (response, wire_model, plan.response, antigravity_session);
                }
                Err(failure) => {
                    if ctx.telemetry.replay_guard().blocked() && !reopen_after_rejection(ctx, &failure.error) {
                        ctx.telemetry.finish_last_attempt(Some(i64::from(failure.error.status_code)), Some(&failure.error.message));
                        if !ctx.telemetry.is_cancelled() {
                            super::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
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
                    if super::vision_compat::handles_error(ctx, &failure.error) {
                        ctx.telemetry.finish_last_attempt(Some(i64::from(failure.error.status_code)), Some(&failure.error.message));
                        return Err(failure.error);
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
                    if ctx.telemetry.replay_guard().blocked() || failure.stop {
                        ctx.telemetry.finish_last_attempt(
                            Some(i64::from(failure.error.status_code)),
                            Some(&failure.error.message),
                        );
                        if !ctx.telemetry.is_cancelled() {
                            super::error_policy_finish::forget_sticky(service, ctx, sticky, Some(&attempt_key));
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
                        super::error_policy::for_error_with(&budget.policy, provider_id, &wire_model, &failure.error, failure.stop)
                    });
                    if host_rule.refreshes()
                        && adapter.supports_refresh()
                        && budget.can_wait(host_rule.retry_delay(0))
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
                            if ctx.telemetry.replay_guard().blocked() {
                                ctx.telemetry.finish_last_attempt(Some(i64::from(failure.error.status_code)), Some(&failure.error.message));
                                return Err(failure.error);
                            }
                            // 刷新已回写 store：重取会话（内含新 accessToken）再发一次
                            if let Ok(fresh) = rotate::session_for(
                                service, provider_id, target.account_id.as_deref(),
                            ).await {
                                let delay = host_rule.retry_delay(0);
                                // 等待预算用完只说明「这一刻不适合原地再等」，**不是**整条
                                // 请求的结论：以前这里直接 `return Err`，用户看到的就是
                                // 「401 之后什么都没换就抛出异常」。现在落下去走统一分类
                                // （换号 / 换家），把剩下的候选试完。
                                if budget.take_retry(delay) {
                                    ctx.telemetry.note_attempt_retry("登录凭证已刷新，在原账号重试一次", Some(401), delay);
                                    super::error_policy_send::sleep_or_cancel(ctx.telemetry, delay).await;
                                    session = fresh;
                                    last_error = Some(failure.error);
                                    continue;
                                }
                                logging::console_line(
                                    "[Upstream]",
                                    &format!("账号 {account_id} 的凭证已刷新，但等待预算已用完，改为换号继续"),
                                );
                            }
                        } else {
                            // 刷新**失败**：这是「401 了、也试过续期、但没救回来」的
                            // 唯一解释点。以前这里什么都不写，用户只看到一条 401，
                            // 无从判断到底是「没续期」还是「续期也失败」——
                            // 而那正是排查「token 过期不自动续期」时的第一个问题。
                            // 用 log（不是 verbose）：它只在真发生 401 时才出现，
                            // 频率低、信息价值高，不会像每请求路径那样刷屏。
                            logging::log(
                                "[Upstream]",
                                &format!(
                                    "账号 {account_id} 的凭证续期失败，本次 401 无法通过重试恢复\
                                     （请检查该账号的 refreshToken 是否仍有效）"
                                ),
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
                    if ctx.telemetry.replay_guard().blocked() && !reopen_after_rejection(ctx, &failure.error) {
                        return Err(failure.error);
                    }
                    let mut error = failure.error;
                    if handle_upstream_failure(service, ctx, provider_ids, &cooldown_keys,
                        &target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky,
                        &mut route_round, &mut queue_phase).await? {
                        last_error = Some(error); continue 'accounts;
                    }
                    return Err(exhausted_error(Some(error), tried_ids.len()));

                }
            }
        };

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
            super::images::ImageResponse::Complete(body) => {
                return Ok(ForwardOutcome::Completion { body });
            }
            super::images::ImageResponse::Live(response) => response,
        };

        // ── 调试模式：响应头到手（必须在 consume response 之前）──────────
        // 状态码与响应头在这里定稿；响应体由后续的流 / 聚合函数逐段补进同一个
        // 采集器（见 `ForwardStream` / `aggregate_sse_completion`）。
        if let Some(capture) = ctx.telemetry.capture() {
            capture.attach_response(response.status().as_u16(), response.headers());
        }

        // ── 流内拒绝门控（只有声明了的家才走，见 `upstream::refusal`）──────
        // 有些上游把内容审核拒绝包成一次**正常答复**：HTTP 200、SSE 干净收尾，
        // 正文却是一句固定拒绝话术（实现在终帧带 `finish_reason`）。只看 HTTP
        // 状态这就是**假成功** —— 编排层不换家，客户端把套话当答案（真实现象：
        // ZCode 的 agentic 请求打到 OfficeAce 条条如此）。
        //
        // 位置在响应头记账之后、任何字节下发之前：预读一小段（有界，见
        // `refusal` 模块头），够判定就判，不够就原样放行。**没声明 `finish_reason`
        // 的家一个字节都不碰**（`stream_refusal_finishes` 默认空 ⇒ 短路）。
        //
        // 判成拒答时：不罚账号（这是内容问题，不是账号问题），但**该换家**——
        // 队列里还有别的账号/家就顺延，只剩这一家时给客户端一句**可读错误**，
        // 而不是把那句上游套话当成答案发出去。
        //
        // 三种形态收进 `Gate`：`Live` 是未消费的 `Response`（未声明的家 / 非 200
        // 走这条，一个字节不改）；`Held` 是预读产物（已消费 `Response`，用预读的
        // 字节 + 剩余流重建）。用枚举而不是 `Option`，是为了让 `response` 在**恰好
        // 一支**里被移动 —— 否则借用检查器无法证明「None 那支没被移走」。
        let refusal_finishes = adapter.stream_refusal_finishes();
        // 正文拒绝标记（见 `ProviderAdapter::stream_refusal_markers`）：有些上游把
        // **配额耗尽**写成一次 200 + 正常正文，`finish_reason` 干脆不存在 ——
        // 只看状态码与 `finish_reason` 会把它当成一次成功答复（账号不冷却、不换家）。
        let refusal_markers = adapter.stream_refusal_markers();
        let gate = if (!refusal_finishes.is_empty() || !refusal_markers.is_empty())
            && response_protocol == crate::server::core::providers::adapter::UpstreamResponse::Chat
            && response.status().is_success()
        {
            let head = refusal::hold_head(response).await;
            // 两条判据汇成一个三元组 `(给明细的文案, 是不是配额型, 给客户端标签)`：
            //   · 配额型（**正文标记**命中）⇒ **罚账号**（冷却到正文里的窗口重置时刻）+ 换家；
            //   · 内容型（`finish_reason` 命中）⇒ 不罚账号（内容问题，换谁都会拒）+ 换家。
            let refusal_hit =
                match refusal::matched_refusal_marker(&head.buffered, refusal_markers) {
                    Some(marker) => Some((
                        format!("上游以正文拒绝本次答复（命中标记「{marker}」）：本次答复不采纳"),
                        true,
                        "命中正文配额标记".to_string(),
                    )),
                    None => head
                        .finish_reason
                        .as_deref()
                        .filter(|finish| refusal::is_refusal(refusal_finishes, finish))
                        .map(|finish| {
                            (
                                format!("上游拒答（finish_reason={finish}，疑似内容策略拦截）：本次答复不采纳"),
                                false,
                                format!("finish_reason={finish}"),
                            )
                        }),
                };
            if let Some((message, is_quota, _refusal_label)) = refusal_hit {
                let reset = if is_quota { parse_quota_reset_at(&String::from_utf8_lossy(&head.buffered)) } else { 0 };
                let class = if is_quota {
                    UpstreamErrorClass::QuotaLimited { status: 429, message: message.clone(), upstream_code: None,
                        reset_at: (reset > 0).then_some(reset) }
                } else { UpstreamErrorClass::ContentBlocked { status: 502, message: message.clone(), upstream_code: None } };
                let body = json!({ "code": if is_quota { "quota_exhausted" } else { "content_blocked" }, "message": message });
                let decision = super::error_policy::decide_with(&budget.policy, provider_id, &wire_model, &class,
                    if is_quota { 429 } else { 502 }, &body, false, false);
                let mut error = super::error_policy::classified_error(&class, &body);
                super::error_policy::attach(&mut error, &decision);
                ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                if handle_upstream_failure(service, ctx, provider_ids, &cooldown_keys,
                    &target, &mut error, &mut tried_ids, &mut switches_left, switch_total, sticky,
                    &mut route_round, &mut queue_phase).await? {
                    last_error = Some(error); continue 'accounts;
                }
                return Err(exhausted_error(Some(error), tried_ids.len()));
            }
            Gate::Held(head)
        } else {
            Gate::Live(response)
        };

        let mut response_policy = frame_policy_of(adapter, &model);
        if ctx.routing.group.is_some() { response_policy.rewrite = Some(super::sse::ModelRewrite { requested: model.clone() }); }
        response_policy.native_tools = native_tools;
        // ── 上游响应协议（适配器在构造请求时一并给出）──────────────────
        // 绝大多数上游说 chat SSE（`ForwardStream` / 聚合器的默认输入）；
        // 三条例外各有一台翻译状态机（见 `upstream::translate` 的模块头）：
        //   - ZCode 的活动套餐通道说 Anthropic SSE；
        //   - Command Code 说 NDJSON（`application/x-ndjson`，**HTTP 恒 200**、
        //     错误在流内），那家返回的 200 不代表这一轮生成成功 —— 成败由
        //     翻译状态机折出的错误帧表达，与另外两处出口共用同一套下行语义；
        //   - Antigravity 说 Gemini v1internal SSE（`data: {"response":{…}}`
        //     信封，字段路径是 Gemini 方言）——上游状态码仍是成败判据，
        //     翻译机只折字节形态（流内错误另走错误帧）。
        // 翻译在**两处出口之前**做，于是流式与非流式共用同一条下行语义：
        // reasoning 合并、usage 提取、model 回写、取消处理全都不需要第二套。
        // 说 chat 的家（含自定义家）跳过这一整段，直接走下面的原生路径。
        //
        // 门控只在 Chat 协议上生效（上面那个 `response_protocol` 判定），所以
        // 走到翻译分支时 `gate` 必是 `Live`、`response` 仍是未消费的活体。
        if subscription_native.is_some()
            && response_protocol == crate::server::core::providers::adapter::UpstreamResponse::Responses {
            let Gate::Live(response) = gate else {
                return Err(GatewayError::with_status(500, "原生 Responses 响应进入了错误的处理通道"));
            };
            return super::native::receive(response,
                crate::server::core::protocol::native::WireProtocol::Responses,
                &model, ctx.stream, super::native::StreamStart::Immediate, ctx.telemetry.clone(), slot, connections,
            ).await.map(ForwardOutcome::Native);
        }
        if response_protocol
            != crate::server::core::providers::adapter::UpstreamResponse::Chat
        {
            use crate::server::core::providers::adapter::UpstreamResponse;
            let Gate::Live(response) = gate else {
                // 不可达：门控只在 Chat 协议上开启（上面的条件里已限定）。
                return Err(GatewayError::with_status(
                    500,
                    "内部错误：非 Chat 通道不应进入拒绝门控",
                ));
            };
            // 状态码要在 consume response 之前取（与 chat 路径同一时机）
            let status = response.status().as_u16();
            let translated: futures::stream::BoxStream<
                'static,
                Result<bytes::Bytes, std::io::Error>,
            > = match response_protocol {
                UpstreamResponse::Responses => Box::pin(
                    super::responses_translate::ResponsesToChatStream::new(response, &wire_model, ctx.telemetry),
                ),
                UpstreamResponse::Anthropic => Box::pin(
                    super::translate::AnthropicToChatStream::new(
                        response,
                        &wire_model,
                        ctx.telemetry,
                    ),
                ),
                UpstreamResponse::AiSdkNdjson => Box::pin(
                    super::translate::AiSdkNdjsonToChatStream::new(
                        response,
                        &wire_model,
                        ctx.telemetry,
                    ),
                ),
                UpstreamResponse::AntigravityGemini => Box::pin(
                    super::translate::AntigravityToChatStream::new(
                        response,
                        &wire_model,
                        &antigravity_session,
                        ctx.telemetry,
                    ),
                ),
                // 智谱清言：SSE 帧混着增量与收尾全文快照，翻译机按帧语义差分
                // （见那台的模块头）
                UpstreamResponse::ChatglmSnapshot => {
                    Box::pin(super::translate::ChatglmToChatStream::new(
                        response,
                        &wire_model,
                        ctx.telemetry,
                    ))
                }
                // 外层 `if` 已排除它，这一支只为 match 的穷尽性存在，**不可能
                // 走到**。真走到说明分派被改坏了：报内部错误而不是 panic
                // （release 是 `panic=abort`，一处 panic 带走整个网关）。
                UpstreamResponse::Chat | UpstreamResponse::Images(_) => {
                    return Err(GatewayError::with_status(
                        500,
                        "内部错误：Chat 协议不该进入上游响应翻译分派",
                    ))
                }
            };
            if ctx.stream {
                return Ok(crate::server::core::plugin_host::hold_adapter(ForwardOutcome::Stream {
                    status,
                    stream: Box::new(super::ForwardStream::from_translated(
                        translated,
                        slot.take(),
                        connections.handoff(),
                        ctx.telemetry.clone(),
                        response_policy.clone(),
                    )),
                }, adapter_handle));
            }
            let aggregated = super::aggregate::aggregate_frame_stream(
                translated,
                ctx.telemetry.clone(),
                response_policy.clone(),
            )
            .await?;
            return Ok(ForwardOutcome::Completion {
                body: aggregated.body,
            });
        }

        // Chat 协议：按门控形态分流（见上面 `Gate` 的说明）。两个分支都直接
        // `return`，所以这里是一个「穷尽后不可达」的 match。
        match gate {
            Gate::Live(response) => {
                if ctx.stream {
                    return Ok(crate::server::core::plugin_host::hold_adapter(ForwardOutcome::Stream {
                        status: response.status().as_u16(),
                        // 槽位交给流：流跑完 / 客户端断开 / 流被 drop 时才放行等待者；
                        // 连接计数同样移交（`handoff` 转移所有权，本栈帧的凭证随即失效，
                        // 避免同一账号被两份凭证各算一次）
                        stream: Box::new(super::ForwardStream::new(
                            response,
                            slot.take(),
                            connections.handoff(),
                            ctx.telemetry.clone(),
                            response_policy.clone(),
                        )),
                    }, adapter_handle));
                }
                let aggregated = super::aggregate::aggregate_sse_completion(
                    response,
                    ctx.telemetry.clone(),
                    response_policy.clone(),
                )
                .await?;
                log_aggregated(&aggregated);
                return Ok(ForwardOutcome::Completion { body: aggregated.body });
            }
            Gate::Held(head) => {
                let status = head.status;
                let capture = ctx.telemetry.capture();
                let source = head.into_stream(capture);
                if ctx.stream {
                    return Ok(crate::server::core::plugin_host::hold_adapter(ForwardOutcome::Stream {
                        status,
                        stream: Box::new(super::ForwardStream::from_translated(
                            source,
                            slot.take(),
                            connections.handoff(),
                            ctx.telemetry.clone(),
                            response_policy.clone(),
                        )),
                    }, adapter_handle));
                }
                let aggregated = super::aggregate::aggregate_frame_stream(
                    source,
                    ctx.telemetry.clone(),
                    response_policy.clone(),
                )
                .await?;
                log_aggregated(&aggregated);
                return Ok(ForwardOutcome::Completion { body: aggregated.body });
            }
        }
    }
    // ── 「换号轮转用完」：给下游一个**可重试**的答案，而不是一条 500 ──────
    // 改造前这里恒返回 `500 上游转发重试次数超限`：客户端把它当服务器错误，
    // 既不知道能不能重试，也看不到最后一次真实原因（排队里 43 个账号试到
    // 预算用尽，日志只剩这一句）。见 [`exhausted_error`]。
    Err(exhausted_error(last_error, tried_ids.len()))
}

/// 换号 / 排队轮转走到尽头时的收尾错误。
///
/// 判据只有一条：**这条最终错误是否「等一会儿再试可能就好」**。
///
/// * 是（402 余额、408、425、429 限流/无套餐、5xx、以及并发排队超时的
///   `account_busy`）→ 收成 **503 + `Retry-After`**，正文带上最后一次的上游
///   原文。理由：换号 / 排队已经试遍整个池子，这一轮确实没人能答；对下游来说
///   这属于「网关暂时没有承载者」，重发一次就有机会落到已经恢复的账号上。
///   保持上游的 429 反而更糟 —— 同一个模型名在下一分钟可能就由另一家答上来，
///   而 429 让客户端以为「是它自己的额度问题」。
/// * 否（400 参数 / 401 凭据 / 403 权限 / 404 模型不存在这类）→ **原样返回** ——
///   但只在**这条请求只试过一个对象**时才原样：那才可能真的是「客户端请求本身
///   有问题」。一旦已经换过号 / 换过家（`tried >= 2`）还是同一个结论，就不能再
///   把它当客户端错误丢出去 —— 同一份 body 在两家都撞 400，最先该怀疑的是网关
///   侧的渠道 / 模型映射，把 400 透给下游只会让客户端以为「我的请求写错了」直接
///   中止（实测 WorkBuddy 那条 `Illegal API invocation from an unapproved
///   channel` 就是这样：上游渠道问题，客户端却收到 400）。这类收成 503 +
///   `Retry-After`，正文保留上游原文，客户端会按可重试处理。
fn exhausted_error(last: Option<GatewayError>, tried: usize) -> GatewayError {
    let Some(error) = last else {
        return GatewayError::with_status(
            503, "上游转发重试次数超限：这一轮没有任何候选账号应答，请稍后重试",
        )
        .with_code("route_exhausted")
        .with_retry_after_seconds(1);
    };
    // 409 也算可重试：上游「会话槽位已满」（CodeArts 的 Concurrent chats…）就是
    // 以 409 送进来的，候选全忙时给下游一条带 Retry-After 的 503，而不是那条
    // 看着像「请求冲突」的 409。
    let retryable = matches!(error.status_code, 402 | 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504)
        || matches!(error.code.as_deref(), Some("account_busy" | "route_empty" | "route_exhausted"));
    if !retryable && tried < 2 {
        return error;
    }
    crate::server::logging::log_with_level(
        "[Upstream]",
        &format!(
            "⚠️ 候选池本轮全部失败（最后一次 HTTP {} {}），按可重试的 503 route_exhausted 收尾",
            error.status_code, error.message,
        ),
        "warn",
    );
    GatewayError::with_status(503, format!(
        "本轮候选账号都没答上来（最后一次：HTTP {} {}）；已进入冷却或排队的账号会自动恢复，请稍后重试",
        error.status_code, error.message,
    ))
    .with_code("route_exhausted")
    .with_reason("route_exhausted")
    .with_retry_after_seconds(error.retry_after_secs.unwrap_or(1))
}

/// 上游失败之后解除请求级「禁止重放」，让队列继续 —— 判据是「这一轮确实不在
/// 执行中」，不再按状态码猜（2026-11-25 放宽）。
///
/// ── 为什么不再按状态码名单判 ─────────────────────────────
/// 名单（4xx 那一档 + 425/502/503/504）之外的状态以前一律直接返回。实测
/// 2026-11-24 23:59：CodeArts 插件把上游 500「Network busy」包成 **503**，
/// 那一刻 `route.orderedTotal=40`、`ordered` 前几名全是 `usable`，但请求只
/// 试了 1 个账号就 503 收尾（`attempt_details[0].errorPolicy` 是 null，连
/// 统一规则都没跑）——原因就是 `blocked` 一直没解除。
///
/// 现在的判据只认 guard 自己的证据：
///   · `response_started()` / `is_cancelled()` → 不能重放（字节已经在写 /
///     用户已终止）；
///   · `confirm_not_sent()` 只在**没有活动调用代次**时才清位；调用还在跑时它
///     不动 `blocked`，这里复核一次仍然 blocked 就返回。
/// 换句话说：只有「这一轮确实还在上游执行」会中断，其余一律继续顺延。
fn reopen_after_rejection(ctx: &ProviderContext<'_>, error: &crate::server::errors::GatewayError) -> bool {
    if !ctx.telemetry.replay_guard().blocked() { return false; }
    if ctx.telemetry.response_started() || ctx.telemetry.is_cancelled() { return false; }
    ctx.telemetry.replay_guard().confirm_not_sent();
    if ctx.telemetry.replay_guard().blocked() { return false; }
    ctx.telemetry.replay_guard().confirm_not_sent();
    logging::log_with_level("[Upstream]", &format!(
        "上游失败（HTTP {} {}）：这一轮没有活动调用（确认未在执行），已解除「禁止重放」，继续顺延下一家",
        error.status_code, error.message), "warn");
    true
}


/// 门控后的 Chat 响应形态：`Live` = 未消费的 `Response`（原样直通）；
/// `Held` = 预读产物（用预读字节 + 剩余流重建，见 `upstream::refusal`）。
enum Gate {
    Live(reqwest::Response),
    Held(refusal::HeldHead),
}

/// 聚合完成的日志（门控两分支共用，措辞只有一处）。
pub(super) fn log_aggregated(aggregated: &super::aggregate::AggregatedCompletion) {
    let choice = aggregated.body.get("choices").and_then(|value| value.get(0));
    let content_chars = choice
        .and_then(|choice| choice.pointer("/message/content"))
        .and_then(Value::as_str)
        .map(|text| text.chars().count())
        .unwrap_or(0);
    let finish = choice
        .and_then(|choice| choice.get("finish_reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    logging::verbose(
        "[Upstream]",
        &format!(
            "聚合完成: chunks={} content={content_chars} 字符 finish={finish}",
            aggregated.chunk_count
        ),
    );
}

/// 会话式路径的限额记账：把适配器分类出的**恢复时刻原样**带到存储层。
///
/// ── 为什么单独成函数 ──────────────────────────────────────────
/// 只为「恢复时刻不许在半路被丢掉」这一条可断言（见 tests 的
/// `stateful_quota_bookkeeping_keeps_the_adapter_reset_at`）。改造前这段是内联
/// 的 `for` 循环，`mark_account_limited` 的 `reset_at` 实参写死 `None`：适配器
/// 那半边算对了（CodeArts 认得出福利日池耗尽 ⇒ 下一个北京零点，见
/// `providers::codearts::daily_pool_reset_at`；会话式的家里谁给得出恢复时刻都
/// 是同一形状），却被编排层丢在函数参数上，落回存储层的「缺失即 10 分钟」兜底
/// 冷却（`account_store::store_admin::mark_rate_limited`）。
///
/// 这类缺陷不报错，症状是**同一个已耗尽的账号按兜底常量的节拍被重新撞**：日池
/// 要等第二天才有额度，而冷却每 10 分钟到期一次 ⇒ 实测官方 2.9.9 上两小时白撞
/// 8 次（每次 0.2–0.3 秒、被拒不计费、整条请求仍 200 —— 只看响应看不出来，
/// 判据在 requests.attempt_details 的尝试链）。
/// 无状态分支从一开始就是透传 `*reset_at` 的（见本文件「动作 1」），两条路径
/// 到这里才是同一语义。
///
/// ── 入参形状：吃整份分类结果，不吃拆散的字段 ──────────────────
/// `reset_at` 是四个字段里唯一「丢了也没人报错」的那个（状态码丢了客户端会看到
/// 错的响应、文案丢了日志会空，都有可见后果）。把 `class` 整个传进来、在函数
/// 内部 destructure，调用方就没有「漏带一个字段」这个可犯的错误形状。
///
/// 非 `QuotaLimited` 直接返回 —— 记账闸门由调用方的 `if let` 判定，这里是
/// 二次防御：别的路径误用本函数时不该落冷却。
#[cfg(test)]
fn mark_conversation_limited(
    service: &UpstreamService,
    account_id: &str,
    group: &[String],
    class: &UpstreamErrorClass,
    message: &str,
) {
    let UpstreamErrorClass::QuotaLimited { status, upstream_code, reset_at, .. } = class else {
        return;
    };
    for name in group {
        rotate::mark_account_limited(
            service,
            account_id,
            name,
            i32::from(*status),
            *upstream_code,
            *reset_at,
            message,
        );
    }
}

/// **自定义提供商**的一次转发（第二阶段；与 [`attempt_stateful`] 同形状）。
///
/// ── 共用与不共用的部分（与有状态路径逐条对照）───────────────
/// ```text
///   共用：账号选路（全局队列里选出的 `target` 由调用方传入）、telemetry 记账、
///         429 冷却标记（在调用方的 Err 分支做）、在途槽位与连接计数的移交
///   不共用：「一次发送」的实现 —— 走 `providers::custom::forward`
///          （自定义家没有适配器，也不进 ProviderKind，见 mod.rs 的模块头）
/// ```
///
/// ── 与有状态路径的两处差别（都是刻意的）──────────────────────
///   1. **没有环境变量旁路**：自定义家的凭证只来自账号记录，`account_id`
///      为空直接报 503（判据与文案在 `custom::forward` 内部，这里不再预判
///      —— 报错点离原因最近，文案才不会漂移）；
///   2. **不调 `ensure_access_token`**：自定义账号的凭证是用户填的 apiKey，
///      没有「临期主动刷新」的概念 —— 读凭证就是读记录（`custom_credential_by_id`）。
///
/// ── 发送体与冷却键（为什么这里不调 `wire_target_for_provider`）──
/// `send_body` 对自定义 id 会原样放行（那套改写只认 modelRules 的映射表），
/// 所以「alias → 上游真名」与「思考等级注入」发生在 `custom::forward` 内部
/// （数据源是提供商记录上的 `models` / `mappings`）。冷却键在调用方的 Err
/// 分支用 `custom_forward::cooldown_model` 解析 —— 与发送名同一纯函数、同一
/// 结果，两次调用不会分叉（见那个函数的说明）。
///
/// ── 轮询出网档（`core::proxy_rotate`）的 429 补救 ─────────────
/// 这条路径是**唯一**会把「429」再拆一层的地方：轮询档（目前只有 OpenCode Zen
/// 免费档）下的 429 说的是「这个出口 IP 的免费额度用完了」，不是「这台账号不行」
/// —— 换一个出口重发往往就过。所以本函数在轮询档上最多原地换
/// [`MAX_ROTATE_EXIT_RETRIES`] 个出口，换出口的次数与原因记进本轮的尝试明细
/// （`note_attempt_retry`，与「动作 0 换提示词」同一记账形态：同一个账号、同一条
/// 明细，不另起一轮）；换满仍 429 才把错误交给调用方，走既有的「按模型冷却 +
/// 顺延下一个账号」。别的档、别的错误码一律不换出口（理由见函数内注释）。
///
/// 明细记账的定稿粒度与无状态路径对齐：成功时记**上游真实状态码**（流式在
/// `ForwardOutcome::Stream.status`、聚合完成恒为 200 —— 非 2xx 在 forward
/// 内部已经分类成错误了），失败时记网关错误的状态码与文案。
pub(super) async fn attempt_custom(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    target: RouteTarget,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
    degraded: bool,
    budget: &mut RetryBudget,
) -> Result<ForwardOutcome, GatewayError> {
    if ctx.telemetry.replay_guard().blocked() { return Err(super::replay_guard::blocked_error()); }
    let provider_id = target.provider.clone();
    // 旁路记账：本 provider + 本账号是这一轮的实际承载者（attempts +1）。
    // 账号展示名的兜底链与有状态路径同（账号名 → 账号 id）；没有会话对象可传。
    let attempt_account = account_label(
        target.account.as_ref(),
        target.account_id.as_deref().unwrap_or(""),
        &Value::Null,
    );
    ctx.telemetry.note_quota_channel(target.account.as_ref());
    ctx.telemetry
        .note_attempt(target.account_id.as_deref(), &attempt_account, &provider_id);
    ctx.telemetry
        .note_attempt_started(&provider_id, &attempt_account);
    if let Some(notice) = target.proxy_notice.as_deref() {
        ctx.telemetry.note_attempt_notice(notice);
    }
    let started_at = logging::now_ms();
    // 内容处理（系统提示词 + 脱敏）与内置家同一时机：凭证已就绪、这一家
    // **即将发送**。`send_body` 对自定义 id 是零改写（它的模型名改写只认
    // modelRules），处理结果就是「提示词/脱敏后的客户端请求体」—— 自定义
    // 语义的改写（映射 alias → 真名、思考等级）在 forward 里做。
    let native = if !ctx.embeddings && !ctx.rerank && super::native_payload::eligible(ctx, &provider_id, target.account.as_ref())? { ctx.native } else { None };
    let send = match match native {
        Some(native) => super::native_payload::prepare(ctx, native, &provider_id, target.account.as_ref(), degraded),
        None => send_body(ctx, &provider_id, target.account.as_ref(), degraded).await,
    } {
        Ok(send) => send,
        Err(error) => {
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
    };
    // 「上游模型」列以**真名**为准：send_body 对自定义 id 是零改写（它记的
    // 是请求名），真名的解析与改写发生在 forward 内部 —— 这里按同源解析
    // 覆盖一次（note_upstream_model 是覆盖式，最后一次为准；空串被内部过滤）。
    let wire_model = if ctx.routing.group.is_some() || ctx.direct_model.is_some() { send.wire_model.clone() } else { custom_forward::cooldown_model(&provider_id, &model_of(ctx.body)) };
    ctx.telemetry.note_upstream_model(&wire_model);
    logging::verbose(
        "[Upstream]",
        &format!(
            "自定义转发 model={} stream={} account={} priority={} 出口={} provider={provider_id}",
            limit_model_label(&model_of(ctx.body), &custom_forward::cooldown_model(&provider_id, &model_of(ctx.body))),
            ctx.stream,
            target.account_id.as_deref().unwrap_or("-"),
            target
                .priority
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            describe_proxy(target.proxy.as_ref()),
        ),
    );
    // ── 轮询档的 429 补救：换下一个出口原地重发 ────────────────────
    // OpenCode Zen 免费档的 429 是**按 IP** 判的（这个出口的免费额度用完，
    // 见 `core::proxy_rotate` 的模块头）——换一个出口往往就过了，而按「账号
    // 被限额」处理会白白把这台账号冷却掉。所以这里在轮询档上最多原地换
    // [`MAX_ROTATE_EXIT_RETRIES`] 个出口；都 429 才把错误交给调用方，走既有的
    // 「按模型冷却 + 顺延下一个账号」。
    //
    // 只对 429（`is_quota_limit`）动手：连接错误 / 5xx / 4xx 与出口无关，
    // 换出口只是白花一次往返（那类失败由调用方顺延下一个账号兜底）。
    let mut proxy = target.proxy.clone();
    let mut rotate_left = if custom_forward::is_rotate_account(target.account.as_ref()) {
        MAX_ROTATE_EXIT_RETRIES
    } else {
        0
    };
    let mut last_error = None;
    loop {
        if ctx.telemetry.replay_guard().blocked() {
            let error = last_error.unwrap_or_else(super::replay_guard::blocked_error);
            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            return Err(error);
        }
        let direct_model = ctx.direct_model.as_ref().map(|_| model_of(ctx.body));
        let route_model = direct_model.as_deref()
            .or_else(|| ctx.routing.group.as_ref().map(|group| group.model.as_str()));
        let attempt = if ctx.embeddings {
            custom_forward::forward_embeddings(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                route_model,
                proxy.clone(),
                ctx.telemetry,
            )
            .await
        } else if ctx.rerank {
            custom_forward::forward_rerank(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                route_model,
                proxy.clone(),
                ctx.telemetry,
            )
            .await
        } else {
            custom_forward::forward(
                &service.store,
                &provider_id,
                target.account_id.as_deref().unwrap_or(""),
                &send.body,
                native.map(|native| native.protocol),
                ctx.client_headers,
                route_model,
                proxy.clone(),
                ctx.stream,
                ctx.telemetry,
                slot,
                connections,
            )
            .await
        };
        match attempt
        {
            Ok(outcome) => {
                // 成功：明细记**上游真实状态码**（流式在 outcome 里、聚合恒 200）。
                // 限额标记的清理对自定义家是空操作 —— 它们的冷却由调用方的 429
                // 分支写入，成功清理走 `cap_cleared` 的同一条路径（这里与有状态
                // 路径一样在 outcome 到手后调用，见 attempt_stateful 的说明）。
                let status = match &outcome {
                    ForwardOutcome::Stream { status, .. } => i64::from(*status),
                    ForwardOutcome::Completion { .. } => 200,
                    ForwardOutcome::Native(response) => i64::from(response.status),
                };
                cap_cleared(
                    service,
                    &target,
                    &custom_forward::cooldown_model(&provider_id, &model_of(ctx.body)),
                    &limit_model_label(
                        &model_of(ctx.body),
                        &custom_forward::cooldown_model(&provider_id, &model_of(ctx.body)),
                    ),
                    &Value::Null,
                    &provider_id,
                ).await;
                logging::verbose(
                    "[Upstream]",
                    &format!("自定义转发完成: HTTP {status}（{}ms）", logging::now_ms() - started_at),
                );
                ctx.telemetry.finish_last_attempt(Some(status), None);
                return Ok(outcome);
            }
            Err(mut error) => {
                let blocked = ctx.telemetry.replay_guard().blocked();
                if (blocked && !reopen_after_rejection(ctx, &error)) || ctx.telemetry.response_started() {
                    ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    return Err(error);
                }
                let decision = super::error_policy::for_error_with(&budget.policy, &provider_id, &wire_model, &error, false);
                super::error_policy::attach(&mut error, &decision);
                super::error_policy::note(ctx.telemetry, &decision, None);
                if decision.hard_stop {
                    ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                    return Err(error);
                }
                // 换出口重发（同一账号、同一条尝试明细：明细里追加一条内部重试，
                // 与「动作 0 换提示词重试」同一记账形态，见 `note_attempt_retry`）。
                if rotate_left > 0 && error.is_quota_limit() && decision.retries() && budget.can_wait(decision.retry_delay(0)) {
                    if let Some(account_id) = target.account_id.as_deref() {
                        let store = service.store.clone();
                        let account_id = account_id.to_string();
                        let next = crate::server::core::blocking::run(move || store.next_rotate_proxy(&account_id)).await;
                        if ctx.telemetry.replay_guard().blocked() {
                            ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                            return Err(error);
                        }
                        match next? {
                            Ok(Some(next)) => {
                                let delay = decision.retry_delay(0);
                                if !budget.take_retry(delay) { return Err(error); }
                                rotate_left -= 1;
                                let reason = format!(
                                    "轮询换出口重试（下一个 {label}）：上游 {status} 表示该出口已用完额度",
                                    label = describe_proxy(Some(&next)),
                                    status = error.status_code,
                                );
                                logging::verbose("[Upstream]", &format!("🔁 {reason}"));
                                ctx.telemetry.note_attempt_retry(
                                    &reason,
                                    Some(i64::from(error.status_code)),
                                    delay,
                                );
                                super::error_policy_send::sleep_or_cancel(ctx.telemetry, delay).await;
                                proxy = Some(next);
                                last_error = Some(error);
                                continue;
                            }
                            // 不是轮询档（理论上不会走到：上面已按它开门）——
                            // 按原错误收尾，不制造第二条消息
                            Ok(None) => {}
                            // 是轮询档但一条候选都取不出来（池空了 / 全被禁用）：
                            // 原错误更有信息量（上游为什么拒），换出口那件事
                            // 如实记一句到明细里，便于排障时区分两种成因
                            Err(reason) => {
                                ctx.telemetry.note_attempt_retry(&reason, None, 0);
                            }
                        }
                    }
                }
                if decision.retries() {
                    let delay = decision.retry_delay(0);
                    if budget.take_retry(delay) {
                        ctx.telemetry.note_attempt_retry("按统一错误规则在原账号重发", Some(i64::from(error.status_code)), delay);
                        super::error_policy_send::sleep_or_cancel(ctx.telemetry, delay).await;
                        last_error = Some(error);
                        continue;
                    }
                    super::error_policy::note(ctx.telemetry, &decision, Some("重发次数或累计等待已用尽，不缩短上游恢复时间"));
                }
                // 只在终端：这条错误会作为 GatewayError 抛回入口（或由调用方的
                // Err 分支顺延），由 `api::chat` / `api::protocol` 记进请求日志。
                logging::console_line(
                    "[CustomProvider]",
                    &format!("❌ {}", error.message),
                );
                ctx.telemetry
                    .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error);
            }
        }
    }
}

/// **有状态 provider** 的一次转发（架构文档 §4.2.1；`is_stateful` 为 true 的家走这条）。
///
/// ── 共用与不共用的部分（与无状态路径逐条对照）───────────────
/// ```text
///   共用：账号选路（全局队列里选出的 `target` 由调用方传入）、telemetry 记账、
///         成功后的限额标记清理、在途槽位（SlotHoldingStream）
///   不共用：build_chat_request / send_chat_request / classify_error 的三档动作
/// ```
///
/// ── 为什么这里**没有**账号轮换循环（核对结论，W5-T-d4）────────
/// 无状态路径的选路是个 `loop`：401/429 之后换下一个账号重发，依赖「上游给出
/// 可轮换的错误信号」。而 CatPaw 的原项目**没有任何轮换链路**：
///   - `catpaw-local-proxy` 全仓没有 429 判定（`grep -rn "429" *.mjs` 零命中），
///     也没有限额码解析；
///   - 账号是「用户在账号页选中的那一个」（`account-store.mjs` 的
///     `getCurrentCredentials`），切换账号只作废旧 conversation
///     （`account-routes.mjs` 的 `notifySwitch` → `clearClientToolSessions()`），
///     没有「失败 → 换人重试」的路径；
///   - 「会话正在执行中，无法创建新轮次」**不是**账号级限额：那是同一条
///     conversation 在上游仍 running，原实现的动作是 `turn/stop` + 自愈重开
///     （本项目的 `conversation::submit_round_with_self_heal`），与换账号无关。
/// 本函数内部对上游错误**不换账号不重试**（CatPaw 没有轮换信号）；
/// 外层按 `classify_conversation_error` 分类（默认 Fatal），限额先记账，
/// 再按账号队列顺延（见 `attempt_queue`）。
/// 选路仍然共用 —— 全局队列选到 CatPaw 的账号时才进入本函数。
///
/// ── 在途槽位（去重队列）─────────────────────────────────────
/// 无状态路径把槽位交给 `ForwardStream`；本路径的标准 Chat 流同样交由
/// `ForwardStream`，原生透传流（`Native`）则由 [`SlotHoldingStream`] 持槽，
/// 「槽位占到响应体发完」的语义在各形态上一致。
/// 账号级连接计数（`connections`）与它同一处理：成功转为流式时一同移交给流。
pub(super) async fn attempt_stateful(
    service: &UpstreamService,
    ctx: &ProviderContext<'_>,
    provider_id: &str,
    adapter: &dyn ProviderAdapter,
    target: RouteTarget,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
    degraded: bool,
    budget: &mut RetryBudget,
) -> Result<ForwardOutcome, GatewayError> {
    if ctx.telemetry.replay_guard().blocked() { return Err(super::replay_guard::blocked_error()); }
    let model = model_of(ctx.body);
    // 没有账号记录（走默认登录态）时，只有声明了环境变量旁路的 provider 能继续
    // —— 与无状态路径同一判据与文案（`allows_anonymous_default_session`）
    if target.account_id.is_none() && !adapter.allows_anonymous_default_session() {
        return Err(GatewayError::with_status(
            503,
            format!(
                "{} 没有可用账号，无账号可转发：请在账号页添加并启用账号",
                adapter.label()
            ),
        ));
    }
    // 取凭证。失败**不致命**：真正的凭证问题会由 `forward_conversation` 内部
    // 给出更准的文案（例如「auth.json 缺失，请先在 CatPaw 桌面端登录」），
    // 这里提前报错反而会把「适配器其实能拿到凭证」的请求挡掉。注意 CatPaw
    // 没有刷新机制（§9.1）：`ensure_access_token` 只做存在性校验。
    if let Some(account_id) = target.account_id.clone() {
        if let Err(error) = adapter.ensure_access_token(&service.store, &account_id).await {
            if ctx.telemetry.replay_guard().blocked() { return Err(error); }
            if crate::server::core::providers::is_scoped_runtime_provider(provider_id)
                || adapter.forwards_response() && !adapter.is_stateful() {
                let name = account_label(target.account.as_ref(), &account_id, &Value::Null);
                ctx.telemetry.note_attempt(Some(&account_id), &name, provider_id);
                ctx.telemetry.note_attempt_started(provider_id, &name);
                ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error); // FULL CAS/来源/出口失败不能沿用旧凭证再发送。
            }
            logging::verbose(
                "[Upstream]",
                &format!(
                    "账号 {account_id} 的凭证准备失败（继续尝试转发）: {}",
                    error.message
                ),
            );
        }
    }
    // ── 内容处理：凭证已就绪、这一家**即将发送**，此刻才决定发送体 ────────
    // 与无状态路径同一时机与同一判据：选路失败（503/401）的请求走不到这里，
    // 不会产生一次「已转发的处理」；未勾选的家拿到的是客户端原始请求体。
    // `degraded` 由调用方（账号循环）给出：本路径**没有**就地补救（有状态
    // provider 一次转发就是一个会话轮次，没有「换提示词重发」这一步），
    // 但降级期内（状态机已生效）首发的提示词也要跟着换。
    let send = send_body(ctx, provider_id, target.account.as_ref(), degraded).await?;
    // 工具失败标记由实际出站桥接消费，不能提前清掉。
    let web_tools = crate::server::config::web_tools::enabled() && adapter.list_models().iter()
        .any(|model| super::web_tools::Profile::from_model(model).is_some());
    let stripped = if provider_id == crate::server::core::providers::claude_subscription::ID || web_tools {
        std::borrow::Cow::Borrowed(send.body.as_ref())
    } else { strip_internal_fields(&send.body) };
    let body: &serde_json::Value = &stripped;
    // 这一家实际收到的上游模型名 = 限额冷却键（与字节同源，见 `SendBody`）
    let wire_model = &send.wire_model;
    if ctx.telemetry.replay_guard().blocked() { return Err(super::replay_guard::blocked_error()); }
    // 旁路记账：本 provider + 本账号是这一轮的实际承载者（attempts +1）。
    // 账号展示名的兜底链与无状态路径同（账号名 → 会话昵称 → 账号 id）；
    // 这里没有会话对象可传（会话还没建），用公开形态的名字。
    // 算一次、两处用，理由同无状态路径。
    let attempt_account = account_label(
        target.account.as_ref(),
        target.account_id.as_deref().unwrap_or(""),
        &Value::Null,
    );
    ctx.telemetry.note_quota_channel(target.account.as_ref());
    ctx.telemetry
        .note_attempt(target.account_id.as_deref(), &attempt_account, provider_id);
    // 尝试明细的起头：与 note_attempt 配对（同上一条注释的说明）。
    // 本路径的定稿在下面 match 的两个分支里 —— 有状态 provider 没有账号轮换，
    // 所以一轮就是一条明细，链路至多一项（`provider_loop` 的 `'accounts` 循环
    // 仍可能在外层顺延到下一个账号，那会走本函数第二次调用）。
    ctx.telemetry.note_attempt_started(provider_id, &attempt_account);
    ctx.telemetry.note_upstream_model(wire_model);
    ctx.telemetry.note_upstream_reasoning(send.wire_reasoning.clone());
    if let Some(notice) = target.proxy_notice.as_deref() {
        ctx.telemetry.note_attempt_notice(notice);
    }
    let started_at = logging::now_ms();
    logging::verbose(
        "[Upstream]",
        &format!(
            "会话式转发 model={} stream={} account={} priority={} 出口={} provider={provider_id}",
            limit_model_label(&model, wire_model),
            ctx.stream,
            target.account_id.as_deref().unwrap_or("-"),
            target
                .priority
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            describe_proxy(target.proxy.as_ref()),
        ),
    );
    let forwarded = if let Some(operation) = ctx.images {
        adapter.forward_images(target.account_id.as_deref().unwrap_or(""), body,
            ctx.client_headers, target.proxy.clone(), operation, ctx.telemetry).await
    } else if let Some(native) = ctx.native.filter(|native| {
        crate::server::core::plugin_host::script::native::protocol(provider_id, wire_model) == Some(native.protocol)
            && native.protocol != crate::server::core::protocol::native::WireProtocol::Chat
    }) {
        let prepared = match super::native_payload::prepare(ctx, native, provider_id, target.account.as_ref(), degraded) {
            Ok(prepared) => prepared,
            Err(error) => {
                ctx.telemetry.finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
                return Err(error);
            }
        };
        crate::server::core::plugin_host::script::native::forward(provider_id,
            target.account_id.as_deref().unwrap_or(""), prepared.body.into_owned(), ctx.client_headers,
            target.proxy.clone(), native.protocol, &model, ctx.stream, ctx.telemetry).await
    } else if ctx.native.is_some_and(|native| native.requires_native()) {
        Err(GatewayError::bad_request("当前账号所选模型无法承接此原生协议请求")
            .with_code("account_model_unavailable"))
    } else {
        super::plugin_forward::forward(
            adapter, &service.store, target.account_id.as_deref().unwrap_or(""), body,
            ctx.client_headers, target.proxy.clone(), ctx.stream, ctx.telemetry, budget,
        ).await
    };
    match forwarded {
        Ok(outcome) => {
            // 收到响应流还不能证明成功；提前写账号也会作废该流的条件冷却来源。
            let awaiting_workbuddy_stream = provider_id == "workbuddy"
                && crate::server::core::plugin_host::wasm::owns(provider_id)
                && matches!(&outcome, ForwardOutcome::Stream { .. });
            if !awaiting_workbuddy_stream {
                cap_cleared(
                    service,
                    &target,
                    wire_model,
                    &limit_model_label(&model, wire_model),
                    &Value::Null,
                    provider_id,
                ).await;
            }
            logging::verbose(
                "[Upstream]",
                &format!("会话式转发完成（{}ms）", logging::now_ms() - started_at),
            );
            // 明细定稿：这条路径的成功标志是「outcome 拿到了」（会话式转发的
            // 状态码由协议层自定，取不到上游 HTTP 码），所以 status 给 None、
            // 不带错误 —— 前端把它渲染成「成功」（无状态码）。
            ctx.telemetry.finish_last_attempt(None, None);
            // 会话适配器只收到上游真名；客户端别名由外层可信请求体恢复。
            // 插件路径返回的 Chat SSE 统一经由 `ForwardStream` 做 reasoning 合并、保活换行剥除
            // 与 model 回写（包括 DeepSeek 网页等有状态插件，避免逐词分片在客户端碎成多段），
            // 与无状态路径及非流式聚合同口径；`Native` 透传流仍落到下方的 `attach_slot`。
            let mut response_policy = frame_policy_of(adapter, &model);
            if ctx.routing.group.is_some() {
                response_policy.rewrite = Some(super::sse::ModelRewrite { requested: model.clone() });
            }
            let outcome = match outcome {
                ForwardOutcome::Stream { status, stream } => {
                    return Ok(ForwardOutcome::Stream {
                        status,
                        stream: Box::new(super::ForwardStream::from_translated(
                            Box::pin(stream), slot.take(), connections.handoff(),
                            ctx.telemetry.clone(),
                            response_policy,
                        )),
                    });
                }
                ForwardOutcome::Completion { mut body } if response_policy.rewrite.is_some() => {
                    if let Some(current) = body.get_mut("model").filter(|value| value.as_str() != Some(model.as_str())) {
                        *current = Value::String(model);
                    }
                    ForwardOutcome::Completion { body }
                }
                other => other,
            };
            Ok(attach_slot(outcome, slot, connections))
        }
        // 内部原样返回错误；分类、限额冷却与换账号由外层 attempt_queue 处理。
        Err(error) => {
            // 只在终端：这条错误会作为 GatewayError 抛回入口，由 `api::chat` /
            // `api::protocol` 记进请求日志（明细的 error 也是同一条文案）。
            logging::console_line("[Upstream]", &format!("❌ {}", error.message));
            // 明细定稿：状态码取网关错误的（有状态路径的错误由适配器定档，
            // 502/500/上游码都可能），错误摘要用同一条文案 —— 与列表里
            // 「错误」列显示的是同一个根因。
            ctx.telemetry
                .finish_last_attempt(Some(i64::from(error.status_code)), Some(&error.message));
            Err(error)
        }
    }
}

/// 有状态路径的槽位处理：**流式挂到流上、非流式当即释放**（见 `attempt_stateful`）。
///
/// 为什么要挂到流上（而不是拿个 outcome 就放行）：去重队列的语义是「相同 body 的
/// 快速重试在代理内排队等前一个**完成**」，而「完成」的定义是「响应字节下发完」
/// （`InFlightGuard` 的说明）。有状态 provider 的下行帧由协议层的后台任务产出，
/// 流对象本身是通用的 `Box<dyn Stream>`，于是这里包一层只为**持有那个凭证** ——
/// 不读、不改、不缓存字节，透传语义逐字节不变。
///
/// 账号级连接凭证（`connections`）走**同一条规则**：流式时一起挂到流上，
/// 非流式时随本函数返回析构。两条凭证的生命周期因此完全一致，不需要各自
/// 维护释放时机。
pub(super) fn attach_slot(
    outcome: ForwardOutcome,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> ForwardOutcome {
    match outcome {
        ForwardOutcome::Stream { status, stream } => ForwardOutcome::Stream {
            status,
            stream: Box::new(SlotHoldingStream {
                inner: stream,
                _slot: slot.take(),
                // handoff 转移所有权：本栈帧的凭证随即失效（见其说明）
                _connection: connections.handoff(),
            }),
        },
        ForwardOutcome::Native(mut response) => {
            if let super::native::NativeBody::Stream(stream) = response.body {
                response.body = super::native::NativeBody::Stream(Box::new(SlotHoldingStream {
                    inner: stream,
                    _slot: slot.take(),
                    _connection: connections.handoff(),
                }));
            } else {
                drop(slot.take());
            }
            ForwardOutcome::Native(response)
        }
        other => {
            // 非流式：聚合已经完成，凭证在这里析构即放行（与无状态路径同）
            drop(slot.take());
            other
        }
    }
}

/// 只为一个目的存在的流包装：**持有在途槽位与连接计数两份凭证**（见 `attach_slot`）。
///
/// 逐项原样转发 `inner` 的每个 `Item`（含 `Err`），没有自己的缓冲与状态。
struct SlotHoldingStream {
    inner: Box<dyn futures::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + Unpin>,
    /// 凭证：本流被 drop（流跑完 / 客户端断开 / 服务退出）时析构并放行等待者
    _slot: Option<InFlightGuard>,
    /// 账号级连接凭证：同一时刻析构，把该账号的计数 -1
    _connection: ConnectionGuard,
}

impl futures::Stream for SlotHoldingStream {
    type Item = Result<bytes::Bytes, std::io::Error>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use futures::StreamExt;
        // 字段全是 Unpin（Box / Option），自身即 Unpin，get_mut 安全
        self.get_mut().inner.poll_next_unpin(cx)
    }
}

/// 请求成功后的限额标记清理（含「已恢复可用」事件）。
///
/// 独立出来是因为成功路径在 401 刷新重试之后才到达，而那时 `target` 与
/// `session` 都还在作用域里 —— 抽成函数让「成功到底清了什么」一眼可见。
pub(super) async fn cap_cleared(
    service: &UpstreamService,
    target: &RouteTarget,
    model: &str,
    model_label: &str,
    session: &Value,
    provider_id: &str,
) {
    let Some(account_id) = target.account_id.as_deref() else {
        return;
    };
    let store = service.store.clone();
    let id = account_id.to_string();
    let wire_model = model.to_string();
    let cleared = crate::server::core::blocking::run(move || {
        let cooldown = store.clear_policy_cooldown(&id, &wire_model);
        let model_limit = store.clear_rate_limit(&id, &wire_model);
        (cooldown, model_limit)
    }).await;
    let Ok((cooldown, model_limit)) = cleared else {
        return;
    };
    let label = account_label(target.account.as_ref(), account_id, session);
    for message in recovered_event_messages(cooldown, model_limit, &label, model_label, provider_id) {
        rotate::report_limit_event(
            "info",
            &message,
            None,
            Some(&label),
            model,
            None,
            0,
            0,
            None,
            provider_id,
        );
    }
}

/// 请求成功后要上报的恢复事件文案：清掉几样就报几条。
///
/// 共享冷却挡的是这一家的全部账号，解除它不是「这个账号恢复了」；整家的条目
/// （`@provider`）说的是「对全部模型的那一条」——按模型的共享条目或账号级冷却
/// 可能还在，不说全部模型都可用。
pub(super) fn recovered_event_messages(
    cleared: ClearedCooldown,
    model_limit: bool,
    label: &str,
    model_label: &str,
    provider: &str,
) -> Vec<String> {
    let mut messages = Vec::new();
    if cleared.account || model_limit {
        messages.push(format!("账号「{label}」对模型 {model_label} 已恢复可用"));
    }
    let provider = crate::server::core::providers::label_of(provider);
    if cleared.provider {
        messages.push(format!(
            "提供商「{provider}」对全部模型的共享冷却已解除（账号「{label}」请求成功）"
        ));
    }
    if cleared.model {
        messages.push(format!(
            "提供商「{provider}」对模型 {model_label} 的共享冷却已解除（账号「{label}」请求成功）"
        ));
    }
    messages
}

/// 上游请求体里的模型名（缺失/非字符串给空串，与改造前一致）
pub(super) fn model_of(body: &Value) -> String {
    body.get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 限额事件的模型文案：以**上游真名**为主读数。
///
/// 冷却键是上游真名，账号页的「限流」列读的也是它 —— 日志若打印请求名，
/// 就会出现「日志说 `gpt-5.6-luna`、账号页说 `deepseek-v4.1-flash`」这种
/// 看起来像记错账号的分歧。所以两者都用真名，仅在请求名不同（映射生效）时
/// 补一段 `请求名 →` 前缀，用户仍能对上「我刚发的那个名字」。
pub(super) fn limit_model_label(requested: &str, wire: &str) -> String {
    let requested = requested.trim();
    let wire = wire.trim();
    if wire.is_empty() {
        // 没有真名（请求体没带 model）：退回请求名，与改造前逐字一致
        return if requested.is_empty() { "(默认)".to_string() } else { requested.to_string() };
    }
    if requested.is_empty() || requested.eq_ignore_ascii_case(wire) {
        return wire.to_string();
    }
    format!("{requested} → {wire}")
}

/// 下发帧的改写策略：能力位由适配器回答，全局开关由配置回答，通用层不出现
/// provider 分支。
///
///   - model 名回写：小浣熊 / AutoClaw / Cline 的上游会回自己的内部名，
///     见插件的 `raccoon` 实现与 `sse.rs` 的模块头；
///   - 丢弃保活换行分片：WorkBuddy / AutoClaw 上游会在正文分片之间
///     插一帧只含换行的 content（实测口径见 `sse::is_newline_keepalive`），
///     **且**要把 `stripNewlineKeepalive` 开关打开（默认关，见
///     `config::KEY_STRIP_NEWLINE_KEEPALIVE`）—— 装配规则与两位的先后关系
///     写在 [`super::sse::FramePolicy::assembled`]。
///
/// 其余 provider（以及没开开关的本两家）得到全关的 `FramePolicy`，下发帧
/// 逐字节不变（workbuddy 那条「透传逐字节不变」的硬要求只在开关打开时让路一次）。
pub(super) fn frame_policy_of(adapter: &dyn ProviderAdapter, model: &str) -> super::sse::FramePolicy {
    super::sse::FramePolicy::assembled(
        adapter
            .sse_model_rewrite()
            .then(|| super::sse::ModelRewrite { requested: model.to_string() }),
        adapter.sse_strip_newline_chunks(),
        crate::server::config::strip_newline_keepalive(),
    )
}

#[cfg(test)]
async fn send_with_retry(
    adapter: &dyn ProviderAdapter, transport: &TransportRequest, budget: &mut RetryBudget,
    capture: Option<&crate::server::core::debug_traffic::TrafficCapture>,
    telemetry: &std::sync::Arc<super::usage::RequestTelemetry>, _degraded: bool,
    images: Option<crate::server::core::providers::images::ImageResponseKind>,
    network: Option<&crate::server::core::providers::policy::NetworkPolicy>,
) -> Result<super::images::ImageResponse, OutboundFailure> {
    super::error_policy_send::send_with_retry(adapter, transport, budget, capture, telemetry, images, network).await
}

#[cfg(test)]
fn replay_blocked_failure(error: GatewayError) -> OutboundFailure {
    OutboundFailure {
        class: UpstreamErrorClass::Fatal {
            status: u16::try_from(error.status_code).unwrap_or(502),
            message: error.message.clone(), upstream_code: error.upstream_code,
        },
        error, stop: true, policy: Default::default(),
    }
}

/// 手动终止在 `send_with_retry` 里的返回形态（见 [`cancelled_error`] 的说明：
/// 调用方按令牌判定，不读这里的 `class`）。
#[cfg(test)]
fn cancelled_failure() -> OutboundFailure {
    OutboundFailure {
        class: UpstreamErrorClass::Fatal {
            status: cancellation::MANUAL_TERMINATED_STATUS as u16,
            message: cancellation::MANUAL_TERMINATED.to_string(),
            upstream_code: None,
        },
        error: cancellation::cancelled_error(),
        stop: true,
        policy: Default::default(),
    }
}

/// 发一次上游请求；被手动终止时**立即**放弃等待（不等响应头超时）。
///
/// 上游连接随 future 被丢弃而关闭（与客户端断开时的取消是同一机制），
/// 错误文案直接用手动终止的原文 —— 它不会被当成传输失败重试（调用方在
/// 传输失败分支的最前面查令牌）。
#[cfg(test)]
async fn send_or_cancel(
    network: &mut super::network_fallback::Fallback,
    telemetry: &crate::server::core::upstream::usage::RequestTelemetry,
) -> Result<reqwest::Response, super::request::UpstreamRequestError> {
    let Some(token) = telemetry.cancel_token() else {
        return network.send().await;
    };
    tokio::select! {
        result = network.send() => result,
        _ = token.cancelled() => Err(super::request::UpstreamRequestError {
            message: cancellation::MANUAL_TERMINATED.to_string(),
            reason: cancellation::MANUAL_TERMINATED.to_string(),
            safe_to_retry: false,
            network_failure: false,
        }),
    }
}

/// 拒答落到客户端时的错误形态。
///
/// ── 为什么配额型是 429 而内容型仍是 502 ───────────────────────
/// 配额型：**本账号的额度用完了** —— 同号重试无用，但等窗口重置后同一份请求
/// 大概率能成。这正是 429 + `Retry-After` 的语义（与 Trae 的
/// `SoftRate | PlanLimit → 429` 同一口径），客户端据此退避而不是放弃。
/// 内容型：**这份内容被上游拦了**，换一家也会被拦；回 429 等于让客户端按退避
/// 重试同一份内容 —— 那是骗它排队。所以保持 502，文案里说的是「改内容或换服务商」。
///
/// `reset_at > 0` 才挂 `Retry-After`：算不出恢复时刻就不给头（见
/// `GatewayError::with_retry_after_seconds` 的说明）。
#[cfg(test)]
fn quota_refusal_error(client_text: String, reset_at: i64, is_quota: bool) -> GatewayError {
    if !is_quota {
        return GatewayError::with_status(502, client_text);
    }
    let error = GatewayError::with_status(429, client_text);
    let seconds = (reset_at - logging::now_ms()) / 1000;
    if seconds > 0 {
        error.with_retry_after_seconds(seconds as u64)
    } else {
        error
    }
}

#[cfg(test)]
mod local_failure {
    //! 「本机就发不出去」这一条在编排层的两条判据。
    //!
    //! 顺延链本身（构造期失败 → 换下一个候选家）要真实的账号与选路，留给生产
    //! 对拍（NAS 上 -14 与 -15 的 `attempts` 差异就是它的证据）。这里钉的是两个
    //! 容易被顺手改掉的口径。

    use super::readiness;
    use super::TRANSIENT_RETRY_STATUSES;
    use super::direct_switch_status;

    #[test]
    fn a_local_failure_is_never_resent_in_place() {
        // 556 不在瞬时名单里：原地重发的第二次与第一次必然得到同一个失败
        // （令牌池不会因为多等 5 秒就有货），而每一次重发都要客户端多等一个间隔。
        assert!(
            !TRANSIENT_RETRY_STATUSES.contains(&readiness::LOCAL_PRECONDITION_STATUS),
            "本地前置条件的出路只有换号一条"
        );
        // 对照组：上游真的 503 仍然原地重发 —— 别把这条名单整块清空
        assert!(TRANSIENT_RETRY_STATUSES.contains(&503));
    }

    #[test]
    fn the_local_status_is_not_a_user_configurable_switch_code() {
        // 「指定错误码直接换号」名单是用户配的（默认 402）。556 不该依赖它：
        // 用户把名单清空也挡不住本地失败换号，反过来用户点名 556 也不该有额外效果。
        // 这条用例的存在是为了让「改成走名单」这个念头先撞上说明。
        assert!(!direct_switch_status(i64::from(readiness::LOCAL_PRECONDITION_STATUS)));
    }

    #[test]
    fn a_quota_refusal_reaches_the_client_as_429_with_the_wait_it_knows() {
        // 配额拒答：客户端要能据此**退避**，所以 429 +（已知时）`Retry-After`。
        let now = crate::server::logging::now_ms();
        let error = super::quota_refusal_error("配额拒绝".to_string(), now + 90_000, true);
        assert_eq!(429, error.status_code);
        assert_eq!(Some(90), error.retry_after_secs);
        // 算不出恢复时刻（0）：仍然是 429，但**不带头** —— 不给编造的等待时长
        let unknown = super::quota_refusal_error("配额拒绝".to_string(), 0, true);
        assert_eq!(429, unknown.status_code);
        assert_eq!(None, unknown.retry_after_secs);
        // 已过的恢复时刻同理（冷却已失效），不给一个负数/零头
        let stale = super::quota_refusal_error("配额拒绝".to_string(), now - 60_000, true);
        assert_eq!(None, stale.retry_after_secs);
    }

    #[test]
    fn a_content_refusal_stays_502_so_clients_do_not_queue_on_the_same_body() {
        // 内容型：换一家也会被拦 ⇒ 不能用「等一会儿再来」的语义骗客户端排队。
        let now = crate::server::logging::now_ms();
        let error = super::quota_refusal_error("内容拒答".to_string(), now + 90_000, false);
        assert_eq!(502, error.status_code);
        assert_eq!(None, error.retry_after_secs, "内容型不该带 Retry-After");
    }
}
