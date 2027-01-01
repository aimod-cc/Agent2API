//! 「这次请求命中的是哪把网关 Key」以及它带来的**可用提供商 / 可用模型**限制
//! （R9，参考 OmniProxy 的 `allowed_provider_ids` / `allowed_models`）。
//!
//! ── 为什么单独一个模块（而不是塞进 api_keys.rs）────────────────
//! 两个理由：
//!   1. `api_keys.rs` 是**配置的存取层**（config.json 的 `apiKeys` 字段：解析、
//!      增删改、白名单判定），它不认识 axum；本模块是**请求作用域**的东西
//!      （塞进请求扩展、被 handler 与转发层读），它要认识 axum 的 `Request`。
//!      混在一起会让那个文件同时背两种关注点；
//!   2. 限制的**传播路径**（中间件放入 → handler 取出 → 传进转发入参）横跨
//!      `http.rs` / `api/*` / `core::upstream` 三处，落在一个有名字的类型上
//!      比散落成「某个字段的约定」好找。
//!
//! ── 中间件怎么把「命中的那把 Key」传下去（本项目选的方式）──────
//! 用 **axum 的请求扩展**（`http::Request::extensions_mut().insert(...)`）：
//!   - 类型安全、无字符串键；扩展缺失表示没有白名单，不代表通过鉴权。
//!   - **不碰请求体与请求头**：本项目多处按「客户端原始 body 的 sha256」做
//!     去重键（`api::chat` / `api::protocol`），往 body 里塞东西会改变去重键；
//!     往请求头里塞则会污染转发时透传给上游的头集合（适配器会读
//!     `client_headers`，见 `ProviderAdapter::build_chat_request`）。
//!   - 与既有做法一致：axum 的 `Extension<T>` 是「请求作用域的附加数据」的
//!     标准落点，本项目 `ServerState` 走 `State` 是因为它全局唯一，而「命中的
//!     Key」是**逐请求**的，正是 Extension 的用途。
//!
//! ── 权限对象与鉴权的边界 ────────────────────────────────────
//! 环境变量 Key 没有列表白名单，因此已鉴权请求可以没有 `KeyScope`。
//! `None` 只表示不限制权限，不表示已通过鉴权；无效、停用或无法解密的 Key
//! 必须由模型入口拒绝，不能回退为不受限制的模型调用。

use std::collections::HashSet;

use axum::extract::Request;

use crate::server::core::api_keys::{ApiKeyEntry, KeyListModes, ListMode};
use crate::server::core::key_usage::KeyUsageLimit;

/// 本次请求命中的 Key 所带来的限制（**已归一**：空列表 = 不限制）。
///
/// 存 `HashSet`（小写形式）而不是原始 `Vec<String>`：判定发生在**每一次选路
/// 尝试**与**每一个模型列表条目**上，逐条 `eq_ignore_ascii_case` 扫描是 O(n)
/// 次字符串比较；归一成小写集合后是一次哈希查找。大小写不敏感与整条链路同口径
/// （模型名、provider id 的比对历来忽略大小写，见 `model_rules` 模块头）。
#[derive(Clone, Debug, Default)]
pub struct KeyScope {
    /// 提供商名单（小写），空集合 = 不限制
    allowed_providers: HashSet<String>,
    /// 账号名单（精确匹配），空集合 = 不限制
    allowed_accounts: HashSet<String>,
    /// 对话路由组名单（精确匹配），空集合 = 不限制
    allowed_routing_groups: HashSet<String>,
    /// 对外模型名名单（小写），空集合 = 不限制
    allowed_models: HashSet<String>,
    /// 各维度的黑白名单模式（allow = 白名单，deny = 黑名单）
    list_modes: KeyListModes,
    /// 命中的 Key id / 名称（仅用于用量限额核对与提示）
    key_id: Option<String>,
    key_name: Option<String>,
    /// 用量限制配置（`None` = 不限制）
    usage_limit: Option<KeyUsageLimit>,
    /// 最大并发请求数限制（`None` = 不限制）
    max_concurrent: Option<u32>,
    account_id: Option<String>,
    require_account: bool,
}

impl KeyScope {
    /// 由一条 Key 记录构造（`allowed*` 为空 = 该维度不限制）
    pub fn from_entry(entry: &ApiKeyEntry) -> Self {
        Self {
            allowed_providers: normalize(&entry.allowed_providers),
            allowed_accounts: normalize_exact(&entry.allowed_accounts),
            allowed_routing_groups: normalize_exact(&entry.allowed_routing_groups),
            allowed_models: normalize(&entry.allowed_models),
            list_modes: entry.list_modes,
            key_id: (!entry.id.is_empty()).then(|| entry.id.clone()),
            key_name: (!entry.name.is_empty()).then(|| entry.name.clone()),
            usage_limit: entry.usage_limit.clone().filter(KeyUsageLimit::is_active),
            max_concurrent: entry.max_concurrent.filter(|v| *v > 0),
            account_id: None,
            require_account: false,
        }
    }

    /// 由远端返回的白名单直接构造（空集合 = 该维度不限制）
    pub fn from_allowlists(allowed_providers: &[String], allowed_models: &[String]) -> Self {
        Self {
            allowed_providers: normalize(allowed_providers),
            allowed_models: normalize(allowed_models),
            ..Self::default()
        }
    }

    /// 由完整四维白名单直接构造（空集合 = 该维度不限制）
    pub fn from_allowlists_full(
        allowed_providers: &[String],
        allowed_accounts: &[String],
        allowed_routing_groups: &[String],
        allowed_models: &[String],
    ) -> Self {
        Self::from_lists_with_modes(
            allowed_providers,
            allowed_accounts,
            allowed_routing_groups,
            allowed_models,
            KeyListModes::default(),
        )
    }

    /// 由完整四维名单及各自黑白名单模式构造（空集合 = 该维度不限制）
    pub fn from_lists_with_modes(
        allowed_providers: &[String],
        allowed_accounts: &[String],
        allowed_routing_groups: &[String],
        allowed_models: &[String],
        list_modes: KeyListModes,
    ) -> Self {
        Self {
            allowed_providers: normalize(allowed_providers),
            allowed_accounts: normalize_exact(allowed_accounts),
            allowed_routing_groups: normalize_exact(allowed_routing_groups),
            allowed_models: normalize(allowed_models),
            list_modes,
            ..Self::default()
        }
    }

    /// **只有这一家**（模型测试专用：测试要打在**这一行所属的家**上，
    /// 而不是「别名碰巧命中的第一家」—— 同一对外名允许在多家各挂一条映射，
    /// 不定家的话「测这一行」测出来的是别人，结论无法归因）。
    ///
    /// 模型维度不限制：测试的目标模型由请求体自己点名（那是这一行的默认绑定），
    /// 再叠一道模型白名单只会多一处可能对不上的判定。
    pub fn provider_only(provider: &str) -> Self {
        let mut allowed_providers = HashSet::new();
        let id = normalize_one(provider);
        if !id.is_empty() {
            allowed_providers.insert(id);
        }
        Self {
            allowed_providers,
            allowed_accounts: HashSet::new(),
            allowed_routing_groups: HashSet::new(),
            allowed_models: HashSet::new(),
            list_modes: KeyListModes::default(),
            key_id: None,
            key_name: None,
            usage_limit: None,
            max_concurrent: None,
            account_id: None,
            require_account: false,
        }
    }

    pub fn for_test_provider(&self, provider: &str) -> Option<Self> {
        if !self.allows_provider(provider) {
            return None;
        }
        let mut scope = Self::provider_only(provider);
        scope.allowed_accounts = self.allowed_accounts.clone();
        scope.allowed_routing_groups = self.allowed_routing_groups.clone();
        scope.allowed_models = self.allowed_models.clone();
        scope.list_modes = KeyListModes {
            providers: ListMode::Allow,
            ..self.list_modes
        };
        scope.key_id = self.key_id.clone();
        scope.key_name = self.key_name.clone();
        scope.usage_limit = self.usage_limit.clone();
        scope.max_concurrent = self.max_concurrent;
        Some(scope)
    }

    pub fn restrict_image_target(&self, provider: &str, account: &str) -> Option<Self> {
        if provider.trim().is_empty() || !self.allows_provider(provider) {
            return None;
        }
        if !account.is_empty() && !self.allows_account(account) {
            return None;
        }
        let mut scope = self.clone();
        scope.allowed_providers = HashSet::from([normalize_one(provider)]);
        scope.list_modes.providers = ListMode::Allow;
        scope.require_account = true;
        if !account.is_empty() {
            if scope.account_id.as_deref().is_some_and(|id| id != account) {
                return None;
            }
            scope.account_id = Some(account.to_string());
        }
        Some(scope)
    }

    pub fn requires_account(&self) -> bool {
        self.require_account
    }

    pub fn account_id(&self) -> Option<&str> {
        self.account_id.as_deref()
    }

    /// 是否限制提供商（界面上「有没有勾」的判据，也用于日志措辞）
    pub fn restricts_providers(&self) -> bool {
        !self.allowed_providers.is_empty()
    }

    /// 是否限制指定账号
    pub fn restricts_accounts(&self) -> bool {
        !self.allowed_accounts.is_empty() || self.account_id.is_some()
    }

    /// 是否直接绑定了路由组
    pub fn restricts_routing_groups(&self) -> bool {
        !self.allowed_routing_groups.is_empty()
    }

    /// 是否限制模型
    pub fn restricts_models(&self) -> bool {
        !self.allowed_models.is_empty()
    }

    /// 是否限制模型入口（模型白名单或绑定路由组任一非空）
    pub fn restricts_model_entries(&self) -> bool {
        self.restricts_models() || self.restricts_routing_groups()
    }

    /// 是否设置了用量限制
    pub fn restricts_usage(&self) -> bool {
        self.usage_limit.as_ref().is_some_and(KeyUsageLimit::is_active)
    }

    /// 是否设置了并发上限
    pub fn restricts_concurrency(&self) -> bool {
        self.max_concurrent.is_some_and(|v| v > 0)
    }

    /// 是否为受限 Key（任一维度受限，均不允许用于无管理员会话的管理面访问）
    pub fn is_restricted(&self) -> bool {
        self.restricts_providers()
            || self.restricts_accounts()
            || self.restricts_routing_groups()
            || self.restricts_models()
            || self.restricts_usage()
            || self.restricts_concurrency()
    }

    pub fn key_id(&self) -> Option<&str> {
        self.key_id.as_deref()
    }

    pub fn key_name(&self) -> Option<&str> {
        self.key_name.as_deref()
    }

    pub fn usage_limit(&self) -> Option<&KeyUsageLimit> {
        self.usage_limit.as_ref().filter(|limit| limit.is_active())
    }

    pub fn max_concurrent(&self) -> Option<u32> {
        self.max_concurrent.filter(|v| *v > 0)
    }

    /// 允许请求普通模型 `model`（**对外模型名**，含映射 alias）？
    ///
    /// - 模型名单为空时：仅当路由组处于白名单模式且非空时拒绝普通模型，其余均放行；
    /// - 模型名单非空时：白名单模式仅放行命中项，黑名单模式排除命中项。
    pub fn allows_model(&self, model: &str) -> bool {
        if self.allowed_models.is_empty() {
            return self.allowed_routing_groups.is_empty() || self.list_modes.routing_groups.is_deny();
        }
        let matched = self.allowed_models.contains(&normalize_one(model));
        match self.list_modes.models {
            ListMode::Allow => matched,
            ListMode::Deny => !matched,
        }
    }

    /// 等价模型名集合校验（用于供应商后缀/旧前缀双向兼容）：
    /// - 白名单模式：命中任一等价名即放行；
    /// - 黑名单模式：命中任一等价名即拦截。
    pub fn allows_model_equivalents(&self, candidates: &[&str]) -> bool {
        if self.allowed_models.is_empty() {
            return self.allowed_routing_groups.is_empty() || self.list_modes.routing_groups.is_deny();
        }
        let matched = candidates
            .iter()
            .filter(|name| !name.trim().is_empty())
            .any(|name| self.allowed_models.contains(&normalize_one(name)));
        match self.list_modes.models {
            ListMode::Allow => matched,
            ListMode::Deny => !matched,
        }
    }

    /// 按请求模型名判定模型名单权限：
    /// - 命中「供应商后缀/旧前缀」格式时，按等价名集合校验（含短名本身）；
    /// - 否则按普通模型名校验。
    pub fn allows_requested_model(&self, model: &str) -> bool {
        if let Some((target_provider, inner_model)) =
            crate::server::core::providers::catalog::split_provider_prefixed_model(model)
        {
            let equivalents = provider_model_equivalents(model, &target_provider, &inner_model);
            let refs: Vec<&str> = equivalents.iter().map(String::as_str).collect();
            self.allows_model_equivalents(&refs)
        } else {
            self.allows_model(model)
        }
    }

    /// 允许在「模型测试」里测试指定 `(provider, model)`？
    ///
    /// - 先按普通模型权限判定（`allows_model` 放行则直接通过）；
    /// - 否则，若该 Key 明确放行了某个自定义路由组（路由组白名单命中该组 ID，
    ///   或模型白名单命中该组对外模型名且未被路由组黑名单排除），且该 `(provider, model)`
    ///   属于该路由组中已纳入（`included == true`）的成员模型，同样放行；
    /// - 仅配置了模型黑名单而未配置路由组白名单时，不会借由无关路由组绕过模型黑名单。
    pub fn allows_test_model_with_profiles(
        &self,
        provider: &str,
        model: &str,
        profiles: &crate::server::config::RoutingProfiles,
    ) -> bool {
        if self.allows_model(model) {
            return true;
        }
        let target_provider = provider.trim();
        let target_model = model.trim();
        if target_provider.is_empty() || target_model.is_empty() {
            return false;
        }
        profiles.groups.values().any(|group| {
            let group_explicitly_allowed = match self.list_modes.routing_groups {
                ListMode::Allow if !self.allowed_routing_groups.is_empty() => {
                    self.allowed_routing_groups.contains(group.id.trim())
                        || (!self.allowed_models.is_empty()
                            && !self.list_modes.models.is_deny()
                            && self.allowed_models.contains(&normalize_one(&group.model)))
                }
                _ => {
                    !self.allowed_models.is_empty()
                        && !self.list_modes.models.is_deny()
                        && self.allows_routing_group(&group.id, &group.model)
                }
            };
            group_explicitly_allowed
                && group.members.iter().any(|member| {
                    member.included
                        && member.provider.trim().eq_ignore_ascii_case(target_provider)
                        && member.model.trim().eq_ignore_ascii_case(target_model)
                })
        })
    }

    /// 允许在「模型测试」里测试指定 `(provider, model)`（使用当前运行时路由配置）？
    pub fn allows_test_model(&self, provider: &str, model: &str) -> bool {
        let profiles = crate::server::config::routing_profiles();
        self.allows_test_model_with_profiles(provider, model, &profiles)
    }

    /// 允许通过路由组入口调用？
    ///
    /// - 路由组名单与模型名单均为空时放行全部；
    /// - 路由组为黑名单模式时，命中路由组黑名单直接拒绝，否则继续检查模型名单；
    /// - 路由组为白名单模式且非空时，命中路由组白名单放行，或命中模型白名单（白名单模式）放行；
    /// - 路由组名单为空时，按模型名单的黑白名单规则判定其对外模型名。
    pub fn allows_routing_group(&self, group_id: &str, group_model: &str) -> bool {
        if self.allowed_models.is_empty() && self.allowed_routing_groups.is_empty() {
            return true;
        }
        let gid = group_id.trim();
        let gmodel = normalize_one(group_model);
        if !self.allowed_routing_groups.is_empty() {
            let group_hit = !gid.is_empty() && self.allowed_routing_groups.contains(gid);
            match self.list_modes.routing_groups {
                ListMode::Deny => {
                    if group_hit {
                        return false;
                    }
                    if self.allowed_models.is_empty() {
                        return true;
                    }
                    let model_hit = !gmodel.is_empty() && self.allowed_models.contains(&gmodel);
                    return match self.list_modes.models {
                        ListMode::Allow => model_hit,
                        ListMode::Deny => !model_hit,
                    };
                }
                ListMode::Allow => {
                    if group_hit {
                        return true;
                    }
                    if !self.allowed_models.is_empty() && !self.list_modes.models.is_deny() {
                        return !gmodel.is_empty() && self.allowed_models.contains(&gmodel);
                    }
                    return false;
                }
            }
        }
        let model_hit = !gmodel.is_empty() && self.allowed_models.contains(&gmodel);
        match self.list_modes.models {
            ListMode::Allow => model_hit,
            ListMode::Deny => !model_hit,
        }
    }

    /// 允许路由到 `provider`（provider id）？
    pub fn allows_provider(&self, provider: &str) -> bool {
        if self.allowed_providers.is_empty() {
            return true;
        }
        let matched = self.allowed_providers.contains(&normalize_one(provider));
        match self.list_modes.providers {
            ListMode::Allow => matched,
            ListMode::Deny => !matched,
        }
    }

    /// 允许使用指定账号？
    pub fn allows_account(&self, account_id: &str) -> bool {
        let id = account_id.trim();
        if id.is_empty() {
            if self.account_id.is_some() {
                return false;
            }
            return self.allowed_accounts.is_empty() || self.list_modes.accounts.is_deny();
        }
        if self.account_id.as_deref().is_some_and(|pinned| pinned != id) {
            return false;
        }
        if self.allowed_accounts.is_empty() {
            return true;
        }
        let matched = self.allowed_accounts.contains(id);
        match self.list_modes.accounts {
            ListMode::Allow => matched,
            ListMode::Deny => !matched,
        }
    }

    /// 允许的指定账号 ID 集合（排序副本；空或黑名单模式 = 空表）
    pub fn allowed_account_ids(&self) -> Vec<String> {
        if self.list_modes.accounts.is_deny() {
            Vec::new()
        } else {
            sorted(&self.allowed_accounts)
        }
    }

    /// 白名单里的 provider id（小写、排序；未限制或黑名单模式 = 空表）。
    ///
    /// 目前唯一的消费方是模型测试的**直达选路**（`provider_loop` 的
    /// `ignore_model_gate`）：测试把家钉在白名单里，候选链直接取它 ——
    /// 被测的模型可能还没启用（先测通、再决定启不启用），按模型路由的
    /// 启停门禁不适用于这一跳。
    pub fn allowed_provider_ids(&self) -> Vec<String> {
        if self.list_modes.providers.is_deny() {
            Vec::new()
        } else {
            sorted(&self.allowed_providers)
        }
    }

    pub(crate) fn cache_identity(&self) -> String {
        serde_json::json!({
            "providers": sorted(&self.allowed_providers),
            "providerMode": self.list_modes.providers.as_str(),
            "accounts": sorted(&self.allowed_accounts),
            "accountMode": self.list_modes.accounts.as_str(),
            "routingGroups": sorted(&self.allowed_routing_groups),
            "routingGroupMode": self.list_modes.routing_groups.as_str(),
            "models": sorted(&self.allowed_models),
            "modelMode": self.list_modes.models.as_str(),
            "account": self.account_id,
            "requireAccount": self.require_account,
        })
        .to_string()
    }

    /// 访问范围的可读摘要（日志与错误文案用；空 = `不限制`）
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.restricts_providers() {
            let verb = if self.list_modes.providers.is_deny() { "排除提供商" } else { "提供商" };
            parts.push(format!("{verb} {}", sorted(&self.allowed_providers).join("、")));
        }
        if !self.allowed_accounts.is_empty() {
            let verb = if self.list_modes.accounts.is_deny() { "排除账号" } else { "指定账号" };
            parts.push(format!("{verb} {} 个", self.allowed_accounts.len()));
        }
        if self.restricts_routing_groups() {
            let verb = if self.list_modes.routing_groups.is_deny() { "排除路由组" } else { "路由组" };
            parts.push(format!("{verb} {} 个", self.allowed_routing_groups.len()));
        }
        if self.restricts_models() {
            let verb = if self.list_modes.models.is_deny() { "排除模型" } else { "模型" };
            parts.push(format!("{verb} {} 个", self.allowed_models.len()));
        }
        if parts.is_empty() {
            "提供商 不限制；模型 不限制".to_string()
        } else {
            parts.join("；")
        }
    }
}

/// 一组白名单归一成小写集合（去空白、去空项）
fn normalize(list: &[String]) -> HashSet<String> {
    list.iter()
        .map(|item| normalize_one(item))
        .filter(|item| !item.is_empty())
        .collect()
}

/// 一组精确 ID 白名单归一（去首尾空白、去空项，保留大小写）
fn normalize_exact(list: &[String]) -> HashSet<String> {
    list.iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

/// 单个名字归一：去首尾空白 + 转小写
fn normalize_one(value: &str) -> String {
    value.trim().to_lowercase()
}

/// 集合排序后的副本（日志文案要稳定，HashSet 的迭代顺序每次都不同）
fn sorted(set: &HashSet<String>) -> Vec<String> {
    let mut out: Vec<String> = set.iter().cloned().collect();
    out.sort();
    out
}

/// 把命中的 Key 记录放进请求扩展（**只有鉴权中间件调它**）。
///
/// 不覆盖已有值：中间件只跑一次，但将来若有人再挂一层鉴权中间件，
/// 「第一个命中的 Key 说了算」比「最后写的覆盖前面的」更容易解释。
pub fn attach(request: &mut Request, scope: KeyScope) {
    if request.extensions().get::<KeyScope>().is_none() {
        request.extensions_mut().insert(scope);
    }
}

/// 白名单判定；`None` = 不限制。调用方必须独立完成鉴权。
pub fn allows_model(scope: Option<&KeyScope>, model: &str) -> bool {
    scope.map_or(true, |scope| scope.allows_model(model))
}

/// 等价模型名集合校验（用于供应商后缀/旧前缀双向兼容）
pub fn allows_model_equivalents(scope: Option<&KeyScope>, candidates: &[&str]) -> bool {
    scope.map_or(true, |scope| scope.allows_model_equivalents(candidates))
}

/// 生成「供应商定向模型名」的等价候选集合（包含短名、provider id、显示名与 Hermes 无空格形态）。
pub(crate) fn provider_model_equivalents_with_label(
    model: &str,
    provider: &str,
    label: &str,
    inner_model: &str,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(8);
    let mut push = |candidate: String| {
        let trimmed = candidate.trim();
        if !trimmed.is_empty()
            && !out.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
        }
    };
    push(model.to_string());
    let inner = inner_model.trim();
    if !inner.is_empty() {
        push(inner.to_string());
        let prov = provider.trim();
        if !prov.is_empty() {
            push(format!("{inner}/{prov}"));
            push(format!("{prov}/{inner}"));
        }
        let suffix = label.trim();
        if !suffix.is_empty() {
            push(format!("{inner}/{suffix}"));
            push(format!("{suffix}/{inner}"));
            let hermes = crate::server::core::hermes_models::collapse_whitespace_hyphen(suffix);
            if !hermes.is_empty() {
                push(format!("{hermes}/{inner}"));
                push(format!("{inner}/{hermes}"));
            }
        }
    }
    out
}

/// 生成「供应商定向模型名」的等价候选集合，供请求校验与 `/v1/models` 过滤共同复用。
pub fn provider_model_equivalents(model: &str, provider: &str, inner_model: &str) -> Vec<String> {
    let label = crate::server::core::providers::label_of(provider);
    provider_model_equivalents_with_label(model, provider, &label, inner_model)
}

/// 按请求模型名判定模型名单权限（兼容供应商后缀/旧前缀与短名等价）；`None` = 不限制。
pub fn allows_requested_model(scope: Option<&KeyScope>, model: &str) -> bool {
    scope.map_or(true, |scope| scope.allows_requested_model(model))
}

/// 同上，提供商维度
pub fn allows_provider(scope: Option<&KeyScope>, provider: &str) -> bool {
    scope.map_or(true, |scope| scope.allows_provider(provider))
}

/// 同上，指定账号维度
pub fn allows_account(scope: Option<&KeyScope>, account_id: &str) -> bool {
    scope.map_or(true, |scope| scope.allows_account(account_id))
}

/// 同上，路由组维度（支持按组 ID 直接绑定，或按其对外模型名兼容命中）
pub fn allows_routing_group(scope: Option<&KeyScope>, group_id: &str, group_model: &str) -> bool {
    scope.map_or(true, |scope| scope.allows_routing_group(group_id, group_model))
}

/// 按请求名判定入口权限：若名字命中对话路由组则走路由组权限，否则走普通模型权限。
pub fn allows_model_or_group(scope: Option<&KeyScope>, model: &str) -> bool {
    let Some(scope) = scope else {
        return true;
    };
    if let Some(group) = crate::server::config::routing_profiles().group_for_model(model) {
        scope.allows_routing_group(&group.id, &group.model)
    } else {
        scope.allows_model(model)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::server::config::{RoutingGroup, RoutingMember, RoutingProfiles};

    fn sample_profiles() -> RoutingProfiles {
        let group = RoutingGroup {
            id: "deepseek-v4.1-flash".to_string(),
            name: "DeepSeek Flash".to_string(),
            model: "ds-v4.1-flash".to_string(),
            description: String::new(),
            owned_by: None,
            matchers: Vec::new(),
            strategy: "priority".to_string(),
            sticky: "off".to_string(),
            priority: None,
            busy_policy: None,
            members: vec![
                RoutingMember {
                    id: "m1".to_string(),
                    provider: "marvis".to_string(),
                    model: "deepseek-v4.1-flash-official".to_string(),
                    included: true,
                    accounts: Vec::new(),
                    account_scope: None,
                    excluded_accounts: Vec::new(),
                    account_order_mode: None,
                },
                RoutingMember {
                    id: "m2".to_string(),
                    provider: "raccoon".to_string(),
                    model: "sn-deepseek-v4-1-flash-1214".to_string(),
                    included: true,
                    accounts: Vec::new(),
                    account_scope: None,
                    excluded_accounts: Vec::new(),
                    account_order_mode: None,
                },
                RoutingMember {
                    id: "m3".to_string(),
                    provider: "raccoon".to_string(),
                    model: "disabled-member-model".to_string(),
                    included: false,
                    accounts: Vec::new(),
                    account_scope: None,
                    excluded_accounts: Vec::new(),
                    account_order_mode: None,
                },
            ],
        };
        let mut groups = BTreeMap::new();
        groups.insert(group.id.clone(), group);
        RoutingProfiles { groups, ..Default::default() }
    }

    #[test]
    fn allows_test_model_permits_included_member_of_whitelisted_routing_group() {
        let profiles = sample_profiles();
        let scope = KeyScope::from_allowlists_full(
            &[],
            &[],
            &["deepseek-v4.1-flash".to_string()],
            &[],
        );
        // 普通模型直接调用仍被拒绝
        assert!(!scope.allows_model("sn-deepseek-v4-1-flash-1214"));
        // 路由组成员模型测试放行（大小写不敏感）
        assert!(scope.allows_test_model_with_profiles("raccoon", "sn-deepseek-v4-1-flash-1214", &profiles));
        assert!(scope.allows_test_model_with_profiles("RACCOON", "SN-DEEPSEEK-V4-1-FLASH-1214", &profiles));
        assert!(scope.allows_test_model_with_profiles("marvis", "deepseek-v4.1-flash-official", &profiles));
        // 未纳入（included=false）的成员、不匹配的 provider、无关模型均拒绝
        assert!(!scope.allows_test_model_with_profiles("raccoon", "disabled-member-model", &profiles));
        assert!(!scope.allows_test_model_with_profiles("marvis", "sn-deepseek-v4-1-flash-1214", &profiles));
        assert!(!scope.allows_test_model_with_profiles("raccoon", "unrelated-model", &profiles));
    }

    #[test]
    fn allows_test_model_permits_member_when_group_public_model_is_whitelisted() {
        let profiles = sample_profiles();
        let scope = KeyScope::from_allowlists_full(
            &[],
            &[],
            &[],
            &["ds-v4.1-flash".to_string()],
        );
        assert!(scope.allows_test_model_with_profiles("raccoon", "sn-deepseek-v4-1-flash-1214", &profiles));
        assert!(!scope.allows_test_model_with_profiles("raccoon", "unrelated-model", &profiles));
    }

    #[test]
    fn allows_test_model_does_not_bypass_model_denylist_without_group_whitelist() {
        let profiles = sample_profiles();
        let scope = KeyScope::from_lists_with_modes(
            &[],
            &[],
            &[],
            &["sn-deepseek-v4-1-flash-1214".to_string()],
            KeyListModes {
                models: ListMode::Deny,
                ..KeyListModes::default()
            },
        );
        assert!(!scope.allows_test_model_with_profiles("raccoon", "sn-deepseek-v4-1-flash-1214", &profiles));
        assert!(scope.allows_test_model_with_profiles("marvis", "deepseek-v4.1-flash-official", &profiles));
    }

    #[test]
    fn allows_test_model_respects_routing_group_denylist_with_model_whitelist() {
        let profiles = sample_profiles();
        let scope = KeyScope::from_lists_with_modes(
            &[],
            &[],
            &["deepseek-v4.1-flash".to_string()],
            &["ds-v4.1-flash".to_string()],
            KeyListModes {
                routing_groups: ListMode::Deny,
                models: ListMode::Allow,
                ..KeyListModes::default()
            },
        );
        assert!(!scope.allows_test_model_with_profiles("raccoon", "sn-deepseek-v4-1-flash-1214", &profiles));
    }

    #[test]
    fn allows_model_equivalents_supports_bidirectional_allow_and_deny() {
        let allow_legacy = KeyScope::from_lists_with_modes(
            &[],
            &[],
            &[],
            &["小浣熊/glm-4.6".to_string()],
            KeyListModes {
                models: ListMode::Allow,
                ..KeyListModes::default()
            },
        );
        assert!(allow_legacy.allows_model_equivalents(&["glm-4.6/小浣熊", "小浣熊/glm-4.6"]));
        assert!(!allow_legacy.allows_model_equivalents(&["glm-4.6/其他", "其他/glm-4.6"]));

        let deny_legacy = KeyScope::from_lists_with_modes(
            &[],
            &[],
            &[],
            &["小浣熊/glm-4.6".to_string()],
            KeyListModes {
                models: ListMode::Deny,
                ..KeyListModes::default()
            },
        );
        assert!(!deny_legacy.allows_model_equivalents(&["glm-4.6/小浣熊", "小浣熊/glm-4.6"]));
        assert!(deny_legacy.allows_model_equivalents(&["glm-4.6/其他", "其他/glm-4.6"]));
    }

    #[test]
    fn provider_model_equivalents_covers_short_name_and_hermes_forms() {
        let eq = provider_model_equivalents_with_label(
            "sn-deepseek-v4-1-flash-1214/WorkBuddy 国内版",
            "workbuddy",
            "WorkBuddy 国内版",
            "sn-deepseek-v4-1-flash-1214",
        );
        for expected in [
            "sn-deepseek-v4-1-flash-1214/WorkBuddy 国内版",
            "sn-deepseek-v4-1-flash-1214",
            "sn-deepseek-v4-1-flash-1214/workbuddy",
            "workbuddy/sn-deepseek-v4-1-flash-1214",
            "WorkBuddy 国内版/sn-deepseek-v4-1-flash-1214",
            "WorkBuddy-国内版/sn-deepseek-v4-1-flash-1214",
            "sn-deepseek-v4-1-flash-1214/WorkBuddy-国内版",
        ] {
            assert!(
                eq.iter().any(|item| item.eq_ignore_ascii_case(expected)),
                "missing equivalent {expected:?} in {eq:?}"
            );
        }
        assert_eq!(eq.len(), 7, "unexpected duplicates: {eq:?}");
    }

    #[test]
    fn requested_model_scope_matrix_matches_short_and_directed_names() {
        let check = |scope: &KeyScope, requested: &str, split: Option<(&str, &str, &str)>| {
            if let Some((provider, label, inner)) = split {
                let eq = provider_model_equivalents_with_label(requested, provider, label, inner);
                let refs: Vec<&str> = eq.iter().map(String::as_str).collect();
                scope.allows_model_equivalents(&refs)
            } else {
                scope.allows_model(requested)
            }
        };
        let short = "sn-deepseek-v4-1-flash-1214";
        let suffixed = "sn-deepseek-v4-1-flash-1214/小浣熊";
        let prefixed = "小浣熊/sn-deepseek-v4-1-flash-1214";
        let by_id = "sn-deepseek-v4-1-flash-1214/raccoon";
        let other = "sn-deepseek-v4-1-flash-1214/其他";

        let allow_short = KeyScope::from_lists_with_modes(
            &[], &[], &[], &[short.to_string()],
            KeyListModes { models: ListMode::Allow, ..KeyListModes::default() },
        );
        assert!(check(&allow_short, suffixed, Some(("raccoon", "小浣熊", short))));
        assert!(check(&allow_short, prefixed, Some(("raccoon", "小浣熊", short))));
        assert!(check(&allow_short, by_id, Some(("raccoon", "小浣熊", short))));
        assert!(check(&allow_short, short, None));

        let allow_directed = KeyScope::from_lists_with_modes(
            &[], &[], &[], &[suffixed.to_string()],
            KeyListModes { models: ListMode::Allow, ..KeyListModes::default() },
        );
        assert!(check(&allow_directed, suffixed, Some(("raccoon", "小浣熊", short))));
        assert!(check(&allow_directed, prefixed, Some(("raccoon", "小浣熊", short))));
        assert!(check(&allow_directed, by_id, Some(("raccoon", "小浣熊", short))));
        assert!(!check(&allow_directed, short, None));
        assert!(!check(&allow_directed, other, Some(("other", "其他", short))));

        let deny_short = KeyScope::from_lists_with_modes(
            &[], &[], &[], &[short.to_string()],
            KeyListModes { models: ListMode::Deny, ..KeyListModes::default() },
        );
        assert!(!check(&deny_short, suffixed, Some(("raccoon", "小浣熊", short))));

        let deny_directed = KeyScope::from_lists_with_modes(
            &[], &[], &[], &[suffixed.to_string()],
            KeyListModes { models: ListMode::Deny, ..KeyListModes::default() },
        );
        assert!(!check(&deny_directed, suffixed, Some(("raccoon", "小浣熊", short))));
        assert!(check(&deny_directed, short, None));
        assert!(check(&deny_directed, other, Some(("other", "其他", short))));
    }
}
