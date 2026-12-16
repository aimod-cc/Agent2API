use serde_json::Value;

use crate::server::config;
#[cfg(test)]
use crate::server::core::providers::adapter::RetryAdvice;
use crate::server::core::providers::{kind_from_id, meta};
use crate::server::core::providers::adapter::UpstreamErrorClass;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::super as upstream;
use upstream::{account_display, account_label, rotate, RouteTarget, UpstreamService};

/// 上游一次请求的失败（已分类 + 已构好给客户端的错误）。
pub(in super::super) struct OutboundFailure {
    /// 适配器给出的分类（决定编排动作）
    pub(in super::super) class: UpstreamErrorClass,
    /// 给客户端的网关错误（状态码 / 文案 / 上游码）。
    ///
    /// 限额记录与事件上报也读它的 `message` —— 改造前 `markAccountLimited`
    /// 收的就是 `error.message`（`上游返回 429: {上游原文}`），
    /// accounts.json 里落的那段文案因此逐字不变。
    pub(in super::super) error: GatewayError,
    /// 插件明确终止本次请求；不再刷新凭证、降级提示词或换账号。
    pub(in super::super) stop: bool,
    pub(in super::super) policy: crate::server::core::providers::policy::ErrorPolicy,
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
pub(in super::super) struct RetryBudget {
    /// 全局基线总共几次（日志与默认上限用）
    pub(in super::super) total: usize,
    /// 全局基线还剩几次（兼容既有断言；规则覆盖请用 `remaining_for`）
    pub(in super::super) remaining: usize,
    used_count: usize,
    wait_budget_ms: u64,
    wait_used_ms: u64,
    wait_remaining_ms: u64,
    zero_locked: bool,
    pub(in super::super) policy: std::sync::Arc<config::error_policy::ErrorPolicySnapshot>,
    pub(in super::super) model: String,
}

impl RetryBudget {
    #[cfg(test)]
    pub(super) fn new(total: usize) -> Self {
        let policy = config::error_policy::snapshot();
        let wait_budget_ms = policy.settings.wait_budget_seconds.saturating_mul(1000);
        Self {
            total,
            remaining: total,
            used_count: 0,
            wait_budget_ms,
            wait_used_ms: 0,
            wait_remaining_ms: wait_budget_ms,
            zero_locked: false,
            policy,
            model: String::new(),
        }
    }

    pub(in super::super) fn from_snapshot(policy: std::sync::Arc<config::error_policy::ErrorPolicySnapshot>) -> Self {
        let total = policy.settings.resends as usize;
        let wait_budget_ms = policy.settings.wait_budget_seconds.saturating_mul(1000);
        Self {
            total,
            remaining: total,
            used_count: 0,
            wait_budget_ms,
            wait_used_ms: 0,
            wait_remaining_ms: wait_budget_ms,
            zero_locked: false,
            policy,
            model: String::new(),
        }
    }

    pub(in super::super) fn zero_resends(policy: std::sync::Arc<config::error_policy::ErrorPolicySnapshot>) -> Self {
        Self {
            total: 0,
            remaining: 0,
            used_count: 0,
            wait_budget_ms: 0,
            wait_used_ms: 0,
            wait_remaining_ms: 0,
            zero_locked: true,
            policy,
            model: String::new(),
        }
    }

    pub(in super::super) fn limit_for(&self, decision: &upstream::error_policy::ErrorDecision) -> usize {
        if self.zero_locked {
            return 0;
        }
        decision
            .rule
            .resends
            .map(|value| value as usize)
            .unwrap_or(self.total)
    }

    pub(in super::super) fn remaining_for(&self, decision: &upstream::error_policy::ErrorDecision) -> usize {
        self.limit_for(decision).saturating_sub(self.used_count)
    }

    fn effective_wait_budget_for(&self, decision: &upstream::error_policy::ErrorDecision) -> u64 {
        if self.zero_locked {
            return 0;
        }
        if decision.rule.resends.is_some() || decision.rule.interval_seconds.is_some() {
            let needed = (self.limit_for(decision) as u64).saturating_mul(decision.interval_ms);
            return self.wait_budget_ms.max(needed.min(300_000));
        }
        self.wait_budget_ms
    }

    pub(in super::super) fn can_wait_for(&self, decision: &upstream::error_policy::ErrorDecision, delay_ms: u64) -> bool {
        self.used_count < self.limit_for(decision)
            && self.wait_used_ms.saturating_add(delay_ms) <= self.effective_wait_budget_for(decision)
    }

    pub(in super::super) fn take_retry_for(&mut self, decision: &upstream::error_policy::ErrorDecision, delay_ms: u64) -> bool {
        if !self.can_wait_for(decision, delay_ms) {
            return false;
        }
        self.used_count += 1;
        self.wait_used_ms = self.wait_used_ms.saturating_add(delay_ms);
        self.remaining = self.total.saturating_sub(self.used_count);
        self.wait_remaining_ms = self.wait_budget_ms.saturating_sub(self.wait_used_ms);
        true
    }

    #[allow(dead_code)]
    pub(in super::super) fn take_retry(&mut self, delay_ms: u64) -> bool {
        if self.remaining == 0 || delay_ms > self.wait_remaining_ms { return false; }
        self.used_count += 1;
        self.wait_used_ms = self.wait_used_ms.saturating_add(delay_ms);
        self.remaining = self.total.saturating_sub(self.used_count);
        self.wait_remaining_ms = self.wait_budget_ms.saturating_sub(self.wait_used_ms);
        true
    }

    /// 已经用掉几次（适配器要这个来写文案）
    pub(in super::super) fn used(&self) -> usize {
        self.used_count
    }

    #[allow(dead_code)]
    pub(in super::super) fn can_wait(&self, delay_ms: u64) -> bool {
        self.remaining > 0 && delay_ms <= self.wait_remaining_ms
    }
}

/// 换账号前扣一次预算：还能换返回 true，已经换满返回 false。
///
/// 换满时顺手写一行终端日志 —— 这是「为什么这次只试了 N 个账号就收尾」的
/// 唯一落点（请求日志的尝试链只显示试过谁，不回答为什么停在那个数）。
///
/// 所有失败顺延都计入同一份上限，429 也不例外。
pub(in super::super) fn take_switch(switches_left: &mut usize, total: usize) -> bool {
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
pub(super) fn defer_to_next_account(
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
    request_routing: &upstream::route_context::RequestRouting,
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
pub(super) const TRANSIENT_RETRY_STATUSES: &[u16] = &[408, 500, 502, 503, 504];

/// 按**请求体字节数**拒收的状态码：这一档的结论只由「这份 body 有多大」决定，
/// 重发同一份字节必然得到同一个失败 ⇒ 不进原地重发（见 [`fallback_retry_advice`]）。
///
/// 与 [`TRANSIENT_RETRY_STATUSES`] 相反：那三个码说的是「上游或链路自己抖了一下」，
/// 再看一眼有意义；413 没有任何会变的量。
#[cfg(test)]
pub(super) const PAYLOAD_SIZE_REJECTION_STATUSES: &[u16] = &[413];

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
pub(super) const DETERMINISTIC_NOT_FOUND_STATUSES: &[u16] = &[404];

/// 轮询出网档（`core::proxy_rotate`）在 429 时**原地换出口**的次数上限。
///
/// 为什么是 3：OpenCode Zen 免费档的 429 按 IP 判（这个出口的额度用完），换出口
/// 就有机会过；但一次请求也不该无限换下去 —— 池里几十个出口全试一遍意味着
/// 几十次往返，客户端白等。换满 3 个仍 429，按「这台账号此刻确实被上游拒了」
/// 收尾（走既有的按模型冷却 + 顺延下一个账号），与没有轮询时的行为一致。
pub(super) const MAX_ROTATE_EXIT_RETRIES: usize = 3;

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
pub(super) fn direct_switch_status(status: i64) -> bool {
    u16::try_from(status)
        .map(|code| config::retry_settings().no_retry(code))
        .unwrap_or(false)
}

/// 瞬时 HTTP 错误的统一退避建议（设置页「请求重试」的全局兜底）。
///
/// `remaining` 是原地重发**还剩几次**（见 [`RetryBudget`] 的说明）；
/// 用尽即返回 None，由调用方收敛成终态错误。
#[cfg(test)]
pub(in super::super) fn transient_retry_advice(status: u16, remaining: usize) -> Option<RetryAdvice> {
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
pub(super) fn transport_retry_advice(error: &upstream::request::UpstreamRequestError, remaining: usize) -> Option<RetryAdvice> {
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
pub(in super::super) fn fallback_retry_advice(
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
pub(super) fn retry_log_line(reason: &str, delay_ms: u64, used: usize, total: usize) -> String {
    format!("⚠️ {reason}；{} 秒后重试（第 {used}/{total} 次）", delay_ms / 1000)
}
