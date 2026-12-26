//! 标签（tags）：给账号 / 提供商 / 模型打的自定义标签。
//!
//! 形状（`kv` 表的 `tags` 键，走配置顶层键那一套读写）：
//! ```json
//! "tags": {
//!   "definitions": [{ "id": "tag-1", "name": "主力", "color": "blue" }],
//!   "accounts":    { "<accountId>": ["tag-1"] },
//!   "providers":   { "<providerId>": ["tag-1"] },
//!   "models":      { "<providerId>:<modelId>": ["tag-1"] }
//! }
//! ```
//! 与 `providerGroups` 同一取舍：标签是**配置的一部分**（存在 `kv` 表的 `tags`
//! 行），进 `RuntimeConfig` 内存快照，改完下一个请求就生效；不另建表、不改
//! `user_version` —— 标签是纯标注数据，不参与选路，不需要事务性迁移。
//!
//! ── 为什么绑定里存的是标签 id 而不是标签名 ────────────────────
//! 改名是标签最常见的操作，绑定存 id 才能让改名只改定义那一处。名字唯一性
//! 按大小写不敏感去重（与 `providerGroups` 的分组名同一口径）。
//!
//! ── 为什么模型键是 `provider:model` ────────────────────────────
//! 同一个模型 id 常被多家同时提供（见 `model_rules` 模块头），只按模型 id
//! 存会让「给 CatPaw 的 kimi-k3 打标签」误伤别家同名模型。
//!
//! ── 孤儿绑定的清理 ─────────────────────────────────────────────
//! 与 `providerGroups` 的 assignments 一样：绑定指向已不存在的标签 id 时在
//! 归一化阶段静默丢掉；账号 / 提供商 / 模型被删后残留的绑定不做主动清扫
//! （读取侧按定义过滤即可，残留绑定无害，下次整份写入时自然归一）。
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use super::{RuntimeConfig, CONFIG};
pub const KEY_TAGS: &str = "tags";
pub const MAX_TAGS: usize = 128;
pub const MAX_TAG_NAME_CHARS: usize = 32;
pub const MAX_TAG_ASSIGNMENTS: usize = 4096;
pub const MAX_TAGS_PER_TARGET: usize = 16;
const ALLOWED_COLORS: &[&str] = &["blue", "emerald", "amber", "violet", "rose", "slate"];
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagDefinition {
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
pub struct TagsSettings {
    #[serde(default)]
    pub definitions: Vec<TagDefinition>,
    #[serde(default)]
    pub accounts: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub providers: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub models: BTreeMap<String, Vec<String>>,
}
fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
fn is_valid_target(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= 256
        && !value.chars().any(char::is_control)
}
fn clean_bindings(
    bindings: BTreeMap<String, Vec<String>>,
    known: &HashSet<String>,
) -> BTreeMap<String, Vec<String>> {
    let mut cleaned = BTreeMap::new();
    for (target, ids) in bindings {
        let target = target.trim().to_string();
        if !is_valid_target(&target) {
            continue;
        }
        let mut seen = HashSet::new();
        let mut kept = Vec::new();
        for id in ids {
            let id = id.trim().to_string();
            if id.is_empty() || !known.contains(&id) || !seen.insert(id.clone()) {
                continue;
            }
            kept.push(id);
            if kept.len() >= MAX_TAGS_PER_TARGET {
                break;
            }
        }
        if !kept.is_empty() {
            cleaned.insert(target, kept);
        }
    }
    cleaned
}

pub fn normalize_and_validate(mut settings: TagsSettings) -> Result<TagsSettings, String> {
    if settings.definitions.len() > MAX_TAGS {
        return Err(format!("标签最多允许创建 {MAX_TAGS} 个"));
    }
    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();
    for tag in &mut settings.definitions {
        tag.id = tag.id.trim().to_string();
        if !is_valid_id(&tag.id) {
            return Err("标签标识格式无效".to_string());
        }
        if !seen_ids.insert(tag.id.clone()) {
            return Err("存在重复的标签标识".to_string());
        }
        tag.name = tag.name.trim().to_string();
        let name_len = tag.name.chars().count();
        if name_len == 0 {
            return Err("标签名称不能为空".to_string());
        }
        if name_len > MAX_TAG_NAME_CHARS {
            return Err(format!("标签名称不能超过 {MAX_TAG_NAME_CHARS} 个字"));
        }
        if tag.name.chars().any(char::is_control) {
            return Err("标签名称包含非法控制字符".to_string());
        }
        if !seen_names.insert(tag.name.to_lowercase()) {
            return Err(format!("存在重复的标签名称「{}」", tag.name));
        }
        if !ALLOWED_COLORS.contains(&tag.color.as_str()) {
            tag.color = default_color();
        }
    }
    let known = seen_ids;
    let total = settings.accounts.values().map(Vec::len).sum::<usize>()
        + settings.providers.values().map(Vec::len).sum::<usize>()
        + settings.models.values().map(Vec::len).sum::<usize>();
    if total > MAX_TAG_ASSIGNMENTS {
        return Err(format!("标签绑定最多允许 {MAX_TAG_ASSIGNMENTS} 条"));
    }
    settings.accounts = clean_bindings(settings.accounts, &known);
    settings.providers = clean_bindings(settings.providers, &known);
    settings.models = clean_bindings(settings.models, &known);
    Ok(settings)
}

pub(crate) fn from_raw(raw: &Map<String, Value>) -> Arc<TagsSettings> {
    let parsed = raw
        .get(KEY_TAGS)
        .and_then(|value| serde_json::from_value::<TagsSettings>(value.clone()).ok())
        .and_then(|settings| normalize_and_validate(settings).ok())
        .unwrap_or_default();
    Arc::new(parsed)
}

pub fn tags_settings() -> Arc<TagsSettings> {
    CONFIG
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|config| config.tags.clone()))
        .unwrap_or_default()
}

pub fn save_tags(settings: TagsSettings) -> Result<TagsSettings, String> {
    let normalized = normalize_and_validate(settings)?;
    let mut error = None;
    let saved = super::update(|config: &mut RuntimeConfig| {
        match serde_json::to_value(&normalized) {
            Ok(value) => {
                config.raw.insert(KEY_TAGS.to_string(), value);
                config.tags = Arc::new(normalized.clone());
            }
            Err(cause) => error = Some(format!("标签序列化失败: {cause}")),
        }
    });
    if let Some(error) = error {
        return Err(error);
    }
    if !saved {
        return Err("标签落盘失败，本次修改仅在当前进程生效".to_string());
    }
    crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Accounts);
    Ok(normalized)
}

/// 某一类目标（账号 / 提供商 / 模型）的标签 id 列表；无绑定时给空数组。
pub fn tag_ids_for(kind: &str, target: &str) -> Vec<String> {
    let settings = tags_settings();
    let map = match kind {
        "accounts" => &settings.accounts,
        "providers" => &settings.providers,
        "models" => &settings.models,
        _ => return Vec::new(),
    };
    map.get(target).cloned().unwrap_or_default()
}

/// 模型键：`provider:model`（见模块头「为什么模型键是 provider:model」）。
pub fn model_key(provider: &str, model: &str) -> String {
    format!("{provider}:{model}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalize_cleans_orphan_bindings_and_unknown_color() {
        let mut accounts = BTreeMap::new();
        accounts.insert("acc-1".to_string(), vec!["tag-1".to_string(), "tag-missing".to_string()]);
        let result = normalize_and_validate(TagsSettings {
            definitions: vec![TagDefinition {
                id: "tag-1".to_string(),
                name: "  主力  ".to_string(),
                color: "neon".to_string(),
            }],
            accounts,
            providers: BTreeMap::new(),
            models: BTreeMap::new(),
        })
        .expect("should normalize");
        assert_eq!(result.definitions.len(), 1);
        assert_eq!(result.definitions[0].name, "主力");
        assert_eq!(result.definitions[0].color, "blue");
        assert_eq!(result.accounts.get("acc-1"), Some(&vec!["tag-1".to_string()]));
    }
    #[test]
    fn normalize_rejects_duplicate_tag_names() {
        let err = normalize_and_validate(TagsSettings {
            definitions: vec![
                TagDefinition { id: "t1".to_string(), name: "主力".to_string(), color: "blue".to_string() },
                TagDefinition { id: "t2".to_string(), name: " 主力 ".to_string(), color: "emerald".to_string() },
            ],
            accounts: BTreeMap::new(),
            providers: BTreeMap::new(),
            models: BTreeMap::new(),
        })
        .unwrap_err();
        assert!(err.contains("重复"));
    }
}
