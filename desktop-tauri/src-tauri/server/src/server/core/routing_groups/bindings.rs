//! 路由组成员的绑定解析与候选目录构造（支持原始模型 ID 与映射别名）。

use std::collections::HashSet;
use serde_json::{json, Value};

use crate::server::core::{
    account_store::AccountStore,
    capability,
    custom_providers,
    model_rules,
    models::model_id,
    providers,
    routing,
    service_tier,
};

/// 路由组成员解析后的完整绑定信息。
#[derive(Clone, Debug)]
pub struct ResolvedMember {
    /// 成员配置的展示名（原始模型 ID 或映射别名）。
    pub display_model: String,
    /// 实际发送到上游并用于冷却/限额/能力判定的原始模型 ID。
    pub upstream_model: String,
    /// 目标模型在提供商清单中的元数据条目（自定义提供商已补齐 models.dev 与用户覆盖）。
    pub item: Value,
    /// 该绑定在模型管理中是否处于启用状态。
    pub enabled: bool,
    /// 是否经由映射别名解析。
    pub is_alias: bool,
    /// 该绑定独立配置的思考等级（别名不继承原始默认项）。
    pub reasoning: Option<String>,
    /// 该绑定独立配置的速度档位（仅自定义提供商，别名不继承原始默认项）。
    pub service_tier: Option<String>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn trimmed_non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn entry_enabled(value: &Value) -> bool {
    value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn custom_service_tier(entry: &Value) -> Option<String> {
    entry
        .get("serviceTier")
        .and_then(Value::as_str)
        .and_then(service_tier::normalize)
        .filter(|tier| matches!(*tier, "priority" | "ultrafast"))
        .map(str::to_string)
}

fn custom_default_mapping<'a>(mappings: &'a [Value], native_id: &str) -> Option<&'a Value> {
    mappings.iter().find(|mapping| {
        text(mapping, "alias") == native_id
            && text(mapping, "target").eq_ignore_ascii_case(native_id)
    })
}

fn find_manifest_item(manifest: &[Value], id: &str) -> Option<Value> {
    manifest
        .iter()
        .find(|entry| model_id(entry).eq_ignore_ascii_case(id))
        .cloned()
}

pub(super) fn non_chat_block_reason(item: &Value) -> Option<&'static str> {
    if providers::images::model_is_image(item) {
        Some("生图模型不能用于对话路由")
    } else if providers::embeddings::model_is_embedding(item) {
        Some("嵌入模型不能用于对话路由")
    } else if providers::rerank::model_is_rerank(item) {
        Some("重排模型不能用于对话路由")
    } else if providers::decisions::model_is_decision(item) {
        Some("决策模型不能用于对话路由")
    } else if providers::speech::model_is_speech(item) {
        Some("语音合成模型不能用于对话路由")
    } else if providers::transcription::model_is_transcription(item) {
        Some("语音转写模型不能用于对话路由")
    } else {
        None
    }
}

pub(super) fn is_chat_model(item: &Value) -> bool {
    non_chat_block_reason(item).is_none()
}

fn resolve_custom_member(
    owner: &Value,
    manifest: &[Value],
    requested: &str,
) -> Option<ResolvedMember> {
    let models = owner
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mappings = owner
        .get("mappings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let raw_candidate = models
        .iter()
        .find(|entry| model_id(entry).eq_ignore_ascii_case(requested))
        .and_then(|model| {
            let native_id = model_id(model);
            let default = custom_default_mapping(mappings, &native_id);
            let enabled = entry_enabled(model) && default.map_or(true, entry_enabled);
            let item = find_manifest_item(manifest, &native_id)?;
            Some(ResolvedMember {
                display_model: native_id.clone(),
                upstream_model: native_id,
                item,
                enabled,
                is_alias: false,
                reasoning: default
                    .and_then(|m| trimmed_non_empty(m.get("reasoning").and_then(Value::as_str)))
                    .or_else(|| trimmed_non_empty(model.get("reasoning").and_then(Value::as_str))),
                service_tier: default
                    .and_then(custom_service_tier)
                    .or_else(|| custom_service_tier(model)),
            })
        });

    // 1. 启用的原始模型优先
    if let Some(raw) = raw_candidate.as_ref().filter(|item| item.enabled) {
        return Some(raw.clone());
    }

    let collect_alias = |want_enabled: bool| -> Option<(bool, ResolvedMember)> {
        mappings
            .iter()
            .filter_map(|mapping| {
                let alias = text(mapping, "alias").trim();
                let target = text(mapping, "target").trim();
                if alias.is_empty()
                    || target.is_empty()
                    || !alias.eq_ignore_ascii_case(requested)
                    || entry_enabled(mapping) != want_enabled
                {
                    return None;
                }
                let item = find_manifest_item(manifest, target)?;
                let canonical = model_id(&item);
                if alias == canonical {
                    return None;
                }
                Some((
                    alias == requested,
                    ResolvedMember {
                        display_model: alias.to_string(),
                        upstream_model: canonical,
                        item,
                        enabled: want_enabled,
                        is_alias: true,
                        reasoning: trimmed_non_empty(
                            mapping.get("reasoning").and_then(Value::as_str),
                        ),
                        service_tier: custom_service_tier(mapping),
                    },
                ))
            })
            .min_by_key(|(exact, _)| !*exact)
    };

    // 2. 启用的映射别名
    if let Some((_, alias)) = collect_alias(true) {
        return Some(alias);
    }

    // 3. 停用绑定（精确大小写优先；平局时原始模型优先）
    let disabled_alias = collect_alias(false);
    match (raw_candidate, disabled_alias) {
        (Some(raw), Some((alias_exact, alias))) => {
            if alias_exact && raw.display_model != requested {
                Some(alias)
            } else {
                Some(raw)
            }
        }
        (Some(raw), None) => Some(raw),
        (None, Some((_, alias))) => Some(alias),
        (None, None) => None,
    }
}

fn resolve_builtin_member(
    rules: &model_rules::ModelRules,
    manifest: &[Value],
    provider: &str,
    requested: &str,
) -> Option<ResolvedMember> {
    let raw_candidate = manifest
        .iter()
        .find(|entry| model_id(entry).eq_ignore_ascii_case(requested))
        .map(|item| {
            let native_id = model_id(item);
            let enabled = rules.default_enabled(provider, &native_id);
            let reasoning = rules
                .binding(provider, &native_id, &native_id)
                .and_then(|mapping| trimmed_non_empty(mapping.reasoning.as_deref()));
            ResolvedMember {
                display_model: native_id.clone(),
                upstream_model: native_id,
                item: item.clone(),
                enabled,
                is_alias: false,
                reasoning,
                service_tier: None,
            }
        });

    // 1. 启用的原始模型优先
    if let Some(raw) = raw_candidate.as_ref().filter(|item| item.enabled) {
        return Some(raw.clone());
    }

    // 2. 启用的映射别名
    if let Some(mapping) = rules.selected_mapping(provider, requested, manifest) {
        if let Some(canonical) = providers::catalog::entry_id_in_manifest(manifest, &mapping.target)
        {
            if let Some(item) = find_manifest_item(manifest, &canonical) {
                return Some(ResolvedMember {
                    display_model: mapping.alias.clone(),
                    upstream_model: canonical,
                    item,
                    enabled: true,
                    is_alias: true,
                    reasoning: trimmed_non_empty(mapping.reasoning.as_deref()),
                    service_tier: None,
                });
            }
        }
    }

    // 3. 停用绑定（经 rules.binding 解析，确保提供商级覆写高于旧版全局规则）
    let disabled_alias = rules
        .mappings
        .iter()
        .filter_map(|mapping| {
            if !mapping.alias.eq_ignore_ascii_case(requested)
                || !mapping
                    .provider
                    .as_deref()
                    .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
            {
                return None;
            }
            let effective = rules.binding(provider, &mapping.alias, &mapping.target)?;
            if effective.enabled {
                return None;
            }
            let canonical = providers::catalog::entry_id_in_manifest(manifest, &effective.target)?;
            if effective.alias == canonical || effective.alias == effective.target {
                return None;
            }
            let item = find_manifest_item(manifest, &canonical)?;
            let sort_key = (
                effective.alias != requested,
                effective.provider.is_none(),
            );
            Some((
                sort_key,
                ResolvedMember {
                    display_model: effective.alias.clone(),
                    upstream_model: canonical,
                    item,
                    enabled: false,
                    is_alias: true,
                    reasoning: trimmed_non_empty(effective.reasoning.as_deref()),
                    service_tier: None,
                },
            ))
        })
        .min_by_key(|(key, _)| *key);

    match (raw_candidate, disabled_alias) {
        (Some(raw), Some(((not_exact, _), alias))) => {
            if !not_exact && raw.display_model != requested {
                Some(alias)
            } else {
                Some(raw)
            }
        }
        (Some(raw), None) => Some(raw),
        (None, Some((_, alias))) => Some(alias),
        (None, None) => None,
    }
}

pub(super) fn resolve_member_with(
    rules: &model_rules::ModelRules,
    custom_owner: Option<&Value>,
    manifest: &[Value],
    provider: &str,
    requested: &str,
) -> Option<ResolvedMember> {
    let requested = requested.trim();
    if requested.is_empty() {
        return None;
    }
    match custom_owner {
        Some(owner) => resolve_custom_member(owner, manifest, requested),
        None => resolve_builtin_member(rules, manifest, provider, requested),
    }
}

pub(super) fn active_aliases_for_target(
    rules: &model_rules::ModelRules,
    custom_owner: Option<&Value>,
    manifest: &[Value],
    provider: &str,
    upstream_model: &str,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    match custom_owner {
        Some(owner) => {
            let mappings = owner
                .get("mappings")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            for mapping in mappings {
                if !entry_enabled(mapping) {
                    continue;
                }
                let alias = text(mapping, "alias").trim();
                let target = text(mapping, "target").trim();
                if alias.is_empty() || target.is_empty() {
                    continue;
                }
                let Some(item) = find_manifest_item(manifest, target) else {
                    continue;
                };
                let canonical = model_id(&item);
                if alias == canonical || !canonical.eq_ignore_ascii_case(upstream_model) {
                    continue;
                }
                if seen.insert(alias.to_ascii_lowercase()) {
                    result.push(alias.to_string());
                }
            }
        }
        None => {
            for mapping in &rules.mappings {
                if !mapping
                    .provider
                    .as_deref()
                    .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
                {
                    continue;
                }
                let Some(canonical) =
                    providers::catalog::entry_id_in_manifest(manifest, &mapping.target)
                else {
                    continue;
                };
                if mapping.alias == canonical
                    || mapping.alias == mapping.target
                    || !canonical.eq_ignore_ascii_case(upstream_model)
                {
                    continue;
                }
                let Some(effective) = rules.binding(provider, &mapping.alias, &mapping.target)
                else {
                    continue;
                };
                if !effective.enabled
                    || !rules.binding_enabled(provider, &effective.alias, &effective.target, manifest)
                {
                    continue;
                }
                if seen.insert(effective.alias.to_ascii_lowercase()) {
                    result.push(effective.alias.clone());
                }
            }
        }
    }
    result
}

fn choice_provider_ids(accounts: &[std::sync::Arc<Value>]) -> Vec<String> {
    let mut ids: Vec<_> = accounts
        .iter()
        .map(|account| routing::provider_of(account).to_string())
        .collect();
    ids.extend(providers::executable_provider_ids());
    ids.extend(
        custom_providers::list()
            .iter()
            .filter_map(|provider| provider.get("id").and_then(Value::as_str).map(str::to_string)),
    );
    ids.sort();
    ids.dedup();
    ids
}

fn push_choice_json(
    result: &mut Vec<Value>,
    provider: &str,
    provider_label: &str,
    account_count: usize,
    model: &str,
    name: &str,
    item: &Value,
    enabled: bool,
    target_model: Option<&str>,
    reasoning: Option<&str>,
    service_tier: Option<&str>,
) {
    let mut entry = json!({
        "provider": provider,
        "providerLabel": provider_label,
        "model": model,
        "name": name,
        "capabilities": capability::effective(item),
        "accountCount": account_count,
        "enabled": enabled,
    });
    if let Some(target) = target_model {
        entry["isAlias"] = Value::Bool(true);
        entry["targetModel"] = Value::String(target.to_string());
    }
    if let Some(level) = reasoning.map(str::trim).filter(|s| !s.is_empty()) {
        entry["reasoning"] = Value::String(level.to_string());
    }
    if let Some(tier) = service_tier.map(str::trim).filter(|s| !s.is_empty()) {
        entry["serviceTier"] = Value::String(tier.to_string());
    }
    result.push(entry);
}

/// 仅含原始清单模型的选项列表（供图片兼容设置等只认原始模型的入口使用）。
pub(super) fn raw_choices(store: &AccountStore) -> Vec<Value> {
    let accounts = store.routing_snapshot();
    let rules = model_rules::shared();
    let mut result = Vec::new();
    for provider in choice_provider_ids(&accounts.accounts) {
        if !crate::server::core::account_store::store_view::account_visible(&provider) {
            continue;
        }
        let custom_owner = custom_providers::get(&provider);
        let account_count = accounts
            .accounts
            .iter()
            .filter(|account| routing::provider_of(account) == provider)
            .count();
        let models = super::manifest(&provider);
        let provider_label = providers::label_of(&provider);
        let mut seen = HashSet::new();
        for item in &models {
            let model = model_id(item);
            if model.is_empty() || !seen.insert(model.to_ascii_lowercase()) || !is_chat_model(item)
            {
                continue;
            }
            let enabled = resolve_member_with(&rules, custom_owner.as_ref(), &models, &provider, &model)
                .map_or(true, |resolved| resolved.enabled);
            let name = item.get("name").and_then(Value::as_str).unwrap_or(&model);
            push_choice_json(
                &mut result,
                &provider,
                &provider_label,
                account_count,
                &model,
                name,
                item,
                enabled,
                None,
                None,
                None,
            );
        }
    }
    result
}

/// 含原始模型与映射别名的路由组成员候选目录。
///
/// 同提供商按小写去重，优先级严格为：
/// 1. 启用的原始对话模型
/// 2. 启用的映射别名（目标存在于清单且为对话模型）
/// 3. 停用的原始对话模型
/// 4. 停用的映射别名（目标存在于清单且为对话模型）
pub(super) fn member_choices(store: &AccountStore) -> Vec<Value> {
    let accounts = store.routing_snapshot();
    let rules = model_rules::shared();
    let mut result = Vec::new();
    for provider in choice_provider_ids(&accounts.accounts) {
        if !crate::server::core::account_store::store_view::account_visible(&provider) {
            continue;
        }
        let custom_owner = custom_providers::get(&provider);
        let account_count = accounts
            .accounts
            .iter()
            .filter(|account| routing::provider_of(account) == provider)
            .count();
        let models = super::manifest(&provider);
        let provider_label = providers::label_of(&provider);
        append_provider_member_choices(
            &rules,
            custom_owner.as_ref(),
            &models,
            &provider,
            &provider_label,
            account_count,
            &mut result,
        );
    }
    result
}

fn append_provider_member_choices(
    rules: &model_rules::ModelRules,
    custom_owner: Option<&Value>,
    manifest: &[Value],
    provider: &str,
    provider_label: &str,
    account_count: usize,
    result: &mut Vec<Value>,
) {
    struct RawEntry {
        model: String,
        name: String,
        item: Value,
        enabled: bool,
        reasoning: Option<String>,
        service_tier: Option<String>,
    }
    struct AliasEntry {
        alias: String,
        target: String,
        item: Value,
        enabled: bool,
        reasoning: Option<String>,
        service_tier: Option<String>,
        provider_specific: bool,
    }

    let mut raw_entries = Vec::new();
    let mut raw_seen = HashSet::new();
    let custom_models = custom_owner
        .and_then(|owner| owner.get("models"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let custom_mappings = custom_owner
        .and_then(|owner| owner.get("mappings"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    for item in manifest {
        let id = model_id(item);
        if id.is_empty() || !is_chat_model(item) || !raw_seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let (enabled, reasoning, service_tier) = match custom_owner {
            Some(_) => {
                let model_entry = custom_models
                    .iter()
                    .find(|entry| model_id(entry).eq_ignore_ascii_case(&id));
                let default = custom_default_mapping(custom_mappings, &id);
                let enabled = model_entry.map_or(true, entry_enabled)
                    && default.map_or(true, entry_enabled);
                let reasoning = default
                    .and_then(|m| trimmed_non_empty(m.get("reasoning").and_then(Value::as_str)))
                    .or_else(|| {
                        model_entry.and_then(|entry| {
                            trimmed_non_empty(entry.get("reasoning").and_then(Value::as_str))
                        })
                    });
                let service_tier = default
                    .and_then(custom_service_tier)
                    .or_else(|| model_entry.and_then(custom_service_tier));
                (enabled, reasoning, service_tier)
            }
            None => {
                let enabled = rules.default_enabled(provider, &id);
                let reasoning = rules
                    .binding(provider, &id, &id)
                    .and_then(|mapping| trimmed_non_empty(mapping.reasoning.as_deref()));
                (enabled, reasoning, None)
            }
        };
        let name = item.get("name").and_then(Value::as_str).unwrap_or(&id).to_string();
        raw_entries.push(RawEntry {
            model: id,
            name,
            item: item.clone(),
            enabled,
            reasoning,
            service_tier,
        });
    }

    let mut alias_entries = Vec::new();
    match custom_owner {
        Some(_) => {
            for mapping in custom_mappings {
                let alias = text(mapping, "alias").trim();
                let target = text(mapping, "target").trim();
                if alias.is_empty() || target.is_empty() {
                    continue;
                }
                let Some(item) = find_manifest_item(manifest, target) else {
                    continue;
                };
                if !is_chat_model(&item) {
                    continue;
                }
                let canonical = model_id(&item);
                if alias == canonical {
                    continue;
                }
                alias_entries.push(AliasEntry {
                    alias: alias.to_string(),
                    target: canonical,
                    item,
                    enabled: entry_enabled(mapping),
                    reasoning: trimmed_non_empty(
                        mapping.get("reasoning").and_then(Value::as_str),
                    ),
                    service_tier: custom_service_tier(mapping),
                    provider_specific: true,
                });
            }
        }
        None => {
            for mapping in &rules.mappings {
                if !mapping
                    .provider
                    .as_deref()
                    .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
                {
                    continue;
                }
                let Some(canonical) =
                    providers::catalog::entry_id_in_manifest(manifest, &mapping.target)
                else {
                    continue;
                };
                if mapping.alias == canonical || mapping.alias == mapping.target {
                    continue;
                }
                let Some(item) = find_manifest_item(manifest, &canonical) else {
                    continue;
                };
                if !is_chat_model(&item) {
                    continue;
                }
                let Some(effective) = rules.binding(provider, &mapping.alias, &mapping.target)
                else {
                    continue;
                };
                let enabled = effective.enabled
                    && rules.binding_enabled(provider, &effective.alias, &effective.target, manifest);
                alias_entries.push(AliasEntry {
                    alias: effective.alias.clone(),
                    target: canonical,
                    item,
                    enabled,
                    reasoning: trimmed_non_empty(effective.reasoning.as_deref()),
                    service_tier: None,
                    provider_specific: effective.provider.is_some(),
                });
            }
        }
    }

    // 停用别名按「提供商专属优先」排序，避免旧版全局停用项盖住专属记录。
    alias_entries.sort_by_key(|entry| (!entry.enabled, !entry.provider_specific));

    let mut seen = HashSet::new();
    // 1. 启用的原始模型
    for raw in raw_entries.iter().filter(|entry| entry.enabled) {
        if seen.insert(raw.model.to_ascii_lowercase()) {
            push_choice_json(
                result,
                provider,
                provider_label,
                account_count,
                &raw.model,
                &raw.name,
                &raw.item,
                true,
                None,
                raw.reasoning.as_deref(),
                raw.service_tier.as_deref(),
            );
        }
    }
    // 2. 启用的映射别名
    for alias in alias_entries.iter().filter(|entry| entry.enabled) {
        if seen.insert(alias.alias.to_ascii_lowercase()) {
            push_choice_json(
                result,
                provider,
                provider_label,
                account_count,
                &alias.alias,
                &alias.alias,
                &alias.item,
                true,
                Some(&alias.target),
                alias.reasoning.as_deref(),
                alias.service_tier.as_deref(),
            );
        }
    }
    // 3. 停用的原始模型
    for raw in raw_entries.iter().filter(|entry| !entry.enabled) {
        if seen.insert(raw.model.to_ascii_lowercase()) {
            push_choice_json(
                result,
                provider,
                provider_label,
                account_count,
                &raw.model,
                &raw.name,
                &raw.item,
                false,
                None,
                raw.reasoning.as_deref(),
                raw.service_tier.as_deref(),
            );
        }
    }
    // 4. 停用的映射别名
    for alias in alias_entries.iter().filter(|entry| !entry.enabled) {
        if seen.insert(alias.alias.to_ascii_lowercase()) {
            push_choice_json(
                result,
                provider,
                provider_label,
                account_count,
                &alias.alias,
                &alias.alias,
                &alias.item,
                false,
                Some(&alias.target),
                alias.reasoning.as_deref(),
                alias.service_tier.as_deref(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_alias_resolution_handles_disabled_raw_provider_override_and_case_only_alias() {
        let rules = model_rules::ModelRules::from_raw(
            json!({
                "modelRules": {
                    "disabled": [
                        { "provider": "demo", "id": "free" },
                        { "provider": "demo", "id": "Kimi-K3" }
                    ],
                    "mappings": [
                        { "alias": "free", "target": "free", "provider": "demo", "reasoning": "low", "enabled": false },
                        { "alias": "deepseek-flash", "target": "free", "provider": "demo", "reasoning": "high" },
                        { "alias": "deepseek-plain", "target": "free", "provider": "demo" },
                        { "alias": "deepseek-off", "target": "free", "provider": "demo", "enabled": false },
                        { "alias": "global-alias", "target": "free" },
                        { "alias": "global-alias", "target": "free", "provider": "demo", "enabled": false },
                        { "alias": "kimi-k3", "target": "Kimi-K3", "provider": "demo", "reasoning": "max" },
                        { "alias": "draw-alias", "target": "img-1", "provider": "demo" }
                    ]
                }
            })
            .as_object()
            .unwrap(),
        );
        let manifest = vec![
            json!({ "id": "free", "name": "Free Raw" }),
            json!({ "id": "Kimi-K3", "name": "Kimi K3" }),
            json!({ "id": "img-1", "kind": "image" }),
        ];

        // 原始模型已停用，但启用别名可正常解析且保留独立思考等级
        let flash = resolve_member_with(&rules, None, &manifest, "demo", "deepseek-flash").unwrap();
        assert!(flash.enabled && flash.is_alias);
        assert_eq!(flash.display_model, "deepseek-flash");
        assert_eq!(flash.upstream_model, "free");
        assert_eq!(flash.reasoning.as_deref(), Some("high"));

        // 未配置思考等级的别名不得继承原始模型默认思考等级
        let plain = resolve_member_with(&rules, None, &manifest, "demo", "deepseek-plain").unwrap();
        assert!(plain.enabled && plain.is_alias);
        assert_eq!(plain.reasoning, None);

        // 停用别名返回 enabled=false；已删除别名返回 None
        let off = resolve_member_with(&rules, None, &manifest, "demo", "deepseek-off").unwrap();
        assert!(!off.enabled && off.is_alias);
        assert!(resolve_member_with(&rules, None, &manifest, "demo", "deleted-alias").is_none());

        // 全局启用但提供商级停用的别名必须判为停用
        let global_off = resolve_member_with(&rules, None, &manifest, "demo", "global-alias").unwrap();
        assert!(!global_off.enabled && global_off.is_alias);

        // 仅大小写不同的别名与原始模型可独立区分
        let kimi = resolve_member_with(&rules, None, &manifest, "demo", "kimi-k3").unwrap();
        assert!(kimi.enabled && kimi.is_alias);
        assert_eq!(kimi.display_model, "kimi-k3");
        assert_eq!(kimi.upstream_model, "Kimi-K3");
        assert_eq!(kimi.reasoning.as_deref(), Some("max"));

        // 停用的原始模型可查出活跃映射别名用于提示
        let hints = active_aliases_for_target(&rules, None, &manifest, "demo", "free");
        assert_eq!(hints, vec!["deepseek-flash", "deepseek-plain"]);

        // 候选目录严格遵循四级优先级且过滤非对话模型
        let mut choices = Vec::new();
        append_provider_member_choices(&rules, None, &manifest, "demo", "Demo", 2, &mut choices);
        let summary: Vec<(&str, bool, bool)> = choices
            .iter()
            .map(|c| {
                (
                    c["model"].as_str().unwrap(),
                    c["enabled"].as_bool().unwrap(),
                    c.get("isAlias").and_then(Value::as_bool).unwrap_or(false),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("deepseek-flash", true, true),
                ("deepseek-plain", true, true),
                ("kimi-k3", true, true),
                ("free", false, false),
                ("deepseek-off", false, true),
                ("global-alias", false, true),
            ]
        );
    }

    #[test]
    fn custom_alias_resolution_isolates_reasoning_and_service_tier_and_deduplicates_choices() {
        let owner = json!({
            "id": "custom-demo",
            "enabled": true,
            "models": [
                { "id": "free", "enabled": false, "reasoning": "low", "serviceTier": "priority" },
                { "id": "tts-1", "enabled": true, "protocol": "tts" }
            ],
            "mappings": [
                { "alias": "gpt-6-high", "target": "free", "enabled": true, "reasoning": "high", "serviceTier": "ultrafast" },
                { "alias": "gpt-6-plain", "target": "free", "enabled": true },
                { "alias": "gpt-6-off", "target": "free", "enabled": false },
                { "alias": "FREE", "target": "free", "enabled": true }
            ]
        });
        let manifest = vec![
            json!({ "id": "free", "name": "free" }),
            json!({ "id": "tts-1", "name": "tts-1", "kind": "speech" }),
        ];
        let rules = model_rules::ModelRules::from_raw(&serde_json::Map::new());

        let high = resolve_member_with(&rules, Some(&owner), &manifest, "custom-demo", "gpt-6-high").unwrap();
        assert!(high.enabled && high.is_alias);
        assert_eq!(high.upstream_model, "free");
        assert_eq!(high.reasoning.as_deref(), Some("high"));
        assert_eq!(high.service_tier.as_deref(), Some("ultrafast"));

        // 别名未配置思考等级与速度档位时不得继承原始模型默认值
        let plain = resolve_member_with(&rules, Some(&owner), &manifest, "custom-demo", "gpt-6-plain").unwrap();
        assert!(plain.enabled && plain.is_alias);
        assert_eq!(plain.reasoning, None);
        assert_eq!(plain.service_tier, None);

        // 启用别名 FREE 优先于同小写停用原始模型 free
        let mut choices = Vec::new();
        append_provider_member_choices(&rules, Some(&owner), &manifest, "custom-demo", "Custom", 1, &mut choices);
        let free_entry = choices.iter().find(|c| c["model"].as_str().unwrap().eq_ignore_ascii_case("free")).unwrap();
        assert_eq!(free_entry["model"], json!("FREE"));
        assert_eq!(free_entry["enabled"], json!(true));
        assert_eq!(free_entry["isAlias"], json!(true));
        assert!(!choices.iter().any(|c| c["model"] == json!("tts-1")));
    }

    #[test]
    fn non_chat_block_reason_covers_speech_and_transcription() {
        assert_eq!(
            non_chat_block_reason(&json!({ "id": "t1", "kind": "speech" })),
            Some("语音合成模型不能用于对话路由")
        );
        assert_eq!(
            non_chat_block_reason(&json!({ "id": "a1", "kind": "transcription" })),
            Some("语音转写模型不能用于对话路由")
        );
    }
}
