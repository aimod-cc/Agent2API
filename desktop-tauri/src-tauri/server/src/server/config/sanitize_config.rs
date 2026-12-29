use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::server::core::sanitize::{self, RuleSet, SanitizeRule};

use super::{update, RuntimeConfig, KEY_SANITIZE_FINGERPRINTS};

pub const KEY_SANITIZE_RULES: &str = "sanitizeFingerprintRules";
pub const KEY_SANITIZE_PROVIDERS: &str = "sanitizeFingerprintProviders";
pub const KEY_SANITIZE_TOOL_DESCRIPTIONS: &str = "sanitizeToolDescriptions";
pub const KEY_SANITIZE_PLUGIN_OVERRIDES: &str = "sanitizePluginOverrides";
pub const MAX_SANITIZE_PROVIDERS: usize = 200;
pub const DEFAULT_SANITIZE_PROVIDERS: &[&str] = &["workbuddy", "workbuddy-intl"];

/// 用户对单个插件声明关键词替换规则的覆盖记录（不随插件升级或重启丢失）。
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginSanitizeOverride {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deleted_rule_ids: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub edited_rules: BTreeMap<String, SanitizeRule>,
}

impl PluginSanitizeOverride {
    pub fn is_empty(&self) -> bool {
        self.deleted_rule_ids.is_empty() && self.edited_rules.is_empty()
    }

    pub fn normalize(&mut self) {
        self.deleted_rule_ids.retain(|id| !id.trim().is_empty());
        self.deleted_rule_ids.sort();
        self.deleted_rule_ids.dedup();
        let deleted: BTreeSet<&str> = self.deleted_rule_ids.iter().map(String::as_str).collect();
        self.edited_rules
            .retain(|id, rule| !id.trim().is_empty() && rule.id == *id && !deleted.contains(id.as_str()));
    }
}

pub fn default_sanitize_providers() -> Vec<String> {
    DEFAULT_SANITIZE_PROVIDERS
        .iter()
        .map(|id| (*id).to_string())
        .collect()
}

#[derive(Clone, Debug)]
pub struct SanitizeSettings {
    pub enabled: bool,
    pub tool_descriptions: bool,
    pub rules: Arc<RuleSet>,
    /// 默认仅应用 WorkBuddy 国内版与国际版；空列表表示用户显式指定的全部提供商（包含之后新增的插件与自定义提供商）。
    pub providers: Vec<String>,
    pub custom_rules: bool,
    /// 用户对各插件声明规则的删除/修改记录（按小写 provider_id 索引）。
    pub plugin_overrides: BTreeMap<String, PluginSanitizeOverride>,
}

impl Default for SanitizeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            tool_descriptions: false,
            rules: sanitize::default_rules(),
            providers: default_sanitize_providers(),
            custom_rules: false,
            plugin_overrides: BTreeMap::new(),
        }
    }
}

impl SanitizeSettings {
    pub fn options(&self) -> sanitize::SanitizeOptions {
        sanitize::SanitizeOptions {
            tool_descriptions: self.tool_descriptions,
        }
    }

    pub fn applies_to(&self, provider_id: &str) -> bool {
        self.enabled
            && (self.providers.is_empty()
                || self
                    .providers
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(provider_id)))
    }

    pub fn plugin_override(&self, provider_id: &str) -> Option<&PluginSanitizeOverride> {
        let key = provider_id.trim().to_ascii_lowercase();
        self.plugin_overrides.get(&key)
    }

    /// 合并插件声明规则与用户覆盖记录，返回该插件当前实际应执行的规则列表（含是否被用户修改过）。
    pub fn merge_plugin_rules(
        &self,
        provider_id: &str,
        declared: &[SanitizeRule],
    ) -> Vec<(SanitizeRule, bool)> {
        let Some(override_entry) = self.plugin_override(provider_id) else {
            return declared.iter().cloned().map(|rule| (rule, false)).collect();
        };
        let deleted: BTreeSet<&str> = override_entry
            .deleted_rule_ids
            .iter()
            .map(String::as_str)
            .collect();
        let mut merged = Vec::with_capacity(declared.len());
        for rule in declared {
            if deleted.contains(rule.id.as_str()) {
                continue;
            }
            if let Some(edited) = override_entry.edited_rules.get(&rule.id) {
                merged.push((edited.clone(), edited != rule));
            } else {
                merged.push((rule.clone(), false));
            }
        }
        merged
    }

    /// 计算单个插件当前可执行的预编译规则集；总开关关闭或无启用规则时返回 None。
    pub fn effective_plugin_rules(
        &self,
        provider_id: &str,
        declared: &[SanitizeRule],
        default_compiled: &Arc<RuleSet>,
    ) -> Option<Arc<RuleSet>> {
        if !self.enabled || declared.is_empty() {
            return None;
        }
        let Some(override_entry) = self.plugin_override(provider_id) else {
            return (!default_compiled.is_empty()).then(|| default_compiled.clone());
        };
        if override_entry.is_empty() {
            return (!default_compiled.is_empty()).then(|| default_compiled.clone());
        }
        let effective: Vec<SanitizeRule> = self
            .merge_plugin_rules(provider_id, declared)
            .into_iter()
            .map(|(rule, _)| rule)
            .collect();
        if effective.is_empty() {
            return None;
        }
        RuleSet::compile_plugin_rules(effective)
            .ok()
            .filter(|set| !set.is_empty())
            .map(Arc::new)
    }

    /// 获取当前运行时某提供商的插件专属规则集（仅对该提供商生效）。
    pub fn plugin_rules_for(&self, provider_id: &str) -> Option<Arc<RuleSet>> {
        if !self.enabled {
            return None;
        }
        let (declared, compiled) =
            crate::server::core::plugin_host::declared_sanitize_rules_for(provider_id)?;
        self.effective_plugin_rules(provider_id, &declared, &compiled)
    }

    /// 判断某提供商是否会命中全局规则或插件专属规则（用于原生协议跳过提示）。
    pub fn has_active_rules_for(&self, provider_id: &str) -> bool {
        if !self.enabled {
            return false;
        }
        (self.applies_to(provider_id) && !self.rules.is_empty())
            || self.plugin_rules_for(provider_id).is_some()
    }
}

#[derive(Default)]
pub struct SanitizePatch {
    pub enabled: Option<bool>,
    pub tool_descriptions: Option<bool>,
    /// None = 不改，Some(None) = 恢复内置规则，Some(Some(...)) = 自定义词表。
    pub rules: Option<Option<Arc<RuleSet>>>,
    /// None = 不改，Some(None) = 恢复默认提供商范围，Some(Some(...)) = 显式指定范围（含空数组全部）。
    pub providers: Option<Option<Vec<String>>>,
    /// None = 不改，Some(map) = 按提供商覆盖写入（空项表示移除该提供商的覆盖记录）。
    pub plugin_overrides: Option<BTreeMap<String, Option<PluginSanitizeOverride>>>,
}

pub(super) fn from_raw(raw: &Map<String, Value>) -> SanitizeSettings {
    let parsed = raw
        .get(KEY_SANITIZE_RULES)
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<Vec<SanitizeRule>>(value.clone()).ok())
        .and_then(|entries| RuleSet::compile(entries).ok());
    let custom_rules = parsed.is_some();
    let providers = match raw.get(KEY_SANITIZE_PROVIDERS) {
        Some(Value::Array(items)) => {
            if items.is_empty() {
                Vec::new()
            } else {
                let mut list: Vec<String> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| id.trim().to_ascii_lowercase())
                    .filter(|id| !id.is_empty())
                    .collect();
                list.sort();
                list.dedup();
                if list.is_empty() {
                    default_sanitize_providers()
                } else {
                    list
                }
            }
        }
        _ => default_sanitize_providers(),
    };
    let plugin_overrides = parse_plugin_overrides(raw.get(KEY_SANITIZE_PLUGIN_OVERRIDES));
    SanitizeSettings {
        enabled: raw
            .get(KEY_SANITIZE_FINGERPRINTS)
            .and_then(Value::as_bool)
            .unwrap_or(true),
        tool_descriptions: raw
            .get(KEY_SANITIZE_TOOL_DESCRIPTIONS)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        rules: parsed.map(Arc::new).unwrap_or_else(sanitize::default_rules),
        providers,
        custom_rules,
        plugin_overrides,
    }
}

impl RuntimeConfig {
    pub fn sanitize_settings(&self) -> &SanitizeSettings {
        &self.sanitize
    }
}

pub fn set_sanitize_settings(patch: SanitizePatch) -> bool {
    update(|config| {
        if let Some(enabled) = patch.enabled {
            config
                .raw
                .insert(KEY_SANITIZE_FINGERPRINTS.to_string(), Value::Bool(enabled));
            config.sanitize.enabled = enabled;
        }
        if let Some(tool_descriptions) = patch.tool_descriptions {
            config.raw.insert(
                KEY_SANITIZE_TOOL_DESCRIPTIONS.to_string(),
                Value::Bool(tool_descriptions),
            );
            config.sanitize.tool_descriptions = tool_descriptions;
        }
        if let Some(rules) = patch.rules {
            match rules {
                Some(rules) => {
                    let entries =
                        serde_json::to_value(rules.entries()).expect("脱敏词表必须可序列化");
                    config.raw.insert(KEY_SANITIZE_RULES.to_string(), entries);
                    config.sanitize.rules = rules;
                    config.sanitize.custom_rules = true;
                }
                None => {
                    config.raw.remove(KEY_SANITIZE_RULES);
                    config.sanitize.rules = sanitize::default_rules();
                    config.sanitize.custom_rules = false;
                }
            }
        }
        if let Some(providers) = patch.providers {
            match providers {
                Some(providers) => {
                    config.raw.insert(
                        KEY_SANITIZE_PROVIDERS.to_string(),
                        Value::from(providers.clone()),
                    );
                    config.sanitize.providers = providers;
                }
                None => {
                    config.raw.remove(KEY_SANITIZE_PROVIDERS);
                    config.sanitize.providers = default_sanitize_providers();
                }
            }
        }
        if let Some(updates) = patch.plugin_overrides {
            for (provider_id, entry) in updates {
                let key = provider_id.trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                match entry {
                    Some(mut item) => {
                        item.normalize();
                        if item.is_empty() {
                            config.sanitize.plugin_overrides.remove(&key);
                        } else {
                            config.sanitize.plugin_overrides.insert(key, item);
                        }
                    }
                    None => {
                        config.sanitize.plugin_overrides.remove(&key);
                    }
                }
            }
            sync_plugin_overrides_raw(&mut config.raw, &config.sanitize.plugin_overrides);
        }
    })
}

/// 卸载插件时清理对应提供商的关键词替换覆盖记录。
pub fn remove_plugin_sanitize_overrides(provider_ids: &[String]) -> bool {
    let keys: Vec<String> = provider_ids
        .iter()
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    if keys.is_empty() {
        return true;
    }
    update(|config| {
        let mut changed = false;
        for key in &keys {
            changed |= config.sanitize.plugin_overrides.remove(key).is_some();
        }
        if changed {
            sync_plugin_overrides_raw(&mut config.raw, &config.sanitize.plugin_overrides);
        }
    })
}

fn sync_plugin_overrides_raw(
    raw: &mut Map<String, Value>,
    overrides: &BTreeMap<String, PluginSanitizeOverride>,
) {
    if overrides.is_empty() {
        raw.remove(KEY_SANITIZE_PLUGIN_OVERRIDES);
    } else if let Ok(value) = serde_json::to_value(overrides) {
        raw.insert(KEY_SANITIZE_PLUGIN_OVERRIDES.to_string(), value);
    }
}

fn parse_plugin_overrides(value: Option<&Value>) -> BTreeMap<String, PluginSanitizeOverride> {
    let Some(object) = value.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut parsed = BTreeMap::new();
    for (provider_id, item) in object {
        let key = provider_id.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let Ok(mut entry) = serde_json::from_value::<PluginSanitizeOverride>(item.clone()) else {
            continue;
        };
        // 只保留能通过插件规则编译校验的编辑项，避免损坏配置阻断加载。
        entry.edited_rules.retain(|id, rule| {
            rule.id == *id && RuleSet::compile_plugin_rules(vec![rule.clone()]).is_ok()
        });
        entry.normalize();
        if !entry.is_empty() {
            parsed.insert(key, entry);
        }
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_applies_only_to_workbuddy_editions() {
        let defaults = SanitizeSettings::default();
        assert_eq!(defaults.providers, vec!["workbuddy", "workbuddy-intl"]);
        assert!(defaults.applies_to("workbuddy"));
        assert!(defaults.applies_to("WorkBuddy"));
        assert!(defaults.applies_to("workbuddy-intl"));
        assert!(!defaults.applies_to("antigravity"));
        assert!(!defaults.applies_to("zcode"));
        assert!(!defaults.applies_to("custom-x"));

        let from_empty = from_raw(&Map::new());
        assert_eq!(from_empty.providers, vec!["workbuddy", "workbuddy-intl"]);
        assert!(from_empty.applies_to("workbuddy"));
        assert!(from_empty.applies_to("workbuddy-intl"));
        assert!(!from_empty.applies_to("antigravity"));
    }

    #[test]
    fn explicit_empty_array_means_all_providers() {
        let mut raw = Map::new();
        raw.insert(KEY_SANITIZE_PROVIDERS.to_string(), json!([]));
        let settings = from_raw(&raw);
        assert!(settings.providers.is_empty());
        assert!(settings.applies_to("workbuddy"));
        assert!(settings.applies_to("antigravity"));
        assert!(settings.applies_to("custom-x"));
    }

    #[test]
    fn explicit_list_and_invalid_values_behave_consistently() {
        let mut raw = Map::new();
        raw.insert(
            KEY_SANITIZE_PROVIDERS.to_string(),
            json!([" ZCode ", "antigravity", "zcode", ""]),
        );
        let settings = from_raw(&raw);
        assert_eq!(settings.providers, vec!["antigravity", "zcode"]);
        assert!(settings.applies_to("zcode"));
        assert!(settings.applies_to("antigravity"));
        assert!(!settings.applies_to("workbuddy"));

        for invalid in [Value::Null, json!("workbuddy"), json!([123, ""])] {
            let mut bad_raw = Map::new();
            bad_raw.insert(KEY_SANITIZE_PROVIDERS.to_string(), invalid);
            let parsed = from_raw(&bad_raw);
            assert_eq!(parsed.providers, vec!["workbuddy", "workbuddy-intl"]);
        }
    }

    #[test]
    fn plugin_overrides_persist_across_upgrades_and_isolate_scope() {
        let rule_a = SanitizeRule {
            id: "rule-a".into(),
            name: "Rule A".into(),
            enabled: true,
            match_type: sanitize::MatchType::Literal,
            pattern: "Alpha".into(),
            replacement: "Beta".into(),
            repeat: false,
            roles: vec![],
        };
        let rule_b = SanitizeRule {
            id: "rule-b".into(),
            name: "Rule B".into(),
            enabled: true,
            match_type: sanitize::MatchType::Literal,
            pattern: "Gamma".into(),
            replacement: "Delta".into(),
            repeat: false,
            roles: vec![],
        };
        let rule_c_new = SanitizeRule {
            id: "rule-c".into(),
            name: "Rule C".into(),
            enabled: true,
            match_type: sanitize::MatchType::Literal,
            pattern: "Omega".into(),
            replacement: "".into(),
            repeat: false,
            roles: vec![],
        };
        let mut edited_a = rule_a.clone();
        edited_a.replacement = "CustomBeta".into();

        let mut raw = Map::new();
        raw.insert(
            KEY_SANITIZE_PLUGIN_OVERRIDES.to_string(),
            json!({
                "My-Demo": {
                    "deletedRuleIds": ["rule-b"],
                    "editedRules": {
                        "rule-a": edited_a,
                    }
                }
            }),
        );
        let settings = from_raw(&raw);
        let declared_v2 = vec![rule_a.clone(), rule_b.clone(), rule_c_new.clone()];
        let default_compiled = Arc::new(RuleSet::compile_plugin_rules(declared_v2.clone()).unwrap());

        // 插件升级新增 rule-c 后：用户删除的 rule-b 仍不生效，修改的 rule-a 保持用户版本，新增 rule-c 生效。
        let merged = settings.merge_plugin_rules("my-demo", &declared_v2);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].0.id, "rule-a");
        assert_eq!(merged[0].0.replacement, "CustomBeta");
        assert!(merged[0].1);
        assert_eq!(merged[1].0.id, "rule-c");
        assert!(!merged[1].1);

        let effective = settings
            .effective_plugin_rules("my-demo", &declared_v2, &default_compiled)
            .expect("should compile effective rules");
        assert_eq!(effective.entries().len(), 2);

        // 其他提供商不受 my-demo 的覆盖影响。
        assert!(settings.plugin_override("other-provider").is_none());

        // 全局总开关关闭时插件规则同样不生效。
        let mut disabled = settings.clone();
        disabled.enabled = false;
        assert!(disabled
            .effective_plugin_rules("my-demo", &declared_v2, &default_compiled)
            .is_none());
    }

    #[test]
    fn tool_descriptions_defaults_false_and_falls_back_on_non_bool() {
        assert!(!SanitizeSettings::default().tool_descriptions);
        assert!(!from_raw(&Map::new()).tool_descriptions);
        assert!(!from_raw(&Map::new()).options().tool_descriptions);

        let mut raw = Map::new();
        raw.insert(KEY_SANITIZE_TOOL_DESCRIPTIONS.to_string(), json!(true));
        let enabled = from_raw(&raw);
        assert!(enabled.tool_descriptions);
        assert!(enabled.options().tool_descriptions);

        for invalid in [Value::Null, json!("true"), json!(1)] {
            let mut bad_raw = Map::new();
            bad_raw.insert(KEY_SANITIZE_TOOL_DESCRIPTIONS.to_string(), invalid);
            assert!(!from_raw(&bad_raw).tool_descriptions);
        }
    }
}
