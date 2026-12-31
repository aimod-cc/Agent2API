//! 对外模型名到上游模型的解析。路由与发送侧共用本解析，避免选中一家后再换一套规则。

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::server::core::{custom_providers, model_rules};
use crate::server::core::models::model_id;
use crate::server::core::providers::adapter::adapter_by_id;

use super::{all_provider_ids, manifest_for_provider};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireTarget {
    pub model: String,
    pub reasoning: Option<String>,
}

/// 当「供应商后缀模型名」开关开启时，优先按最后一道 `/` 拆解 `<模型名>/<供应商名或ID>`，
/// 同时向后兼容旧版前缀格式 `<供应商名或ID>/<模型名>`。
///
/// - 开关关闭时直接返回 `None`（零开销、不改变既有行为）；
/// - 优先按最后一道 `/` 拆分，保留模型名自身可能携带的 `/`（如 `deepseek-ai/DeepSeek-V3/小浣熊`）；
/// - 若后缀未命中任何已知提供商，则回退按第一道 `/` 尝试匹配旧版前缀格式（如 `小浣熊/glm-4.6`）；
/// - 同时兼容提供商的英文标识（`provider_id`）与中文显示名（`providers::label_of`）；
/// - 两端均无法匹配任何已知提供商时返回 `None`，按普通模型名走原有路由，绝不误伤。
pub fn split_provider_prefixed_model(model: &str) -> Option<(String, String)> {
    if !crate::server::config::routing_settings().provider_prefixed_models {
        return None;
    }
    let custom_list = custom_providers::shared_list();
    split_provider_prefixed_model_with(model, &custom_list)
}

/// 将连续空白字符与 `/` 折叠为单个 `-`，并去掉首尾 `-`。
pub(crate) fn collapse_whitespace_hyphen(text: &str) -> String {
    crate::server::core::hermes_models::collapse_whitespace_hyphen(text)
}

fn match_provider_token(token: &str, providers: &[(String, String)]) -> Option<String> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    // 先匹配英文 provider_id，再匹配原始显示名，最后兜底无空格折叠展示名
    if let Some((id, _)) = providers.iter().find(|(id, _)| id.eq_ignore_ascii_case(token)) {
        return Some(id.clone());
    }
    for (id, label) in providers {
        let label = label.trim();
        if !label.is_empty() && label.eq_ignore_ascii_case(token) {
            return Some(id.clone());
        }
    }
    for (id, label) in providers {
        let collapsed = collapse_whitespace_hyphen(label);
        if !collapsed.is_empty() && collapsed.eq_ignore_ascii_case(token) {
            return Some(id.clone());
        }
    }
    None
}

fn split_provider_prefixed_model_from_providers(
    model: &str,
    providers: &[(String, String)],
) -> Option<(String, String)> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 优先匹配后缀格式 `<模型名>/<供应商名或ID>`
    if let Some((model_part, suffix)) = trimmed.rsplit_once('/') {
        let model_part = model_part.trim();
        let suffix = suffix.trim();
        if !model_part.is_empty() && !suffix.is_empty() {
            if let Some(matched) = match_provider_token(suffix, providers) {
                return Some((matched, model_part.to_string()));
            }
        }
    }
    // 向后兼容旧版前缀格式 `<供应商名或ID>/<模型名>`
    if let Some((prefix, rest)) = trimmed.split_once('/') {
        let prefix = prefix.trim();
        let rest = rest.trim();
        if !prefix.is_empty() && !rest.is_empty() {
            if let Some(matched) = match_provider_token(prefix, providers) {
                return Some((matched, rest.to_string()));
            }
        }
    }
    None
}

fn split_provider_prefixed_model_with(model: &str, custom_list: &[Value]) -> Option<(String, String)> {
    if !crate::server::config::routing_settings().provider_prefixed_models {
        return None;
    }
    let mut all_ids = all_provider_ids();
    for meta in super::super::PROVIDERS {
        if !all_ids.iter().any(|existing| existing.eq_ignore_ascii_case(meta.id)) {
            all_ids.push(meta.id.to_string());
        }
    }
    for provider in custom_list {
        if let Some(id) = provider.get("id").and_then(Value::as_str) {
            if !id.is_empty() && !all_ids.iter().any(|existing| existing.eq_ignore_ascii_case(id)) {
                all_ids.push(id.to_string());
            }
        }
    }
    let providers: Vec<(String, String)> = all_ids
        .into_iter()
        .map(|id| {
            let label = super::super::label_of(&id);
            (id, label)
        })
        .collect();
    split_provider_prefixed_model_from_providers(model, &providers)
}

pub(crate) fn entry_id_in_manifest(manifest: &[Value], requested: &str) -> Option<String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return None;
    }
    // 保留展示名兼容，但必须先匹配原始 ID；返回清单里的实际大小写。
    manifest.iter().find(|entry| model_id(entry).eq_ignore_ascii_case(requested))
        .or_else(|| manifest.iter().find(|entry| {
            entry.get("name")
                .map(crate::server::core::models::shape_value_text)
                .is_some_and(|name| name.eq_ignore_ascii_case(requested))
        }))
        .map(model_id)
}

pub(super) fn builtin_target(
    rules: &model_rules::ModelRules,
    provider: &str,
    manifest: &[Value],
    requested: &str,
) -> Option<WireTarget> {
    let requested = requested.trim();
    let exact = manifest.iter()
        .find(|entry| model_id(entry).eq_ignore_ascii_case(requested))
        .map(model_id);
    let mappings: Vec<_> = rules.mappings.iter()
        .filter(|mapping| mapping.alias.eq_ignore_ascii_case(requested))
        .filter(|mapping| mapping.provider.as_deref()
            .map_or(true, |id| id.eq_ignore_ascii_case(provider)))
        .collect();
    let default = exact.or_else(|| {
        if mappings.is_empty() { entry_id_in_manifest(manifest, requested) } else { None }
    });
    if let Some(id) = default {
        if rules.default_enabled(provider, &id) {
            return Some(WireTarget {
                reasoning: rules.binding(provider, &id, &id).and_then(|m| m.reasoning.clone()),
                model: id,
            });
        }
    }
    let mapping = rules.selected_mapping(provider, requested, manifest)?;
    entry_id_in_manifest(manifest, &mapping.target).map(|model| WireTarget {
        model,
        reasoning: mapping.reasoning.clone(),
    })
}

/// 原始能力查询不应用开关，供管理 API 展开旧版全局规则。
/// 别名也算登记过的名字，但必须能解析到该家的真实上游记录。
pub fn providers_for_model(model: &str) -> Vec<String> {
    let model = model.trim();
    if model.is_empty() {
        return Vec::new();
    }
    let rules = model_rules::shared();
    let manifests: Vec<_> = all_provider_ids().into_iter()
        .map(|provider| {
            let manifest = manifest_for_provider(&provider);
            (provider, manifest)
        })
        .collect();
    let custom_list = custom_providers::shared_list();
    providers_for_model_with(&rules, &manifests, &custom_list, model)
}

/// 复用已构建好的内置清单与自定义提供商快照执行同口径查询，避免在批量循环中重复构建所有提供商清单。
pub(super) fn providers_for_model_with(
    rules: &model_rules::ModelRules,
    manifests: &[(String, Vec<Value>)],
    custom_list: &[Value],
    model: &str,
) -> Vec<String> {
    let model = model.trim();
    if model.is_empty() {
        return Vec::new();
    }
    if let Some((target_provider, inner_model)) = split_provider_prefixed_model_with(model, custom_list) {
        if let Some((provider, items)) = manifests
            .iter()
            .find(|(provider, _)| provider.eq_ignore_ascii_case(&target_provider))
        {
            let declared = entry_id_in_manifest(items, &inner_model).is_some();
            let mapped = rules.mappings.iter().any(|mapping| {
                mapping.alias.eq_ignore_ascii_case(&inner_model)
                    && mapping.provider.as_deref().map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
                    && entry_id_in_manifest(items, &mapping.target).is_some()
            });
            return if declared || mapped { vec![provider.clone()] } else { Vec::new() };
        }
        if let Some(provider) = custom_list.iter().find(|provider| {
            provider
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.eq_ignore_ascii_case(&target_provider))
        }) {
            let declared = provider
                .get("models")
                .and_then(Value::as_array)
                .is_some_and(|models| models.iter().any(|entry| model_id(entry).eq_ignore_ascii_case(&inner_model)));
            let mapped = provider
                .get("mappings")
                .and_then(Value::as_array)
                .is_some_and(|mappings| {
                    mappings.iter().any(|mapping| {
                        mapping
                            .get("alias")
                            .and_then(Value::as_str)
                            .is_some_and(|alias| alias.eq_ignore_ascii_case(&inner_model))
                    })
                });
            if declared || mapped {
                if let Some(id) = provider.get("id").and_then(Value::as_str) {
                    return vec![id.to_string()];
                }
            }
        }
        return Vec::new();
    }
    let exact = manifests.iter().any(|(_, items)| {
        items.iter().any(|item| model_id(item).eq_ignore_ascii_case(model))
    });
    let mut result: Vec<_> = manifests.iter().filter(|(provider, items)| {
        let declared = if exact {
            items.iter().any(|item| model_id(item).eq_ignore_ascii_case(model))
        } else {
            entry_id_in_manifest(items, model).is_some()
        };
        let mapped = rules.mappings.iter().any(|mapping| {
            mapping.alias.eq_ignore_ascii_case(model)
                && mapping.provider.as_deref().map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
                && entry_id_in_manifest(items, &mapping.target).is_some()
        });
        declared || mapped
    }).map(|(provider, _)| provider.clone()).collect();
    result.extend(custom_list.iter().filter_map(|provider| {
        let models = provider.get("models")?.as_array()?;
        let declared = models.iter().any(|entry| model_id(entry).eq_ignore_ascii_case(model));
        let mapped = provider
            .get("mappings")
            .and_then(Value::as_array)
            .is_some_and(|mappings| {
                mappings.iter().any(|mapping| {
                    mapping
                        .get("alias")
                        .and_then(Value::as_str)
                        .is_some_and(|alias| alias.eq_ignore_ascii_case(model))
                })
            });
        (declared || mapped)
            .then(|| provider.get("id").and_then(Value::as_str).unwrap_or("").to_string())
    }));
    result
}

/// 只返回有开启绑定的提供商，不把关闭的 ID 回落给默认提供商。
pub fn forwarding_providers(model: &str) -> Vec<String> {
    if let Some((target_provider, inner_model)) = split_provider_prefixed_model(model) {
        if custom_providers::is_custom_provider_id(&target_provider) {
            return custom_providers::carriers_of_model(&inner_model)
                .into_iter()
                .filter(|id| id.eq_ignore_ascii_case(&target_provider))
                .collect();
        }
        let rules = model_rules::shared();
        return if builtin_target(
            &rules,
            &target_provider,
            &manifest_for_provider(&target_provider),
            &inner_model,
        )
        .is_some()
        {
            vec![target_provider]
        } else {
            Vec::new()
        };
    }
    let rules = model_rules::shared();
    let mut result: Vec<_> = all_provider_ids().into_iter().filter(|provider| {
        builtin_target(&rules, provider, &manifest_for_provider(provider), model).is_some()
    }).collect();
    result.extend(custom_providers::carriers_of_model(model));
    result
}

/// 「这个名字是不是被关掉了」—— 只在广告里没有它时用来区分「承载家全被关闭」
/// 与「根本没有这个名字」两种 404 文案（`pipeline::resolve_model` 与
/// `provider_loop::forward_with_providers` 各判一次）。
///
/// ── 判据为什么只剩 `providers_for_model`（两条别名兜底已删）──────
/// 曾经这里还兜着两条「只要**存在**同名的映射条目就算被关闭」：内建家的
/// `has_alias(model)` 与自定义家 mappings 的 alias 扫描。它们在「上游把某个
/// 模型下线、映射的目标已经不在任何清单里」时会**误命中** —— 别名确实还在
/// 配置里，但它指向的上游已经没了，既调不通，也不该报「已在网关中关闭」：
/// 那句文案会把用户引去模型管理页找一个**已经不在列表里**的开关。
/// 它本来想覆盖的「别名在、目标也仍在清单里、只是开关关了」已经被
/// [`providers_for_model`] 覆盖 —— 那个函数**不过滤 `enabled`**（见它的注释），
/// 只要有承载者就非空，所以这两条兜底整条删掉也不会漏判；剩下的悬空别名
/// 据此归入「模型不存在」，与它实际的处境一致。
pub fn model_blocked_everywhere(model: &str) -> bool {
    if !forwarding_providers(model).is_empty() {
        return false;
    }
    !providers_for_model(model).is_empty()
}

pub fn wire_target_for_provider(model: &str, provider_id: &str, _account: Option<&Value>) -> WireTarget {
    let stripped = split_provider_prefixed_model(model)
        .filter(|(target_provider, _)| target_provider.eq_ignore_ascii_case(provider_id))
        .map(|(_, inner)| inner);
    let requested = stripped.as_deref().unwrap_or(model).trim();
    // 自定义提供商在自己的转发模块解析一次，避免把别名提前改写后丢失其等级绑定。
    let resolved = if custom_providers::is_custom_provider_id(provider_id) {
        None
    } else {
        builtin_target(&model_rules::shared(), provider_id, &manifest_for_provider(provider_id), requested)
    };
    resolved.unwrap_or_else(|| WireTarget { model: requested.to_string(), reasoning: None })
}

/// 路由分组已选定上游目标模型时的直接解析（不经别名重定向）：
/// 保留模型清单中的精确大小写，并继承该默认模型在模型管理中绑定的思考等级。
pub fn direct_wire_target_for_provider(model: &str, provider_id: &str) -> WireTarget {
    let requested = model.trim();
    if requested.is_empty() || custom_providers::is_custom_provider_id(provider_id) {
        return WireTarget { model: requested.to_string(), reasoning: None };
    }
    let rules = model_rules::shared();
    let manifest = manifest_for_provider(provider_id);
    let id = manifest
        .iter()
        .find(|entry| model_id(entry).eq_ignore_ascii_case(requested))
        .map(model_id)
        .unwrap_or_else(|| requested.to_string());
    let reasoning = rules
        .binding(provider_id, &id, &id)
        .and_then(|mapping| mapping.reasoning.clone());
    WireTarget { model: id, reasoning }
}

/// 某一家实际会收到的上游模型真名（内置 / 插件与自定义提供商统一口径，供提示词规则与命中测试使用）。
pub fn effective_upstream_model(model: &str, provider_id: &str, account: Option<&Value>) -> String {
    let requested = model.trim();
    if requested.is_empty() {
        return String::new();
    }
    if custom_providers::is_custom_provider_id(provider_id) {
        custom_providers::wire_model_for(provider_id, requested).0
    } else {
        wire_target_for_provider(requested, provider_id, account).model
    }
}

pub fn default_model_catalog() -> Vec<Value> {
    let rules = model_rules::shared();
    let mut result = Vec::new();
    for provider in all_provider_ids().into_iter().filter(|provider| {
        adapter_by_id(provider).is_some_and(|adapter| adapter.supports_default_model())
    }) {
        for entry in manifest_for_provider(&provider) {
            let id = model_id(&entry);
            if !id.is_empty()
                && !super::super::images::model_is_image(&entry)
                && !super::super::embeddings::model_is_embedding(&entry)
                && !super::super::speech::model_is_speech(&entry)
                && !super::super::transcription::model_is_transcription(&entry)
                && !super::super::rerank::model_is_rerank(&entry)
                && !super::super::decisions::model_is_decision(&entry)
                && rules.default_enabled(&provider, &id)
                && !result.iter().any(|item| model_id(item).eq_ignore_ascii_case(&id))
            {
                result.push(entry);
            }
        }
    }
    result
}

pub fn default_model_usable(model: &str) -> bool {
    entry_id_in_manifest(&default_model_catalog(), model).is_some()
}

/// 批量查询「哪些提供商可将某对话模型纳入转发」的一次性倒排索引。
///
/// 供管理面批量遍历全量模型（如并发请求配置页）复用：只构建一次全部提供商的
/// 模型清单与自定义提供商快照，并按小写对外模型名建立倒排表，查询复杂度为 O(1)。
pub struct ChatRoutingIndex {
    by_model: HashMap<String, Vec<String>>,
}

impl ChatRoutingIndex {
    pub fn build() -> Self {
        let rules = model_rules::shared();
        let mut by_model: HashMap<String, Vec<String>> = HashMap::new();

        for provider in all_provider_ids() {
            let manifest = manifest_for_provider(&provider);
            let mut seen_ids = HashSet::new();
            let mut non_chat_ids = HashSet::new();
            let mut candidates: Vec<String> = Vec::with_capacity(manifest.len());
            let mut seen_candidates = HashSet::new();

            for entry in &manifest {
                let id = model_id(entry);
                let key = id.to_ascii_lowercase();
                if !key.is_empty() && seen_ids.insert(key.clone()) {
                    if super::super::images::model_is_image(entry)
                        || super::super::embeddings::model_is_embedding(entry)
                        || super::super::speech::model_is_speech(entry)
                        || super::super::transcription::model_is_transcription(entry)
                        || super::super::rerank::model_is_rerank(entry)
                        || super::super::decisions::model_is_decision(entry)
                    {
                        non_chat_ids.insert(key.clone());
                    }
                    if seen_candidates.insert(key) {
                        candidates.push(id);
                    }
                }
                if let Some(name) = entry.get("name").map(crate::server::core::models::shape_value_text) {
                    let trimmed = name.trim();
                    let name_key = trimmed.to_ascii_lowercase();
                    if !name_key.is_empty() && seen_candidates.insert(name_key) {
                        candidates.push(trimmed.to_string());
                    }
                }
            }
            for mapping in &rules.mappings {
                if !mapping.enabled {
                    continue;
                }
                if !mapping
                    .provider
                    .as_deref()
                    .map_or(true, |owner| owner.eq_ignore_ascii_case(&provider))
                {
                    continue;
                }
                let key = mapping.alias.trim().to_ascii_lowercase();
                if !key.is_empty() && seen_candidates.insert(key) {
                    candidates.push(mapping.alias.trim().to_string());
                }
            }

            for candidate in candidates {
                let Some(wire) = builtin_target(&rules, &provider, &manifest, &candidate) else {
                    continue;
                };
                if non_chat_ids.contains(&wire.model.to_ascii_lowercase()) {
                    continue;
                }
                by_model
                    .entry(candidate.to_ascii_lowercase())
                    .or_default()
                    .push(provider.clone());
            }
        }

        let custom_items = custom_providers::shared_list();
        for provider in custom_items.iter() {
            if !provider.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(id) = provider.get("id").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            let mut seen_names = HashSet::new();
            let mut names = Vec::new();
            if let Some(models) = provider.get("models").and_then(Value::as_array) {
                for model in models {
                    let name = model_id(model);
                    let key = name.to_ascii_lowercase();
                    if !key.is_empty() && seen_names.insert(key) {
                        names.push(name);
                    }
                }
            }
            if let Some(mappings) = provider.get("mappings").and_then(Value::as_array) {
                for mapping in mappings {
                    if let Some(alias) = mapping.get("alias").and_then(Value::as_str).map(str::trim) {
                        let key = alias.to_ascii_lowercase();
                        if !key.is_empty() && seen_names.insert(key) {
                            names.push(alias.to_string());
                        }
                    }
                }
            }
            for name in names {
                if custom_providers::resolve_binding(&provider, &name).is_none() {
                    continue;
                }
                let protocol = custom_providers::effective_protocol_of_provider(&provider, Some(&name));
                if protocol == custom_providers::PROTOCOL_IMAGES
                    || protocol == custom_providers::PROTOCOL_IMAGES_EDITS
                    || protocol == custom_providers::PROTOCOL_EMBEDDINGS
                    || protocol == custom_providers::PROTOCOL_RERANK
                    || custom_providers::is_speech_protocol(&protocol)
                    || custom_providers::is_transcription_protocol(&protocol)
                    || super::super::decisions::is_decision_protocol(&protocol)
                {
                    continue;
                }
                by_model
                    .entry(name.to_ascii_lowercase())
                    .or_default()
                    .push(id.clone());
            }
        }

        Self { by_model }
    }

    /// 返回开启了绑定且属于对话模型的提供商列表（O(1) 查表，口径与 `forwarding_providers` + 排除非对话模型一致）。
    pub fn eligible_providers(&self, model: &str) -> &[String] {
        let key = model.trim().to_ascii_lowercase();
        self.by_model.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_providers() -> Vec<(String, String)> {
        vec![
            ("raccoon".to_string(), "小浣熊".to_string()),
            ("zhipu".to_string(), "智谱".to_string()),
        ]
    }

    #[test]
    fn parses_suffix_format_for_label_and_id() {
        let providers = sample_providers();
        assert_eq!(
            split_provider_prefixed_model_from_providers("glm-4.6/小浣熊", &providers),
            Some(("raccoon".to_string(), "glm-4.6".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers("glm-4.6/raccoon", &providers),
            Some(("raccoon".to_string(), "glm-4.6".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers("deepseek-ai/DeepSeek-V3/小浣熊", &providers),
            Some(("raccoon".to_string(), "deepseek-ai/DeepSeek-V3".to_string()))
        );
    }

    #[test]
    fn keeps_backward_compatibility_for_legacy_prefix_format() {
        let providers = sample_providers();
        assert_eq!(
            split_provider_prefixed_model_from_providers("小浣熊/glm-4.6", &providers),
            Some(("raccoon".to_string(), "glm-4.6".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers("raccoon/deepseek-ai/DeepSeek-V3", &providers),
            Some(("raccoon".to_string(), "deepseek-ai/DeepSeek-V3".to_string()))
        );
    }

    #[test]
    fn ignores_unknown_provider_tokens_and_invalid_shapes() {
        let providers = sample_providers();
        assert_eq!(
            split_provider_prefixed_model_from_providers("deepseek-ai/DeepSeek-V3", &providers),
            None
        );
        assert_eq!(split_provider_prefixed_model_from_providers("glm-4.6", &providers), None);
        assert_eq!(split_provider_prefixed_model_from_providers("/小浣熊", &providers), None);
        assert_eq!(split_provider_prefixed_model_from_providers("glm-4.6/", &providers), None);
    }

    #[test]
    fn matches_collapsed_hyphen_provider_labels_for_hermes() {
        let providers = vec![
            ("workbuddy".to_string(), "WorkBuddy 国内版".to_string()),
            ("custom-today".to_string(), "Today AI（国内站）".to_string()),
            ("custom-marvis".to_string(), "腾讯 Marvis".to_string()),
            ("custom-slash".to_string(), "Foo / Bar".to_string()),
            ("custom-empty".to_string(), "  /  ".to_string()),
        ];
        assert_eq!(
            split_provider_prefixed_model_from_providers(
                "WorkBuddy-国内版/deepseek-v4.1-flash",
                &providers
            ),
            Some(("workbuddy".to_string(), "deepseek-v4.1-flash".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers(
                "workbuddy-国内版/deepseek-v4.1-flash",
                &providers
            ),
            Some(("workbuddy".to_string(), "deepseek-v4.1-flash".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers(
                "Today-AI（国内站）/kimi-k3.2-flash",
                &providers
            ),
            Some(("custom-today".to_string(), "kimi-k3.2-flash".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers(
                "腾讯-Marvis/deepseek-v4.1-flash-official",
                &providers
            ),
            Some((
                "custom-marvis".to_string(),
                "deepseek-v4.1-flash-official".to_string()
            ))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers("Foo-Bar/model-x", &providers),
            Some(("custom-slash".to_string(), "model-x".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers("model-x/Foo-Bar", &providers),
            Some(("custom-slash".to_string(), "model-x".to_string()))
        );
        assert_eq!(
            split_provider_prefixed_model_from_providers("/model-x", &providers),
            None
        );
    }
}
