//! 指纹脱敏配置：`GET/PUT /api/sanitize`。
//! 允许部分更新；规则 null = 恢复内置词表，规则 [] = 空词表，提供商 null = 恢复默认（WorkBuddy 国内版与国际版），提供商 [] = 全部。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::server::config::{
    self, PluginSanitizeOverride, SanitizePatch, KEY_SANITIZE_FINGERPRINTS,
    KEY_SANITIZE_PROVIDERS, KEY_SANITIZE_RULES, KEY_SANITIZE_TOOL_DESCRIPTIONS,
    MAX_SANITIZE_PROVIDERS,
};
use crate::server::core::{custom_providers, plugin_host, providers, sanitize};

const KEY_PLUGIN_RULE_UPDATES: &str = "pluginRuleUpdates";
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::ServerState;

pub async fn get_sanitize(State(_state): State<ServerState>) -> Response {
    ok_json(sanitize_json())
}

pub async fn put_sanitize(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let patch = match parse_patch(&payload) {
        Ok(patch) => patch,
        Err(message) => return errors::management_error(400, message),
    };
    let enabled = patch.enabled;
    let saved = config::set_sanitize_settings(patch);
    if !saved {
        logging::log("[Config]", "⚠️  出站关键词替换设置写入失败，本次运行内仍生效");
    }
    logging::log(
        "[Config]",
        match enabled {
            Some(true) => "出站关键词替换已开启",
            Some(false) => "出站关键词替换已关闭：请求内容将不再按替换规则改写",
            None => "出站关键词替换规则 / 提供商范围已更新",
        },
    );
    let mut result = sanitize_json();
    result["saved"] = Value::Bool(saved);
    ok_json(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginRuleUpdateInput {
    provider_id: String,
    action: String,
    #[serde(default)]
    rule_id: Option<String>,
    #[serde(default)]
    rule: Option<sanitize::SanitizeRule>,
}

fn parse_patch(payload: &Value) -> Result<SanitizePatch, String> {
    let object = payload.as_object().ok_or("请求体必须是 JSON 对象")?;
    if ![
        KEY_SANITIZE_FINGERPRINTS,
        KEY_SANITIZE_TOOL_DESCRIPTIONS,
        KEY_SANITIZE_RULES,
        KEY_SANITIZE_PROVIDERS,
        KEY_PLUGIN_RULE_UPDATES,
    ]
    .iter()
    .any(|key| object.contains_key(*key))
    {
        return Err("请提供关键词替换开关、规则列表、应用提供商或插件规则更新".to_string());
    }
    let enabled = object
        .get(KEY_SANITIZE_FINGERPRINTS)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| format!("{KEY_SANITIZE_FINGERPRINTS} 必须是 true 或 false"))
        })
        .transpose()?;
    let tool_descriptions = object
        .get(KEY_SANITIZE_TOOL_DESCRIPTIONS)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| format!("{KEY_SANITIZE_TOOL_DESCRIPTIONS} 必须是 true 或 false"))
        })
        .transpose()?;
    let rules = match object.get(KEY_SANITIZE_RULES) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let entries = serde_json::from_value::<Vec<sanitize::SanitizeRule>>(value.clone())
                .map_err(|error| format!("替换规则必须是合法的规则数组：{error}"))?;
            Some(Some(Arc::new(sanitize::RuleSet::compile(entries)?)))
        }
    };
    let selected = match object.get(KEY_SANITIZE_PROVIDERS) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(parse_providers(value)?)),
    };
    let plugin_overrides = match object.get(KEY_PLUGIN_RULE_UPDATES) {
        None => None,
        Some(value) => Some(parse_plugin_rule_updates(value)?),
    };
    Ok(SanitizePatch {
        enabled,
        tool_descriptions,
        rules,
        providers: selected,
        plugin_overrides,
    })
}

fn parse_plugin_rule_updates(
    value: &Value,
) -> Result<BTreeMap<String, Option<PluginSanitizeOverride>>, String> {
    let items = serde_json::from_value::<Vec<PluginRuleUpdateInput>>(value.clone())
        .map_err(|error| format!("插件规则更新格式无效：{error}"))?;
    let snapshot = config::current();
    let current_overrides = &snapshot.sanitize_settings().plugin_overrides;
    let declared_map: BTreeMap<String, Vec<sanitize::SanitizeRule>> =
        plugin_host::declared_sanitize_rules()
            .into_iter()
            .map(|item| (item.provider_id.to_ascii_lowercase(), item.rules))
            .collect();
    let mut working: BTreeMap<String, Option<PluginSanitizeOverride>> = BTreeMap::new();
    for item in items {
        let provider_id = item.provider_id.trim().to_ascii_lowercase();
        if provider_id.is_empty() {
            return Err("插件提供商 id 不能为空".to_string());
        }
        let declared = declared_map
            .get(&provider_id)
            .ok_or_else(|| format!("提供商 {provider_id} 未声明插件关键词替换规则"))?;
        match item.action.as_str() {
            "restore" => {
                working.insert(provider_id, None);
            }
            "delete" => {
                let rule_id = item
                    .rule_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .ok_or("删除插件规则需要提供 ruleId")?;
                if !declared.iter().any(|rule| rule.id == rule_id) {
                    return Err(format!("插件 {provider_id} 不存在规则 {rule_id}"));
                }
                let entry = working
                    .entry(provider_id.clone())
                    .or_insert_with(|| current_overrides.get(&provider_id).cloned())
                    .get_or_insert_with(PluginSanitizeOverride::default);
                if !entry.deleted_rule_ids.iter().any(|id| id == rule_id) {
                    entry.deleted_rule_ids.push(rule_id.to_string());
                }
                entry.edited_rules.remove(rule_id);
                entry.normalize();
            }
            "upsert" => {
                let rule = item.rule.ok_or("更新插件规则需要提供 rule")?;
                let original = declared
                    .iter()
                    .find(|candidate| candidate.id == rule.id)
                    .ok_or_else(|| format!("插件 {provider_id} 不存在规则 {}", rule.id))?;
                let compiled = sanitize::RuleSet::compile_plugin_rules(vec![rule])?;
                let normalized_rule = compiled.entries()[0].clone();
                let entry = working
                    .entry(provider_id.clone())
                    .or_insert_with(|| current_overrides.get(&provider_id).cloned())
                    .get_or_insert_with(PluginSanitizeOverride::default);
                entry.deleted_rule_ids.retain(|id| id != &normalized_rule.id);
                if normalized_rule == *original {
                    entry.edited_rules.remove(&normalized_rule.id);
                } else {
                    entry
                        .edited_rules
                        .insert(normalized_rule.id.clone(), normalized_rule);
                }
                entry.normalize();
                if entry.is_empty() {
                    working.insert(provider_id, None);
                }
            }
            other => {
                return Err(format!("不支持的插件规则操作：{other}"));
            }
        }
    }
    Ok(working)
}

fn parse_providers(value: &Value) -> Result<Vec<String>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("{KEY_SANITIZE_PROVIDERS} 必须是字符串数组"))?;
    if items.len() > MAX_SANITIZE_PROVIDERS {
        return Err(format!("应用提供商最多 {MAX_SANITIZE_PROVIDERS} 个"));
    }
    let previous = config::current().sanitize_settings().providers.clone();
    let mut selected = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .as_str()
            .ok_or("应用提供商的元素必须是字符串")?
            .trim()
            .to_ascii_lowercase();
        if id.is_empty() {
            return Err("应用提供商 id 不能为空".to_string());
        }
        // 插件暂时卸载时保留已选范围，不能因为保存词表而扩大成全部提供商。
        if !providers::is_known_provider_id(&id)
            && !custom_providers::is_custom_provider_id(&id)
            && !previous.contains(&id)
        {
            return Err(format!("未知的提供商：{id}"));
        }
        selected.push(id);
    }
    selected.sort();
    selected.dedup();
    Ok(selected)
}

fn sanitize_json() -> Value {
    let snapshot = config::current();
    let settings = snapshot.sanitize_settings();
    let mut options = providers::summary_json(|_| 0, &[]);
    options.extend(custom_providers::summary_json(|_| 0));
    for id in &settings.providers {
        if !options
            .iter()
            .any(|item| item.get("id").and_then(Value::as_str) == Some(id))
        {
            options.push(json!({"id": id, "label": providers::label_of(id)}));
        }
    }
    let plugin_rules: Vec<Value> = plugin_host::declared_sanitize_rules()
        .into_iter()
        .map(|declared| {
            let override_entry = settings.plugin_override(&declared.provider_id);
            let declared_ids: BTreeSet<&str> =
                declared.rules.iter().map(|rule| rule.id.as_str()).collect();
            let deleted_count = override_entry
                .map(|entry| {
                    entry
                        .deleted_rule_ids
                        .iter()
                        .filter(|id| declared_ids.contains(id.as_str()))
                        .count()
                })
                .unwrap_or(0);
            let merged = settings.merge_plugin_rules(&declared.provider_id, &declared.rules);
            let modified_count = merged.iter().filter(|(_, modified)| *modified).count();
            let rules_json: Vec<Value> = merged
                .into_iter()
                .map(|(rule, modified)| {
                    let mut obj = serde_json::to_value(&rule).unwrap_or_else(|_| json!({}));
                    if let Some(map) = obj.as_object_mut() {
                        map.insert("modified".to_string(), Value::Bool(modified));
                    }
                    obj
                })
                .collect();
            json!({
                "providerId": declared.provider_id,
                "providerLabel": providers::label_of(&declared.provider_id),
                "declaredCount": declared.rules.len(),
                "deletedCount": deleted_count,
                "customized": deleted_count > 0 || modified_count > 0,
                "rules": rules_json,
            })
        })
        .collect();
    json!({
        KEY_SANITIZE_FINGERPRINTS: settings.enabled,
        KEY_SANITIZE_TOOL_DESCRIPTIONS: settings.tool_descriptions,
        KEY_SANITIZE_RULES: settings.rules.entries(),
        KEY_SANITIZE_PROVIDERS: settings.providers,
        "defaultProviders": config::default_sanitize_providers(),
        "defaultRules": sanitize::default_rules().entries(),
        "customRules": settings.custom_rules,
        "providerOptions": options,
        "roleOptions": sanitize::SanitizeRole::ALL,
        "pluginRules": plugin_rules,
        "limits": {
            "maxRules": sanitize::MAX_RULES,
            "maxNameChars": sanitize::MAX_NAME_CHARS,
            "maxPatternChars": sanitize::MAX_PATTERN_CHARS,
            "maxReplacementChars": sanitize::MAX_REPLACEMENT_CHARS,
            "maxPluginRules": sanitize::MAX_PLUGIN_RULES,
            "maxPluginPatternChars": sanitize::MAX_PLUGIN_PATTERN_CHARS,
            "maxPluginReplacementChars": sanitize::MAX_PLUGIN_REPLACEMENT_CHARS,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_patch_accepts_bool_tool_descriptions_and_rejects_invalid_types() {
        let on = parse_patch(&json!({ KEY_SANITIZE_TOOL_DESCRIPTIONS: true })).expect("bool true");
        assert_eq!(on.tool_descriptions, Some(true));
        let off = parse_patch(&json!({ KEY_SANITIZE_TOOL_DESCRIPTIONS: false })).expect("bool false");
        assert_eq!(off.tool_descriptions, Some(false));
        assert!(parse_patch(&json!({ KEY_SANITIZE_TOOL_DESCRIPTIONS: "yes" })).is_err());
        assert!(parse_patch(&json!({ KEY_SANITIZE_TOOL_DESCRIPTIONS: 1 })).is_err());
        assert!(parse_patch(&json!({ KEY_SANITIZE_TOOL_DESCRIPTIONS: Value::Null })).is_err());
    }
}
