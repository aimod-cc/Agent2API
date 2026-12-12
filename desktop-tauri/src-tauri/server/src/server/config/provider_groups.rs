use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{RuntimeConfig, CONFIG};

pub const KEY_PROVIDER_GROUPS: &str = "providerGroups";
pub const MAX_PROVIDER_GROUPS: usize = 64;
pub const MAX_PROVIDER_GROUP_NAME_CHARS: usize = 48;
pub const MAX_PROVIDER_GROUP_ASSIGNMENTS: usize = 512;

const ALLOWED_COLORS: &[&str] = &["blue", "emerald", "amber", "violet", "rose", "slate"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCustomGroup {
    pub id: String,
    pub name: String,
    #[serde(default = "default_color")]
    pub color: String,
}

fn default_color() -> String {
    "blue".to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderGroupsSettings {
    #[serde(default)]
    pub groups: Vec<ProviderCustomGroup>,
    #[serde(default)]
    pub assignments: BTreeMap<String, String>,
}

fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_valid_provider_id(provider: &str) -> bool {
    !provider.is_empty()
        && provider.trim() == provider
        && provider.len() <= 256
        && !provider.chars().any(char::is_control)
}

pub fn normalize_and_validate(mut settings: ProviderGroupsSettings) -> Result<ProviderGroupsSettings, String> {
    if settings.groups.len() > MAX_PROVIDER_GROUPS {
        return Err(format!("自定义分组最多允许创建 {MAX_PROVIDER_GROUPS} 个"));
    }

    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();
    for group in &mut settings.groups {
        group.id = group.id.trim().to_string();
        if !is_valid_id(&group.id) {
            return Err("分组标识格式无效".to_string());
        }
        if !seen_ids.insert(group.id.clone()) {
            return Err("存在重复的分组标识".to_string());
        }

        group.name = group.name.trim().to_string();
        let name_len = group.name.chars().count();
        if name_len == 0 {
            return Err("分组名称不能为空".to_string());
        }
        if name_len > MAX_PROVIDER_GROUP_NAME_CHARS {
            return Err(format!("分组名称不能超过 {MAX_PROVIDER_GROUP_NAME_CHARS} 个字"));
        }
        if group.name.chars().any(char::is_control) {
            return Err("分组名称包含非法控制字符".to_string());
        }
        if !seen_names.insert(group.name.to_lowercase()) {
            return Err(format!("存在重复的分组名称「{}」", group.name));
        }

        if !ALLOWED_COLORS.contains(&group.color.as_str()) {
            group.color = default_color();
        }
    }

    if settings.assignments.len() > MAX_PROVIDER_GROUP_ASSIGNMENTS {
        return Err(format!("提供商分组映射最多允许 {MAX_PROVIDER_GROUP_ASSIGNMENTS} 条"));
    }

    let mut clean_assignments = BTreeMap::new();
    for (provider, group_id) in settings.assignments {
        let provider = provider.trim().to_string();
        let group_id = group_id.trim().to_string();
        if group_id.is_empty() {
            continue;
        }
        if !is_valid_provider_id(&provider) {
            return Err("提供商标识无效".to_string());
        }
        if !seen_ids.contains(&group_id) {
            // 指向已删除分组的孤立映射自动清理
            continue;
        }
        clean_assignments.insert(provider, group_id);
    }
    settings.assignments = clean_assignments;
    Ok(settings)
}

pub(crate) fn from_raw(raw: &Map<String, Value>) -> Arc<ProviderGroupsSettings> {
    let parsed = raw
        .get(KEY_PROVIDER_GROUPS)
        .and_then(|value| serde_json::from_value::<ProviderGroupsSettings>(value.clone()).ok())
        .and_then(|settings| normalize_and_validate(settings).ok())
        .unwrap_or_default();
    Arc::new(parsed)
}

pub fn provider_groups_settings() -> Arc<ProviderGroupsSettings> {
    CONFIG
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|config| config.provider_groups.clone()))
        .unwrap_or_default()
}

pub fn save_provider_groups(settings: ProviderGroupsSettings) -> Result<ProviderGroupsSettings, String> {
    let normalized = normalize_and_validate(settings)?;
    let mut error = None;
    let saved = super::update(|config: &mut RuntimeConfig| {
        match serde_json::to_value(&normalized) {
            Ok(value) => {
                config.raw.insert(KEY_PROVIDER_GROUPS.to_string(), value);
                config.provider_groups = Arc::new(normalized.clone());
            }
            Err(cause) => error = Some(format!("提供商分组序列化失败: {cause}")),
        }
    });
    if let Some(error) = error {
        return Err(error);
    }
    if !saved {
        return Err("提供商分组落盘失败，本次修改仅在当前进程生效".to_string());
    }
    crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Accounts);
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_cleans_orphan_assignments_and_unknown_color() {
        let mut assignments = BTreeMap::new();
        assignments.insert("claude".to_string(), "grp-sub".to_string());
        assignments.insert("gemini".to_string(), "grp-missing".to_string());
        assignments.insert("kiro".to_string(), "".to_string());

        let result = normalize_and_validate(ProviderGroupsSettings {
            groups: vec![ProviderCustomGroup {
                id: "grp-sub".to_string(),
                name: "  订阅组  ".to_string(),
                color: "neon".to_string(),
            }],
            assignments,
        })
        .expect("should normalize");

        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.groups[0].name, "订阅组");
        assert_eq!(result.groups[0].color, "blue");
        assert_eq!(result.assignments.len(), 1);
        assert_eq!(result.assignments.get("claude").map(String::as_str), Some("grp-sub"));
    }

    #[test]
    fn normalize_rejects_duplicate_group_names() {
        let err = normalize_and_validate(ProviderGroupsSettings {
            groups: vec![
                ProviderCustomGroup { id: "g1".to_string(), name: "订阅组".to_string(), color: "blue".to_string() },
                ProviderCustomGroup { id: "g2".to_string(), name: " 订阅组 ".to_string(), color: "emerald".to_string() },
            ],
            assignments: BTreeMap::new(),
        })
        .unwrap_err();
        assert!(err.contains("重复"));
    }
}
