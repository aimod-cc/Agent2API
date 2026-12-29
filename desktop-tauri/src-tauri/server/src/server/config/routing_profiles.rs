//! 按模型独立的路由参与范围与顺序；不改写账号库的全局优先级。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{CONFIG, RuntimeConfig};

pub const KEY_ROUTING_PROFILES: &str = "routingProfiles";
pub const MAX_ROUTING_MODELS: usize = 500;
pub const MAX_ROUTING_PROVIDERS: usize = 256;
pub const MAX_ROUTING_ACCOUNTS: usize = 10_000;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RoutingProviderScope { All, Selected }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_scope: Option<RoutingProviderScope>,
    pub providers: Vec<String>,
    #[serde(default)]
    pub disabled_providers: Vec<String>,
    #[serde(default)]
    pub account_order: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub account_order_mode: BTreeMap<String, super::AccountOrderMode>,
    #[serde(default)]
    pub excluded_accounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticky: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_policy: Option<String>,
}

impl RoutingProfile {
    pub fn scope(&self) -> RoutingProviderScope {
        // 旧名单无法区分主动移除和后来新增，缺少范围标记时保留原有限制。
        self.provider_scope.unwrap_or(RoutingProviderScope::Selected)
    }

    pub fn includes_provider(&self, provider: &str) -> bool {
        (self.scope() == RoutingProviderScope::All || self.providers.iter().any(|id| id == provider))
            && !self.disabled_providers.iter().any(|id| id == provider)
    }

    pub fn order_mode_for(&self, provider: &str) -> super::AccountOrderMode {
        if let Some(mode) = self.account_order_mode.get(provider) {
            return *mode;
        }
        if self.account_order.contains_key(provider) {
            super::AccountOrderMode::Manual
        } else {
            super::AccountOrderMode::FollowGroup
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingProfiles {
    #[serde(default)]
    pub global: Option<RoutingProfile>,
    #[serde(default)]
    pub models: BTreeMap<String, RoutingProfile>,
    #[serde(default)]
    pub groups: BTreeMap<String, super::RoutingGroup>,
}

impl RoutingProfiles {
    pub fn group_for_id(&self, model: &str) -> Option<&super::RoutingGroup> {
        self.groups.values().find(|group| group.model.eq_ignore_ascii_case(model.trim()))
    }

    pub fn group_for_exact_model(&self, model: &str) -> Option<&super::RoutingGroup> {
        let model = model.trim();
        self.group_for_id(model).or_else(|| {
            self.groups.values().find(|group| {
                group.exact_aliases().any(|alias| alias.eq_ignore_ascii_case(model))
            })
        })
    }

    pub fn group_for_model(&self, model: &str) -> Option<&super::RoutingGroup> {
        if let Some(group) = self.group_for_id(model) { return Some(group); }
        // 精确别名优先，其余取更长的匹配文本；同长度按前缀、后缀、包含排序。
        // 分数仍相同时按 BTreeMap 的组 ID 顺序，避免刷新配置后路由随机变化。
        let mut best = None;
        for group in self.groups.values() {
            if let Some(score) = group.matchers.iter().filter_map(|matcher| matcher.score(model)).max() {
                if best.as_ref().is_none_or(|(_, previous)| score > *previous) {
                    best = Some((group, score));
                }
            }
        }
        best.map(|(group, _)| group)
    }
    pub fn model_profile(&self, model: &str) -> Option<&RoutingProfile> {
        self.models.get(&model.trim().to_ascii_lowercase())
    }

    pub fn effective(&self, model: &str) -> Option<&RoutingProfile> {
        self.model_profile(model).or(self.global.as_ref())
    }

    pub fn settings_for(&self, model: &str, settings: super::RoutingSettings) -> super::RoutingSettings {
        let settings = self.settings_without_group(model, settings);
        if let Some(group) = self.group_for_model(model) { return group.settings(settings); }
        settings
    }

    pub(crate) fn settings_without_group(&self, model: &str, mut settings: super::RoutingSettings) -> super::RoutingSettings {
        for profile in [self.global.as_ref(), self.model_profile(model)].into_iter().flatten() {
            if let Some(strategy) = &profile.strategy { settings.strategy = super::RouteStrategy::from_id(strategy); }
            if let Some(sticky) = &profile.sticky { settings.sticky = super::StickyMode::from_id(sticky); }
            if let Some(priority) = &profile.priority { settings.priority = super::RoutingPriority::from_id(priority); }
            if let Some(busy_policy) = &profile.busy_policy { settings.busy_policy = super::RoutingBusyPolicy::from_id(busy_policy); }
        }
        settings
    }

    pub fn scope<'a>(&self, model: &'a str) -> &'a str {
        if self.model_profile(model).is_some() { model } else { "" }
    }
}

pub(crate) fn from_raw(raw: &Map<String, Value>) -> Arc<RoutingProfiles> {
    let mut profiles = RoutingProfiles::default();
    let Some(object) = raw.get(KEY_ROUTING_PROFILES).and_then(Value::as_object) else {
        return Arc::new(profiles);
    };
    profiles.global = object.get("global")
        .and_then(|value| serde_json::from_value::<RoutingProfile>(value.clone()).ok())
        .filter(|profile| validate_shape(profile).is_ok());
    if let Some(models) = object.get("models").and_then(Value::as_object) {
        for (model, value) in models.iter().take(MAX_ROUTING_MODELS) {
            let Ok(model) = normalize_model(model) else { continue };
            if model.is_empty() { continue; }
            if let Ok(profile) = serde_json::from_value::<RoutingProfile>(value.clone()) {
                if validate_shape(&profile).is_ok() {
                    profiles.models.insert(model, profile);
                }
            }
        }
    }
    profiles.groups = super::routing_groups::from_value(object.get("groups"));
    Arc::new(profiles)
}

pub fn routing_profiles() -> Arc<RoutingProfiles> {
    CONFIG.read().ok()
        .and_then(|guard| guard.as_ref().map(|config| config.routing_profiles.clone()))
        .unwrap_or_default()
}

pub fn routing_snapshot() -> (Arc<RoutingProfiles>, super::RoutingSettings) {
    CONFIG.read().ok().and_then(|guard| guard.as_ref().map(|config| (config.routing_profiles.clone(), config.routing)))
        .unwrap_or_default()
}

pub fn settings_for_model(model: &str) -> super::RoutingSettings {
    CONFIG.read().ok().and_then(|guard| guard.as_ref().map(|config| config.routing_profiles.settings_for(model, config.routing)))
        .unwrap_or_default()
}

pub fn normalize_model(model: &str) -> Result<String, String> {
    let model = model.trim();
    if model.chars().count() > 256 || model.chars().any(char::is_control) {
        return Err("模型名不能超过 256 个字符或包含控制字符".to_string());
    }
    Ok(model.to_ascii_lowercase())
}

pub fn validate_shape(profile: &RoutingProfile) -> Result<(), String> {
    if profile.strategy.as_deref().is_some_and(|value| !["order", "rotate", "provider"].contains(&value)) {
        return Err("路由策略必须为 order、rotate 或 provider".to_string());
    }
    if profile.sticky.as_deref().is_some_and(|value| !["auto", "session", "turn", "off"].contains(&value)) {
        return Err("会话粘滞必须为 auto、session、turn 或 off".to_string());
    }
    if profile.priority.as_deref().is_some_and(|value| ![super::ROUTING_PRIORITY_STICKY, super::ROUTING_PRIORITY_CONSUMPTION].contains(&value)) {
        return Err("生效优先级必须为 sticky 或 consumption".to_string());
    }
    if profile.busy_policy.as_deref().is_some_and(|value| ![super::ROUTING_BUSY_POLICY_SWITCH, super::ROUTING_BUSY_POLICY_QUEUE_PRIMARY].contains(&value)) {
        return Err("主力满载策略必须为 switch 或 queue_primary".to_string());
    }
    fn unique(values: &[String], max: usize, label: &str) -> Result<(), String> {
        if values.len() > max {
            return Err(format!("{label}最多允许 {max} 项"));
        }
        let mut seen = HashSet::new();
        for value in values {
            if value.is_empty() || value.trim() != value || value.len() > 256
                || value.chars().any(char::is_control)
            {
                return Err(format!("{label}包含空白或非法标识"));
            }
            if !seen.insert(value) {
                return Err(format!("{label}包含重复项「{value}」"));
            }
        }
        Ok(())
    }
    unique(&profile.providers, MAX_ROUTING_PROVIDERS, "提供商列表")?;
    unique(&profile.disabled_providers, MAX_ROUTING_PROVIDERS, "停用提供商列表")?;
    unique(&profile.excluded_accounts, MAX_ROUTING_ACCOUNTS, "排除账号列表")?;
    if profile.scope() == RoutingProviderScope::Selected
        && profile.disabled_providers.iter().any(|id| !profile.providers.contains(id)) {
        return Err("停用提供商必须保留在当前路由列表中".to_string());
    }
    if profile.account_order.len() > MAX_ROUTING_PROVIDERS {
        return Err("账号顺序的提供商数量过多".to_string());
    }
    let mut all_ids = HashSet::new();
    for (provider, ids) in &profile.account_order {
        if !profile.providers.contains(provider) {
            return Err(format!("账号顺序中的提供商「{provider}」不在当前路由中"));
        }
        unique(ids, MAX_ROUTING_ACCOUNTS, "账号顺序")?;
        for id in ids {
            if !all_ids.insert(id) {
                return Err(format!("账号「{id}」出现在多个提供商中"));
            }
        }
    }
    if all_ids.len() > MAX_ROUTING_ACCOUNTS {
        return Err("路由账号数量过多".to_string());
    }
    if profile.account_order_mode.len() > MAX_ROUTING_PROVIDERS {
        return Err("账号顺序模式的提供商数量过多".to_string());
    }
    for provider in profile.account_order_mode.keys() {
        if provider.is_empty() || provider.trim() != provider || provider.len() > 256
            || provider.chars().any(char::is_control)
        {
            return Err("账号顺序模式包含空白或非法提供商标识".to_string());
        }
        if !profile.providers.contains(provider) {
            return Err(format!("账号顺序模式中的提供商「{provider}」不在当前路由中"));
        }
    }
    Ok(())
}

pub fn save_routing_profile(model: &str, profile: Option<RoutingProfile>) -> Result<(), String> {
    let model = normalize_model(model)?;
    let profile = profile.map(|mut profile| {
        profile.provider_scope = Some(profile.scope());
        profile
    });
    if let Some(profile) = &profile { validate_shape(profile)?; }
    let mut result = Ok(());
    let saved = super::update(|config: &mut RuntimeConfig| {
        let mut next = (*config.routing_profiles).clone();
        if next.group_for_id(&model).is_some() { result = Err("此模型 ID 已被自定义路由组占用".into()); return; }
        if model.is_empty() {
            if next.global.as_ref().is_some_and(super::routing_workspace::global_accounts::has_restrictions)
                || profile.as_ref().is_some_and(super::routing_workspace::global_accounts::has_restrictions) {
                result = Err("全局默认已改为账号启停，请先转换旧版全局参与设置；模型独立路由仍可设置参与名单".into());
                return;
            }
            next.global = profile;
        } else if let Some(profile) = profile {
            if next.models.len() >= MAX_ROUTING_MODELS && !next.models.contains_key(&model) {
                result = Err(format!("最多允许 {MAX_ROUTING_MODELS} 个模型独立配置"));
                return;
            }
            next.models.insert(model, profile);
        } else {
            next.models.remove(&model);
        }
        match serde_json::to_value(&next) {
            Ok(value) => {
                config.raw.insert(KEY_ROUTING_PROFILES.to_string(), value);
                config.routing_profiles = Arc::new(next);
            }
            Err(error) => result = Err(format!("路由配置序列化失败: {error}")),
        }
    });
    result?;
    if !saved { return Err("路由配置落盘失败，本次修改仅在当前进程生效".to_string()); }
    Ok(())
}

#[cfg(test)]
mod model_match_tests {
    use super::*;
    use serde_json::json;

    fn profiles() -> RoutingProfiles {
        serde_json::from_value(json!({ "groups": {
            "flash": { "id":"flash", "name":"Flash", "model":"flash-auto", "strategy":"order", "sticky":"auto", "members":[],
                "matchers":[{"mode":"contains","pattern":"deepseek-v4.1-flash"}, {"mode":"contains","pattern":"deepseek-v4-1-flash"}] },
            "other": { "id":"other", "name":"Other", "model":"other-auto", "strategy":"rotate", "sticky":"off", "members":[],
                "matchers":[{"mode":"prefix","pattern":"deepseek"}] }
        }})).unwrap()
    }

    #[test]
    fn model_match_deepseek_spellings_share_a_group() {
        let profiles = profiles();
        for name in ["deepseek-v4.1-flash", "deepseek-v4-1-flash", "deepseek-v4.1-flash-1017",
            "deepseek-v4-1-flash-1017", "deepseek/deepseek-v4.1-flash", "vendor/deepseek-v4-1-flash-1017"] {
            assert_eq!(profiles.group_for_model(name).map(|group| group.id.as_str()), Some("flash"), "{name}");
            // 匹配上游模型不占用它的目录 ID，仍然可以管理提供商和模型记录。
            assert!(profiles.group_for_id(name).is_none());
        }
        assert!(profiles.group_for_model("claude-example").is_none());
        let settings = profiles.settings_for("vendor/deepseek-v4.1-flash-1017", Default::default());
        assert_eq!(settings.strategy.as_str(), "order");
    }

    #[test]
    fn model_match_explicit_id_and_exact_alias_take_precedence() {
        let mut profiles = profiles();
        let other = profiles.groups.get_mut("other").unwrap();
        other.matchers.push(serde_json::from_value(json!({"mode":"exact","pattern":"deepseek-v4.1-flash-1017"})).unwrap());
        other.matchers.push(serde_json::from_value(json!({"mode":"contains","pattern":"flash-auto"})).unwrap());
        assert_eq!(profiles.group_for_model(" DEEPSEEK-V4.1-FLASH-1017 ").unwrap().id, "other");
        assert_eq!(profiles.group_for_model("flash-auto").unwrap().id, "flash");
        assert!(profiles.group_for_id("flash-auto").is_some());
    }

    #[test]
    fn model_match_longest_text_counts_characters() {
        let mut profiles = profiles();
        profiles.groups.get_mut("flash").unwrap().matchers = vec![serde_json::from_value(json!({"mode":"contains","pattern":"高级"})).unwrap()];
        profiles.groups.get_mut("other").unwrap().matchers = vec![serde_json::from_value(json!({"mode":"contains","pattern":"model"})).unwrap()];
        assert_eq!(profiles.group_for_model("高级model").unwrap().id, "other");
    }

    #[test]
    fn model_match_equal_scores_are_stable_across_config_roundtrips() {
        let mut profiles = profiles();
        profiles.groups.get_mut("other").unwrap().matchers = vec![serde_json::from_value(json!({"mode":"contains","pattern":"flash-deepseek-v4"})).unwrap()];
        profiles.groups.get_mut("flash").unwrap().matchers = vec![serde_json::from_value(json!({"mode":"contains","pattern":"deepseek-v4-flash"})).unwrap()];
        let name = "deepseek-v4-flash-deepseek-v4";
        assert_eq!(profiles.group_for_model(name).unwrap().id, "flash");
        let reread: RoutingProfiles = serde_json::from_value(serde_json::to_value(&profiles).unwrap()).unwrap();
        assert_eq!(reread.group_for_model(name).unwrap().id, "flash");
    }

    #[test]
    fn busy_policy_validates_and_defaults_for_legacy_profiles() {
        let legacy: RoutingProfile = serde_json::from_value(json!({
            "providers": ["p1"]
        })).unwrap();
        assert!(legacy.busy_policy.is_none());
        assert!(validate_shape(&legacy).is_ok());

        let mut valid = legacy.clone();
        valid.busy_policy = Some(super::super::ROUTING_BUSY_POLICY_QUEUE_PRIMARY.into());
        assert!(validate_shape(&valid).is_ok());
        assert!(serde_json::to_value(&valid).unwrap().get("busyPolicy").is_some());

        let mut invalid = legacy;
        invalid.busy_policy = Some("invalid".into());
        assert!(validate_shape(&invalid).is_err());

        let mut profiles = RoutingProfiles::default();
        profiles.models.insert("gpt-test".into(), valid);
        let settings = profiles.settings_for("gpt-test", super::super::RoutingSettings::default());
        assert_eq!(settings.busy_policy, super::super::RoutingBusyPolicy::QueuePrimary);
    }
}
