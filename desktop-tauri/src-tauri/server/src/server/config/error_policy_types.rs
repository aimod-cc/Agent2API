use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind { RateLimit, Quota, Auth, Balance, Transient, Unsupported, BadRequest, Content, Unknown }

impl ErrorKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::RateLimit => "rate_limit", Self::Quota => "quota", Self::Auth => "auth", Self::Balance => "balance",
            Self::Transient => "transient", Self::Unsupported => "unsupported", Self::BadRequest => "bad_request",
            Self::Content => "content", Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorAction { SwitchAccount, RetryThenSwitch, RefreshThenSwitch, SwitchProvider, ReturnError }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownMode { Upstream, Fixed, Protection, Deprioritize, None }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownScope { Auto, Model, Account, Provider }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ErrorRule {
    pub id: String,
    pub name: String,
    pub kind: ErrorKind,
    #[serde(default)]
    pub statuses: Vec<u16>,
    #[serde(default)]
    pub code: String,
    #[serde(default = "all_providers")]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub action: ErrorAction,
    pub cooldown: CooldownMode,
    pub fallback_seconds: u64,
    #[serde(default)]
    pub exponential: bool,
    pub fallback_cap_seconds: u64,
    pub scope: CooldownScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginErrorRule {
    #[serde(flatten)]
    pub rule: ErrorRule,
    pub plugin_rule_id: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginErrorClassification {
    pub kind: ErrorKind,
    pub statuses: Vec<u16>,
    pub codes: Vec<String>,
    pub scope: Option<CooldownScope>,
    pub hard_stop: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeclaredErrorPolicy {
    pub rules: Vec<PluginErrorRule>,
    pub classifications: Vec<PluginErrorClassification>,
}

/// 换账号上限的上界：与转发层 `MAX_ROUTE_ATTEMPTS` 对齐。
pub const MAX_SWITCHES: u64 = 100;

fn all_providers() -> String { "*".into() }
fn enabled() -> bool { true }

/// 换账号上限的上界：与转发层 `MAX_ROUTE_ATTEMPTS` 对齐。
///
/// 路由的意义是「试到有候选能答上来为止」，所以默认值取一个足够大的数 ——
/// 队列里有几个可用账号就试几个。上限放到 100（而不是 32）：账号多的部署
/// 一次排队就能排到几十个候选，「配了 100 却只换 32 次」等于又给队列截了尾。
pub const MAX_SWITCHES: u64 = 100;

/// 默认规则集的版本号。
///
/// 规则是**出厂默认**而不是用户手写的清单：升级到本版之后默认动作统一改成
/// 「换号 / 跳过这一家」，并给请求有误类错误补上短冷却（避免同一个已知坏掉的
/// 账号×模型被下一条请求反复挑中）。旧版本存下来的 `routingErrorPolicy`
/// 里那套 `return_error + 不冷却` 的组合必须跟着升级，否则用户升级了二进制
/// 却还在跑旧口径 —— 见 `config::error_policy::from_raw` 的升级分支。
///
/// v3：登录失效（401）也带账号级短冷却。续期没救回来的账号如果既不冷却、
/// 也不退出轮转，下一条请求还会轮到它再吃一次 401 —— 日志上就是每隔几秒
/// 一条 401，队列里明明有别的家能答，却一直排在一个已经失效的账号后面。
pub const RULES_VERSION: u64 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ErrorSettings {
    /// 默认规则集的版本；0 = 本字段出现之前的旧配置。
    ///
    /// 这里必须写字段级 `#[serde(default)]`：结构体上已有 `#[serde(default)]`，
    /// 缺字段时会回落到 `ErrorSettings::default()` 的值（= 最新版本），那样旧
    /// 存盘就会被当成「已经是最新口径」而跳过升级。字段级默认取 0 才对。
    #[serde(default)]
    pub rules_version: u64,
    pub resends: u64,
    pub switches: u64,
    pub interval_seconds: u64,
    pub wait_budget_seconds: u64,
    pub cooldown_floor_seconds: u64,
    pub backoff: bool,
    pub backoff_seconds: u64,
    pub backoff_cap_seconds: u64,
    pub sink: bool,
    pub sink_seconds: u64,
    pub breaker: bool,
    pub breaker_failures: u64,
    pub breaker_seconds: u64,
    pub breaker_successes: u64,
    pub rules: Vec<ErrorRule>,
    pub overrides: Vec<ErrorRule>,
}

impl Default for ErrorSettings {
    fn default() -> Self {
        Self {
            rules_version: RULES_VERSION,
            resends: 0, switches: MAX_SWITCHES, interval_seconds: 5, wait_budget_seconds: 30, cooldown_floor_seconds: 30,
            backoff: true, backoff_seconds: 30, backoff_cap_seconds: 300, sink: true, sink_seconds: 1800,
            // 熔断默认打开：失败的账号连续失败到阈值后先退出轮转，让队列里
            // 其他家先接活 —— 冷却只是「过一会儿再试」，熔断才是「先别用它」。
            breaker: true, breaker_failures: 3, breaker_seconds: 120, breaker_successes: 2,
            rules: default_rules(), overrides: Vec::new(),
        }
    }
}

pub fn v1_default_rules() -> Vec<ErrorRule> {
    use CooldownMode::*;
    use ErrorAction::*;
    use ErrorKind::*;
    let rule = |kind: ErrorKind, name: &str, statuses: &[u16], action, cooldown, fallback_seconds, exponential, scope| ErrorRule {
        id: kind.id().into(), name: name.into(), kind, statuses: statuses.to_vec(), code: String::new(), provider: "*".into(),
        model: String::new(), enabled: true, action, cooldown, fallback_seconds, exponential, fallback_cap_seconds: 1800, scope,
    };
    // ── 默认动作统一为「换下一个候选」─────────────────────────
    // 路由的职责是让下游不中断：上游任何一次失败都说明「这个账号 × 这个模型
    // 这一次没答上来」，换一个候选（同家另一个账号、另一家、路由组里的另一个
    // 成员模型）仍可能成功。所以除登录失效（先续期再换）与能力不支持（换家）
    // 之外，全部直接顺延，**不做同一账号的原地重发** —— 那只会让客户端干等，
    // 并且把「上游已经明确拒绝」当成「再试一次也许就好了」。
    //
    // 冷却只给真正属于账号/额度状态的类型：限流、额度、余额、连接或服务异常
    // （退避 + 熔断计数）、登录失效（账号级）。请求本身有误（400/413/422）、
    // 内容被拒（内容策略）与能力不支持也**留一段短冷却**：不是为了惩罚账号，
    // 而是为了让「刚在同一个 账号×模型 上失败过的组合」在接下来的几十秒里别
    // 再被同一条坏请求抢着试一遍 —— 这就是用户要的「限制器」。
    //
    // 登录失效（401）原本没有冷却：续期失败后账号既不冷却、也不会被移出队列，
    // 于是**下一条请求**仍然轮到它、再吃一次 401、再续期一次 —— 日志里的
    // 「每隔几秒一条 CodeArts 401」就是这么来的。现在给它一段账号级短冷却：
    // 续期没救回来的账号先退出轮转 60 秒，让队列里别的候选先去答。
    // 要「允许直接把错误返回下游」的码，走「提供商例外」（`overrides`）配置，
    // 见 `config::error_policy` 对旧「指定错误码」名单的映射。
    vec![
        rule(RateLimit, "请求限流", &[429], SwitchAccount, Upstream, 60, false, CooldownScope::Auto),
        rule(Quota, "额度耗尽", &[429], SwitchAccount, Upstream, 600, true, CooldownScope::Auto),
        rule(Auth, "登录失效", &[401], RefreshThenSwitch, Fixed, 60, false, CooldownScope::Account),
        rule(Balance, "余额不足", &[402], SwitchAccount, Upstream, 600, false, CooldownScope::Account),
        rule(Transient, "连接或服务异常", &[408, 500, 502, 503, 504], SwitchAccount, Protection, 60, false, CooldownScope::Auto),
        rule(Unsupported, "能力不支持", &[501], SwitchProvider, Fixed, 60, false, CooldownScope::Model),
        rule(BadRequest, "请求有误", &[400, 413, 422], SwitchAccount, Fixed, 60, false, CooldownScope::Model),
        rule(Content, "内容被拒绝", &[], SwitchAccount, Fixed, 60, false, CooldownScope::Model),
        rule(Unknown, "其他错误", &[], SwitchAccount, Protection, 60, false, CooldownScope::Auto),
    ]
}

pub fn v2_default_balance_rule() -> ErrorRule {
    ErrorRule {
        id: ErrorKind::Balance.id().into(),
        name: "余额不足".into(),
        kind: ErrorKind::Balance,
        statuses: vec![402],
        code: String::new(),
        provider: "*".into(),
        model: String::new(),
        enabled: true,
        action: ErrorAction::SwitchAccount,
        cooldown: CooldownMode::Upstream,
        fallback_seconds: 600,
        exponential: false,
        fallback_cap_seconds: 1800,
        scope: CooldownScope::Account,
    }
}

pub fn default_rules() -> Vec<ErrorRule> {
    use CooldownMode::*;
    use ErrorAction::*;
    use ErrorKind::*;
    let rule = |kind: ErrorKind, name: &str, statuses: &[u16], action, cooldown, fallback_seconds, exponential, fallback_cap_seconds, scope| ErrorRule {
        id: kind.id().into(), name: name.into(), kind, statuses: statuses.to_vec(), code: String::new(), provider: "*".into(),
        model: String::new(), enabled: true, action, cooldown, fallback_seconds, exponential, fallback_cap_seconds, scope,
    };
    vec![
        rule(RateLimit, "请求限流", &[429], SwitchAccount, Upstream, 60, false, 1800, CooldownScope::Auto),
        rule(Quota, "额度耗尽", &[429], SwitchAccount, Upstream, 600, true, 1800, CooldownScope::Auto),
        rule(Auth, "登录失效", &[401], RefreshThenSwitch, Fixed, 300, true, 1800, CooldownScope::Account),
        rule(Balance, "余额不足", &[402], SwitchAccount, Upstream, 600, true, 21_600, CooldownScope::Account),
        rule(Transient, "连接或服务异常", &[408, 500, 502, 503, 504], RetryThenSwitch, Protection, 60, false, 1800, CooldownScope::Auto),
        rule(Unsupported, "能力不支持", &[501], SwitchProvider, Deprioritize, 1800, false, 1800, CooldownScope::Auto),
        rule(BadRequest, "请求有误", &[400, 413, 422], SwitchProvider, Deprioritize, 1800, false, 1800, CooldownScope::Auto),
        rule(Content, "内容被拒绝", &[], SwitchProvider, Deprioritize, 1800, false, 1800, CooldownScope::Provider),
        rule(Unknown, "其他错误", &[], SwitchAccount, Deprioritize, 1800, false, 1800, CooldownScope::Auto),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSource { Override, Plugin, Global }

impl ErrorSettings {
    pub fn validate(&self) -> Result<(), String> {
        let bounds = [
            (self.resends, 0, 10, "原账号重发次数"), (self.switches, 0, MAX_SWITCHES, "换账号上限"),
            (self.interval_seconds, 0, 300, "重发间隔"), (self.wait_budget_seconds, 0, 300, "累计等待上限"),
            (self.cooldown_floor_seconds, 1, 60, "最短冷却"), (self.backoff_seconds, 1, 3600, "首次失败休息"),
            (self.backoff_cap_seconds, self.backoff_seconds, 3600, "最长失败休息"), (self.sink_seconds, 30, 3600, "降低优先级时长"),
            (self.breaker_failures, 1, 20, "连续失败阈值"), (self.breaker_seconds, 10, 600, "连续失败保护时长"),
            (self.breaker_successes, 1, 10, "恢复成功次数"),
        ];
        for (value, min, max, name) in bounds {
            if !(min..=max).contains(&value) { return Err(format!("{name}必须是 {min}–{max} 的整数")); }
        }
        if self.rules.len() != 9 || self.overrides.len() > 200 { return Err("全局错误规则必须完整，提供商例外最多 200 条".into()); }
        if self.rules_version > RULES_VERSION { return Err("这份设置来自更新的版本，请升级后再保存".into()); }
        let mut ids = std::collections::HashSet::new();
        let mut kinds = std::collections::HashSet::new();
        for (rule, global) in self.rules.iter().map(|rule| (rule, true)).chain(self.overrides.iter().map(|rule| (rule, false))) {
            for (text, max, name) in [(&rule.id, 128, "规则标识"), (&rule.name, 100, "规则名称"), (&rule.provider, 256, "提供商"), (&rule.model, 256, "模型"), (&rule.code, 256, "业务码")] {
                if text.len() > max || text.chars().any(char::is_control) || text.trim() != text { return Err(format!("{name}包含空白、控制字符或超过长度上限")); }
            }
            if rule.id.is_empty() || rule.name.is_empty() || rule.provider.is_empty() || !ids.insert(&rule.id) { return Err("规则标识、名称或提供商为空，或规则标识重复".into()); }
            if global && (rule.id != rule.kind.id() || !rule.enabled || !kinds.insert(rule.kind.id()) || rule.provider != "*" || !rule.model.is_empty() || !rule.code.is_empty()) {
                return Err("全局规则按错误类型唯一，提供商、模型和业务码条件请使用例外规则".into());
            }
            if rule.statuses.len() > 50 || rule.statuses.iter().any(|status| !(400..600).contains(status)) { return Err("错误状态码必须在 400–599 范围，最多 50 项".into()); }
            if !(1..=86400).contains(&rule.fallback_seconds) || !(rule.fallback_seconds..=86400).contains(&rule.fallback_cap_seconds) { return Err("冷却时间必须在 1–86400 秒范围，上限不能短于首次时间".into()); }
            if rule.kind != ErrorKind::Auth && rule.action == ErrorAction::RefreshThenSwitch {
                return Err("仅登录失效规则可以使用凭证续期".into());
            }
        if self.rules.len() != 9 || self.overrides.len() > 200 { return Err("全局错误规则必须完整，提供商例外最多 200 条".into()); }
        if self.rules_version > RULES_VERSION { return Err("这份设置来自更新的版本，请升级后再保存".into()); }
        }
        Ok(())
    }

    pub fn resolve(&self, kind: ErrorKind, status: u16, code: &str, provider: &str, model: &str) -> &ErrorRule {
        let codes = if code.is_empty() { Vec::new() } else { vec![code] };
        self.resolve_with(&[], kind, status, &codes, provider, model).0
    }

    pub fn resolve_with<'a>(&'a self, plugin_rules: &'a [PluginErrorRule], kind: ErrorKind, status: u16, codes: &[&str], provider: &str, model: &str) -> (&'a ErrorRule, RuleSource) {
        if let Some(rule) = self.overrides.iter().find(|rule| rule.kind == kind && matches_condition(rule, status, codes, provider, model)) {
            return (rule, RuleSource::Override);
        }
        let mut best: Option<(&PluginErrorRule, (bool, bool, bool))> = None;
        for item in plugin_rules {
            let rule = &item.rule;
            if rule.kind != kind || !matches_condition(rule, status, codes, provider, model) { continue; }
            if self.overrides.iter().any(|over| over.id == rule.id || (over.provider == rule.provider && over.id == item.plugin_rule_id)) { continue; }
            let score = (!rule.model.is_empty(), !rule.code.is_empty(), !rule.statuses.is_empty());
            if best.is_none_or(|(_, prev)| score > prev) { best = Some((item, score)); }
        }
        if let Some((item, _)) = best { return (&item.rule, RuleSource::Plugin); }
        let global = self.rules.iter().find(|rule| rule.enabled && rule.kind == kind)
            .or_else(|| self.rules.iter().find(|rule| rule.kind == ErrorKind::Unknown))
            .unwrap_or(&self.rules[0]);
        (global, RuleSource::Global)
    }

    pub fn infer_exception_kind(&self, plugin_rules: &[PluginErrorRule], status: u16, codes: &[&str], provider: &str, model: &str) -> Option<ErrorKind> {
        if let Some(rule) = self.overrides.iter().find(|rule| rule.provider == provider
            && (!rule.code.is_empty() || !rule.statuses.is_empty())
            && matches_condition(rule, status, codes, provider, model)) {
            return Some(rule.kind);
        }
        let mut best: Option<(&PluginErrorRule, (bool, bool, bool))> = None;
        for item in plugin_rules {
            let rule = &item.rule;
            if rule.provider != provider || (rule.code.is_empty() && rule.statuses.is_empty())
                || !matches_condition(rule, status, codes, provider, model) { continue; }
            if self.overrides.iter().any(|over| over.id == rule.id || (over.provider == rule.provider && over.id == item.plugin_rule_id)) { continue; }
            let score = (!rule.model.is_empty(), !rule.code.is_empty(), !rule.statuses.is_empty());
            if best.is_none_or(|(_, prev)| score > prev) { best = Some((item, score)); }
        }
        best.map(|(item, _)| item.rule.kind)
    }
}

fn matches_condition(rule: &ErrorRule, status: u16, codes: &[&str], provider: &str, model: &str) -> bool {
    rule.enabled
        && (rule.provider == "*" || rule.provider == provider)
        && (rule.model.is_empty() || rule.model == model)
        && (rule.code.is_empty() || codes.iter().any(|code| *code == rule.code))
        && (rule.statuses.is_empty() || rule.statuses.contains(&status))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认口径：除登录失效（先续期）与能力不支持（换家）之外，全部换号；
    /// 一次原地重发都不做，换号上限覆盖整条候选队列。
    #[test]
    fn defaults_fail_over_on_every_upstream_error() {
        let settings = ErrorSettings::default();
        assert_eq!(settings.resends, 0, "默认不做同一账号原地重发");
        assert_eq!(settings.switches, MAX_SWITCHES, "默认换号上限要能走完候选队列");
        assert!(settings.validate().is_ok(), "默认设置必须自身合法");
        for rule in &settings.rules {
            match rule.kind {
                ErrorKind::Auth => assert_eq!(rule.action, ErrorAction::RefreshThenSwitch),
                ErrorKind::Unsupported => assert_eq!(rule.action, ErrorAction::SwitchProvider),
                _ => assert_eq!(rule.action, ErrorAction::SwitchAccount, "{} 默认应换号", rule.kind.id()),
            }
        }
    }

    /// 登录失效也要留冷却：续期没救回来的账号必须先退出轮转，否则下一条请求
    /// 还会轮到它、再吃一次 401（日志上就是每隔几秒一条 401）。
    #[test]
    fn auth_rule_cools_the_account_after_401() {
        let settings = ErrorSettings::default();
        let rule = settings.rules.iter().find(|rule| rule.kind == ErrorKind::Auth).expect("auth rule");
        assert_eq!(rule.action, ErrorAction::RefreshThenSwitch, "401 仍然先续期");
        assert_ne!(rule.cooldown, CooldownMode::None, "401 续期失败后要冷却账号");
        assert_eq!(rule.scope, CooldownScope::Account, "401 是账号级的失效");
    }

    /// 熔断默认打开、阈值要短：失败的账号先退出轮转，而不是冷却一到期就回到队首。
    #[test]
    fn breaker_is_on_by_default() {
        let settings = ErrorSettings::default();
        assert!(settings.breaker, "失败的账号要能被熔断摘出轮转");
        assert!(settings.breaker_failures <= 3, "阈值要短，才拦得住反复撞墙的账号");
        assert!(settings.validate().is_ok(), "默认设置必须自身合法");
    }

    /// 请求有误 / 内容被拒默认也换号（并留短冷却）；显式配成 ReturnError 依然合法。
    #[test]
    fn bad_request_and_content_may_switch_or_passthrough() {
        let settings = ErrorSettings::default();
        assert!(settings.validate().is_ok());
        let mut passthrough = ErrorSettings::default();
        for rule in &mut passthrough.rules {
            if matches!(rule.kind, ErrorKind::BadRequest | ErrorKind::Content) {
                rule.action = ErrorAction::ReturnError;
                rule.cooldown = CooldownMode::None;
            }
        }
        assert!(passthrough.validate().is_ok());
    }

    /// 换号上限的新上界必须容得下默认值。
    #[test]
    fn switch_bounds_cover_default() {
        assert!(MAX_SWITCHES >= 10);
        let mut settings = ErrorSettings::default();
        settings.switches = MAX_SWITCHES;
        assert!(settings.validate().is_ok());
        settings.switches = MAX_SWITCHES + 1;
        assert!(settings.validate().is_err());
    }
}
