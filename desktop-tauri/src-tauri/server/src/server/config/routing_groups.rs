//! 自定义对话路由组。组是独立入口，成员直指提供商的模型，不借用模型映射。

use std::collections::{BTreeMap, HashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use super::{RoutingProfile, RoutingSettings};

pub const MAX_GROUPS: usize = 500;
pub const MAX_MEMBERS: usize = 256;
pub const MAX_MODEL_MATCHERS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelMatchMode { Exact, Prefix, Suffix, Contains }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelMatcher {
    pub mode: ModelMatchMode,
    pub pattern: String,
}

impl ModelMatcher {
    pub fn score(&self, model: &str) -> Option<(u8, usize, u8)> {
        let pattern = self.pattern.to_ascii_lowercase();
        let model = model.trim().to_ascii_lowercase();
        let (matched, kind) = match self.mode {
            ModelMatchMode::Exact => (model == pattern, 4),
            ModelMatchMode::Prefix => (model.starts_with(&pattern), 3),
            ModelMatchMode::Suffix => (model.ends_with(&pattern), 2),
            ModelMatchMode::Contains => (model.contains(&pattern), 1),
        };
        (matched && !pattern.is_empty()).then_some((u8::from(self.mode == ModelMatchMode::Exact), pattern.chars().count(), kind))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberAccountScope { All, Selected }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingMember {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub included: bool,
    pub accounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_scope: Option<MemberAccountScope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_accounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_order_mode: Option<super::AccountOrderMode>,
}

impl RoutingMember {
    pub fn account_scope(&self) -> MemberAccountScope {
        self.account_scope.unwrap_or(MemberAccountScope::Selected)
    }

    pub fn order_mode(&self) -> super::AccountOrderMode {
        self.account_order_mode.unwrap_or(super::AccountOrderMode::FollowGroup)
    }
}

/// 供应商来源：`sources` 非空时，从该 provider 的目录拉全量对话模型合成虚拟成员
/// （与手选 `members` 互斥，见 `validate` 的「至少一个来源」校验）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSource {
    pub provider: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingGroup {
    pub id: String,
    pub name: String,
    pub model: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matchers: Vec<ModelMatcher>,
    pub strategy: String,
    pub sticky: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// 合并供应商来源：非空时与 `members` 互斥，投影时展开成虚拟成员
    /// （各 provider 目录的全量对话模型，口径同 `core::routing_groups::choices`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ProviderSource>,
    pub members: Vec<RoutingMember>,
}

impl RoutingGroup {
    pub fn exact_aliases(&self) -> impl Iterator<Item = &str> {
        self.matchers
            .iter()
            .filter(|matcher| matcher.mode == ModelMatchMode::Exact)
            .map(|matcher| matcher.pattern.as_str())
    }

    pub fn settings(&self, mut base: RoutingSettings) -> RoutingSettings {
        base.strategy = super::RouteStrategy::from_id(&self.strategy);
        base.sticky = super::StickyMode::from_id(&self.sticky);
        if let Some(priority) = &self.priority {
            base.priority = super::RoutingPriority::from_id(priority);
        }
        base
    }

    pub fn profile(&self) -> RoutingProfile {
        let mut providers = Vec::new();
        for source in &self.sources {
            if !providers.contains(&source.provider) { providers.push(source.provider.clone()); }
        }
        for member in self.members.iter().filter(|member| member.included) {
            if !providers.contains(&member.provider) { providers.push(member.provider.clone()); }
        }
        RoutingProfile { provider_scope: Some(super::RoutingProviderScope::Selected), providers,
            strategy: Some(self.strategy.clone()), sticky: Some(self.sticky.clone()),
            priority: self.priority.clone(), ..Default::default() }
    }
}

pub fn revision(group: Option<&RoutingGroup>) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(&group).unwrap_or_default()))
}

pub fn validate(group: &RoutingGroup) -> Result<(), String> {
    fn identifier(value: &str) -> bool {
        !value.is_empty() && value.len() <= 128 && value.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
    }
    if !identifier(&group.id) || group.members.iter().any(|member| !identifier(&member.id)) {
        return Err("路由组或成员标识无效".into());
    }
    if group.name.trim().is_empty() || group.name.chars().count() > 64 || group.name.chars().any(char::is_control)
        || group.description.chars().count() > 500 {
        return Err("组名不能为空或超过 64 个字符，说明不能超过 500 个字符".into());
    }
    if group.model.is_empty() || super::normalize_routing_model(&group.model)? != group.model {
        return Err("对外模型 ID 不能为空，请去掉首尾空格并使用小写英文字母".into());
    }
    if let Some(owned_by) = group.owned_by.as_deref() {
        let trimmed = owned_by.trim();
        if trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {
            return Err("归属厂商不能超过 64 个字符或包含控制字符".into());
        }
    }
    if group.matchers.len() > MAX_MODEL_MATCHERS {
        return Err(format!("一个路由组最多允许 {MAX_MODEL_MATCHERS} 条模型匹配规则"));
    }
    let mut matchers = HashSet::new();
    for matcher in &group.matchers {
        if matcher.pattern.is_empty() || super::normalize_routing_model(&matcher.pattern)? != matcher.pattern {
            return Err("匹配文本不能为空，请去掉首尾空格并使用小写英文字母".into());
        }
        if !matchers.insert((matcher.mode, &matcher.pattern)) {
            return Err("模型匹配规则重复，请删除重复项".into());
        }
    }
    super::validate_routing_profile(&group.profile())?;
    // ── sources 校验（合并供应商来源，与 members 互斥）──
    // provider 标识合法性：非空、≤128、ASCII 字母数字与 -_.（同成员 provider 口径）
    let mut src_seen = HashSet::new();
    for source in &group.sources {
        let provider = &source.provider;
        if provider.is_empty() || provider.len() > 128 || provider.trim() != provider
            || provider.bytes().any(|ch| !(ch.is_ascii_alphanumeric() || b"-_.".contains(&ch)))
            || !src_seen.insert(provider.as_str()) {
            return Err("供应商来源标识无效或重复".into());
        }
    }
    // sources 与 members 互斥（同存报错）。两者**可以都空**：纯模型别名组
    // （只靠 `matchers` 做模型定向、没有来源）是既有合法形态，不要求至少一个来源。
    if !group.sources.is_empty() && !group.members.is_empty() {
        return Err("供应商来源（sources）与手选成员（members）互斥，请只填一类".into());
    }
    // 手选成员（members）非空时，原样校验（向后兼容，不要求 sources）。
    if !group.members.is_empty() {
        // 手选成员（members）非空时走原有校验；纯 sources 组（members 空）跳过成员循环，
    // 投影时按各 provider 目录全量对话模型展开虚拟成员（core::routing_groups::sources_to_virtual_members）。
    if group.members.len() > MAX_MEMBERS { return Err(format!("一个路由组最多允许 {MAX_MEMBERS} 个成员")); }
        let mut ids = HashSet::new();
        let mut pairs = HashSet::new();
        let mut count = 0;
        for member in &group.members {
            if !ids.insert(&member.id) || !pairs.insert((&member.provider, member.model.to_ascii_lowercase())) {
                return Err("同一提供商的同一模型不能重复加入，成员标识也不能重复".into());
            }
            if member.provider.is_empty() || member.provider.len() > 256 || member.provider.trim() != member.provider
                || member.provider.chars().any(char::is_control) || member.model.is_empty()
                || member.model.trim() != member.model || super::normalize_routing_model(&member.model).is_err() {
                return Err("成员的提供商或模型 ID 无效".into());
            }
            let unique: HashSet<_> = member.accounts.iter().collect();
            if unique.len() != member.accounts.len() || member.accounts.iter().any(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control)) {
                return Err("成员的参与账号为空、重复或格式不正确".into());
            }
            let unique_excluded: HashSet<_> = member.excluded_accounts.iter().collect();
            if unique_excluded.len() != member.excluded_accounts.len()
                || member.excluded_accounts.iter().any(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control))
            {
                return Err("成员的排除账号为空、重复或格式不正确".into());
            }
            count += member.accounts.len() + member.excluded_accounts.len();
        }
        if count > super::routing_profiles::MAX_ROUTING_ACCOUNTS { return Err("路由组的账号候选数量过多".into()); }
    }
    Ok(())
}

pub(crate) fn from_value(value: Option<&Value>) -> BTreeMap<String, RoutingGroup> {
    value.and_then(Value::as_object).into_iter().flatten().take(MAX_GROUPS).filter_map(|(id, raw)| {
        let group: RoutingGroup = serde_json::from_value(raw.clone()).ok()?;
        (group.id == *id && validate(&group).is_ok()).then(|| (id.clone(), group))
    }).collect()
}

pub(crate) fn validate_matcher_conflicts(group: &RoutingGroup, groups: &BTreeMap<String, RoutingGroup>) -> Result<(), String> {
    for known in groups.values().filter(|known| known.id != group.id) {
        if known.matchers.iter().any(|matcher| matcher.mode == ModelMatchMode::Exact && matcher.pattern.eq_ignore_ascii_case(&group.model))
            || group.matchers.iter().any(|matcher| matcher.mode == ModelMatchMode::Exact && matcher.pattern.eq_ignore_ascii_case(&known.model)) {
            return Err("精确别名与其他路由组的对外模型 ID 冲突".into());
        }
        if group.matchers.iter().any(|matcher| known.matchers.iter().any(|other|
            matcher.mode == other.mode && matcher.pattern.eq_ignore_ascii_case(&other.pattern))) {
            return Err("相同的模型匹配规则已被其他路由组使用".into());
        }
    }
    Ok(())
}

pub fn save(id: &str, group: Option<RoutingGroup>, expected: &str) -> Result<(), String> {
    if let Some(group) = &group {
        validate(group)?;
        if group.id != id { return Err("路由组标识不一致".into()); }
    }
    super::try_update_raw_field(super::KEY_ROUTING_PROFILES, |raw| {
        let mut raw_map = serde_json::Map::new();
        raw_map.insert(super::KEY_ROUTING_PROFILES.into(), raw.clone());
        let mut profiles = (*super::routing_profiles::from_raw(&raw_map)).clone();
        let old = profiles.groups.get(id);
        if revision(old) != expected { return Err("路由配置已在其他位置修改，请刷新后重试；草稿未丢失".to_string()); }
        if let Some(group) = &group {
            validate_matcher_conflicts(group, &profiles.groups)?;
            if old.is_none() && profiles.groups.len() >= MAX_GROUPS { return Err("自定义路由组数量已达上限".into()); }
            if profiles.groups.values().any(|known| known.id != id && known.model.eq_ignore_ascii_case(&group.model))
                || profiles.models.contains_key(&group.model)
                || !crate::server::core::providers::catalog::providers_for_model(&group.model).is_empty()
                || crate::server::core::model_rules::shared().mappings.iter().any(|mapping| mapping.alias.eq_ignore_ascii_case(&group.model))
                || crate::server::core::custom_providers::list().iter().any(|provider| provider.get("mappings").and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.get("alias").and_then(Value::as_str).is_some_and(|alias| alias.eq_ignore_ascii_case(&group.model))))) {
                return Err("对外模型 ID 已被模型、映射或其他路由占用，请换一个名称".into());
            }
            for member in &group.members {
                if profiles.groups.values().any(|known| known.model.eq_ignore_ascii_case(&member.model)) || group.model.eq_ignore_ascii_case(&member.model) {
                    return Err("路由组不能包含自己或其他路由组".into());
                }
            }
            profiles.groups.insert(id.to_string(), group.clone());
        } else { profiles.groups.remove(id); }
        *raw = json!(profiles);
        Ok(())
    }, || "路由配置落盘失败，未应用本次修改".to_string())
}

#[cfg(test)]
mod model_match_tests {
    use super::*;

    fn group(matchers: Value) -> RoutingGroup {
        serde_json::from_value(json!({ "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto", "members": [], "matchers": matchers })).unwrap()
    }

    #[test]
    fn model_match_modes_respect_boundaries_and_case() {
        for (mode, yes, no) in [
            (ModelMatchMode::Exact, "DEEPSEEK-V4.1-FLASH", "deepseek-v4.1-flash-1017"),
            (ModelMatchMode::Prefix, "deepseek-v4.1-flash-1017", "vendor/deepseek-v4.1-flash"),
            (ModelMatchMode::Suffix, "vendor/deepseek-v4.1-flash", "deepseek-v4.1-flash-1017"),
            (ModelMatchMode::Contains, "vendor/deepseek-v4.1-flash-1017", "deepseek-v4.1-pro"),
        ] {
            let matcher = ModelMatcher { mode, pattern: "deepseek-v4.1-flash".into() };
            assert!(matcher.score(yes).is_some(), "{mode:?}");
            assert!(matcher.score(no).is_none(), "{mode:?}");
        }
    }

    #[test]
    fn model_match_rules_reject_empty_duplicate_and_oversized_values() {
        for matchers in [json!([{"mode":"contains","pattern":""}]),
            json!([{"mode":"exact","pattern":"x"},{"mode":"exact","pattern":"x"}]),
            json!([{"mode":"prefix","pattern":"deepseek\n"}]),
            json!([{"mode":"suffix","pattern":"x".repeat(257)}]),
            json!(vec![json!({"mode":"contains","pattern":"deepseek"}); MAX_MODEL_MATCHERS + 1])] {
            assert!(validate(&group(matchers)).is_err());
        }
        assert!(validate(&group(json!([{"mode":"contains","pattern":"deepseek-v4.1-flash"}]))).is_ok());
    }

    #[test]
    fn model_match_conflicts_do_not_silently_move_aliases_between_groups() {
        let known = group(json!([{"mode":"exact","pattern":"flash-alias"}]));
        let groups = BTreeMap::from([(known.id.clone(), known)]);
        let mut other = group(json!([{"mode":"exact","pattern":"flash-alias"}]));
        other.id = "other".into();
        other.model = "other-auto".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_err());
        other.matchers[0].pattern = "flash-auto".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_err());
        other.matchers.clear();
        other.model = "flash-alias".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_err());
        other.model = "other-auto".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_ok());
    }

    #[test]
    fn model_match_legacy_groups_keep_their_revision() {
        let mut raw = json!({ "id": "flash", "name": "Flash", "model": "flash-auto", "description": "",
            "strategy": "order", "sticky": "auto", "members": [] });
        let legacy: RoutingGroup = serde_json::from_value(raw.clone()).unwrap();
        assert!(legacy.matchers.is_empty());
        assert!(serde_json::to_value(&legacy).unwrap().get("matchers").is_none());
        let original_revision = revision(Some(&legacy));
        raw["matchers"] = json!([]);
        assert_eq!(revision(Some(&serde_json::from_value(raw).unwrap())), original_revision);
    }

    #[test]
    fn member_account_scope_and_excluded_accounts_roundtrip_and_validate() {
        let valid: RoutingGroup = serde_json::from_value(json!({
            "id": "flash",
            "name": "Flash",
            "model": "flash-auto",
            "strategy": "order",
            "sticky": "auto",
            "members": [{
                "id": "m1",
                "provider": "demo",
                "model": "demo-model",
                "included": true,
                "accounts": [],
                "accountScope": "all",
                "excludedAccounts": ["a1", "a2"]
            }]
        })).unwrap();
        assert_eq!(valid.members[0].account_scope(), MemberAccountScope::All);
        assert!(validate(&valid).is_ok());

        let dup_excluded: RoutingGroup = serde_json::from_value(json!({
            "id": "flash",
            "name": "Flash",
            "model": "flash-auto",
            "strategy": "order",
            "sticky": "auto",
            "members": [{
                "id": "m1",
                "provider": "demo",
                "model": "demo-model",
                "included": true,
                "accounts": [],
                "accountScope": "all",
                "excludedAccounts": ["a1", "a1"]
            }]
        })).unwrap();
        assert!(validate(&dup_excluded).is_err());

        let legacy: RoutingGroup = serde_json::from_value(json!({
            "id": "flash",
            "name": "Flash",
            "model": "flash-auto",
            "strategy": "order",
            "sticky": "auto",
            "members": [{
                "id": "m1",
                "provider": "demo",
                "model": "demo-model",
                "included": true,
                "accounts": ["a1"]
            }]
        })).unwrap();
        assert_eq!(legacy.members[0].account_scope(), MemberAccountScope::Selected);
        assert!(legacy.members[0].excluded_accounts.is_empty());
        assert!(validate(&legacy).is_ok());
    }

    // ── 合并供应商来源（sources）：与手选成员互斥 ──────────────────────
    // 判据：sources 非空 且 members 非空 → 报错；只填 sources（members 空）→ 过；
    // 只填 members（sources 空，旧行为）→ 过；两个都空 → 报错。

    #[test]
    fn sources_and_members_are_mutually_exclusive() {
        // 同时填 sources 与 members → 互斥报错
        let both: RoutingGroup = serde_json::from_value(json!({
            "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto",
            "sources": [{ "provider": "demo" }],
            "members": [{ "id": "m1", "provider": "demo", "model": "demo-model", "included": true, "accounts": ["a1"] }]
        })).unwrap();
        assert!(validate(&both).is_err(), "sources 与 members 同存必须报错");

        // 只填 sources（members 空）→ 通过
        let only_sources: RoutingGroup = serde_json::from_value(json!({
            "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto",
            "sources": [{ "provider": "demo" }],
            "members": []
        })).unwrap();
        assert!(validate(&only_sources).is_ok(), "只填 sources 应当通过");

        // 两个都空 → 合法（纯模型别名组：只靠 matchers 做模型定向、没有来源，
        // 是既有合法形态，不被来源校验误伤）
        let neither: RoutingGroup = serde_json::from_value(json!({
            "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto",
            "sources": [], "members": []
        })).unwrap();
        assert!(validate(&neither).is_ok(), "全空组合法（纯 matcher 定向组）");

        // 旧行为：只填 members（sources 缺省）→ 通过（向后兼容）
        let only_members: RoutingGroup = serde_json::from_value(json!({
            "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto",
            "members": [{ "id": "m1", "provider": "demo", "model": "demo-model", "included": true, "accounts": ["a1"] }]
        })).unwrap();
        assert!(validate(&only_members).is_ok(), "只填 members 的旧组应当继续通过");
        assert!(only_members.sources.is_empty(), "缺省 sources 应为空");

        // sources 里 provider 标识重复 → 报错
        let dup_src: RoutingGroup = serde_json::from_value(json!({
            "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto",
            "sources": [{ "provider": "demo" }, { "provider": "demo" }],
            "members": []
        })).unwrap();
        assert!(validate(&dup_src).is_err(), "同一 provider 重复出现在 sources 里必须报错");
    }
}
