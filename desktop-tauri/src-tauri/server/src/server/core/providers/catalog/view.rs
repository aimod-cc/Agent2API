//! 模型的管理视图和对外视图。所有对外出口使用相同的开启绑定集合。

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::capability;
use crate::server::core::key_scope::{self, KeyScope};
use crate::server::core::model_meta;
use crate::server::core::model_rules;
use crate::server::core::models::{list_response_from, model_id, suggest_from};

use super::routing::{builtin_target, entry_id_in_manifest, providers_for_model_with, split_provider_prefixed_model};
use super::{active_manifests, aggregate_source, all_provider_ids, managed_manifests, manifest_for_provider, refresh_meta_for_provider};

/// 一家会对外广告哪些名字：清单里原生的上游 id + **已启用**的映射别名。
///
/// ── `enabled` 这一道过滤不能少（曾经的漏洞）──────────────────
/// 漏掉它时，被关掉的别名仍会进候选名，然后在 [`builtin_target`] 里绕开
/// 「映射分支」的启停判定走另一条路：`entry_id_in_manifest` 按 id 找不到会
/// **回落到比对上一条目的展示名（`name`）**，命中后按 `default_enabled` 判定
/// —— 那与别名映射的开关无关。于是「关了映射、`/v1/models` 里却还在」。
/// 实测：`space-bunny-alpha`（与展示名逐字相同）会中，`mimo-v2.6-flash`
/// （展示名是 `Mimo V2.6 Flash`，比不中）不会中 —— 同一个开关两种结果。
/// 模块头那句「所有对外出口使用相同的开启绑定集合」说的就是这里必须过滤。
fn advertised_names(
    rules: &model_rules::ModelRules,
    provider: &str,
    manifest: &[Value],
) -> Vec<String> {
    let mut names: Vec<String> = manifest
        .iter()
        .map(model_id)
        .filter(|id| !id.is_empty() && rules.default_enabled(provider, id))
        .collect();
    for mapping in rules
        .mappings
        .iter()
        .filter(|mapping| mapping.enabled)
        .filter(|mapping| {
            mapping
                .provider
                .as_deref()
                .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
        })
        .filter(|mapping| {
            rules.binding_enabled(provider, &mapping.alias, &mapping.target, manifest)
        })
    {
        if !names.iter().any(|existing| existing == &mapping.alias) {
            names.push(mapping.alias.clone());
        }
    }
    names
}

/// 先在各提供商内判断绑定，再按对外名去重；不能先合并上游 ID 再拼别名，
/// 否则某家关闭的映射会借另一家的同名上游重新出现在列表中。
fn public_builtin_items(active: &[(String, Vec<Value>)]) -> Vec<(String, Value)> {
    let rules = model_rules::shared();
    let mut claimed = std::collections::HashMap::<String, usize>::new();
    let mut result: Vec<(String, Value)> = Vec::new();
    for (provider, manifest) in active {
        let names = advertised_names(&rules, provider, manifest);
        for name in names {
            let Some(wire) = builtin_target(&rules, provider, manifest, &name) else { continue };
            let Some(upstream) = manifest.iter().find(|item| model_id(item) == wire.model) else { continue };
            let custom_owned_by = rules
                .binding(provider, &name, &wire.model)
                .and_then(|mapping| mapping.owned_by.as_deref());
            let owned_by = crate::server::core::models::resolve_owned_by(
                &name,
                custom_owned_by,
                provider,
            );
            let mut item = crate::server::core::models::list_item_with_owner(upstream, provider, &owned_by);
            if let Some(index) = claimed.get(&name.to_lowercase()).copied() {
                let existing = &mut result[index].1;
                if item.get("supports_image_generation").and_then(Value::as_bool) == Some(true)
                    && existing.get("kind").and_then(Value::as_str) == Some("image")
                { existing["supports_image_generation"] = Value::Bool(true); }
                if item.get("supports_image_editing").and_then(Value::as_bool) == Some(true)
                    && existing.get("kind").and_then(Value::as_str) == Some("image")
                {
                    existing["supports_image_editing"] = Value::Bool(true);
                    existing["supports_images"] = Value::Bool(true);
                    existing["input_modalities"] = json!(["text", "image"]);
                }
                continue;
            }
            claimed.insert(name.to_lowercase(), result.len());
            if let Some(object) = item.as_object_mut() {
                object.insert("id".to_string(), Value::String(name.clone()));
                if !name.eq_ignore_ascii_case(&wire.model) {
                    object.insert("name".to_string(), Value::String(name));
                    object.insert("is_default".to_string(), Value::Bool(false));
                } else if object
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|display| display == wire.model && display != name)
                {
                    object.insert("name".to_string(), Value::String(name));
                }
            }
            result.push((provider.to_string(), item));
        }
    }
    result
}

struct ProviderSuffixedItem {
    provider: String,
    item: Value,
    base_model: String,
    suffix: String,
}

fn model_name_sort_key(
    item: &Value,
    suffix_meta: &HashMap<String, (String, String)>,
) -> (String, bool, String) {
    let id_lower = model_id(item).to_lowercase();
    if let Some((base_lower, suffix_lower)) = suffix_meta.get(&id_lower) {
        (base_lower.clone(), true, suffix_lower.clone())
    } else {
        (id_lower, false, String::new())
    }
}

fn sort_items_by_model_name(
    data: &mut [Value],
    suffix_meta: &HashMap<String, (String, String)>,
) {
    data.sort_by_key(|item| model_name_sort_key(item, suffix_meta));
}

/// 开关开启时，为活跃的内置/插件及自定义提供商额外生成 `<模型名>/<中文显示名>` 条目（保留原有无后缀模型）。
fn provider_prefixed_items(
    store: &AccountStore,
    scope: Option<&KeyScope>,
    active_builtin: &[(String, Vec<Value>)],
    allowed_account_providers: Option<&HashSet<String>>,
    claimed: &mut HashSet<String>,
) -> Vec<ProviderSuffixedItem> {
    if !crate::server::config::routing_settings().provider_prefixed_models {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push_suffixed = |provider: &str, mut item: Value| {
        let raw_id = model_id(&item);
        if raw_id.is_empty() {
            return;
        }
        let label = super::super::label_of(provider);
        let suffix = label.trim();
        if suffix.is_empty() {
            return;
        }
        let suffixed_id = format!("{raw_id}/{suffix}");
        let legacy_prefixed_id = format!("{suffix}/{raw_id}");
        let id_suffixed = format!("{raw_id}/{provider}");
        let id_prefixed = format!("{provider}/{raw_id}");
        if !key_scope::allows_model_equivalents(
            scope,
            &[&suffixed_id, &legacy_prefixed_id, &id_suffixed, &id_prefixed, &raw_id],
        ) {
            return;
        }
        if !claimed.insert(suffixed_id.to_lowercase()) {
            return;
        }
        if let Some(object) = item.as_object_mut() {
            object.insert("id".to_string(), Value::String(suffixed_id.clone()));
            object.insert("name".to_string(), Value::String(suffixed_id));
            object.insert("is_default".to_string(), Value::Bool(false));
        }
        out.push(ProviderSuffixedItem {
            provider: provider.to_string(),
            item,
            base_model: raw_id,
            suffix: suffix.to_string(),
        });
    };

    for (provider, manifest) in active_builtin {
        let items = public_builtin_items(&[(provider.clone(), manifest.clone())]);
        for (_, item) in items {
            push_suffixed(provider, item);
        }
    }
    for (provider, models) in super::super::custom::catalog_providers(store) {
        if !key_scope::allows_provider(scope, &provider) {
            continue;
        }
        if allowed_account_providers
            .is_some_and(|allowed| !allowed.contains(&provider.to_ascii_lowercase()))
        {
            continue;
        }
        for model in models {
            push_suffixed(&provider, crate::server::core::models::list_item(&model, &provider));
        }
    }
    out
}

pub fn models_response(store: &AccountStore, scope: Option<&KeyScope>) -> Value {
    models_response_with_active(store, scope, active_manifests(store))
}

fn allowed_account_providers_for(store: &AccountStore, scope: Option<&KeyScope>) -> Option<HashSet<String>> {
    scope.filter(|scope| scope.restricts_accounts()).map(|scope| {
        store
            .routing_snapshot()
            .accounts
            .iter()
            .filter(|account| account.get("enabled") != Some(&Value::Bool(false)))
            .filter(|account| {
                crate::server::core::routing::account_id(account)
                    .is_some_and(|id| scope.allows_account(id))
            })
            .map(|account| crate::server::core::routing::provider_of(account).to_ascii_lowercase())
            .collect()
    })
}

fn filter_active_manifests(
    active: Vec<(String, Vec<Value>)>,
    scope: Option<&KeyScope>,
    allowed_account_providers: Option<&HashSet<String>>,
) -> Vec<(String, Vec<Value>)> {
    active
        .into_iter()
        .filter(|(provider, _)| {
            key_scope::allows_provider(scope, provider)
                && allowed_account_providers
                    .is_none_or(|allowed| allowed.contains(&provider.to_ascii_lowercase()))
        })
        .collect()
}

pub(super) fn models_response_with_active(
    store: &AccountStore,
    scope: Option<&KeyScope>,
    active: Vec<(String, Vec<Value>)>,
) -> Value {
    let allowed_account_providers = allowed_account_providers_for(store, scope);
    let active = filter_active_manifests(active, scope, allowed_account_providers.as_ref());
    let (source, refreshed_at) = aggregate_source(&active);
    let mut data: Vec<_> = public_builtin_items(&active).into_iter()
        .map(|(_, item)| item)
        .filter(|item| key_scope::allows_model(scope, &model_id(item)))
        .collect();
    let builtin_count = data.len();
    super::super::custom::append_models_response(store, scope, &mut data);
    let mut suffix_meta: HashMap<String, (String, String)> = HashMap::new();
    let suffix_mode = crate::server::config::routing_settings().provider_prefixed_models;
    if suffix_mode {
        let mut claimed: HashSet<String> = data
            .iter()
            .map(|item| model_id(item).to_lowercase())
            .collect();
        for entry in provider_prefixed_items(
            store,
            scope,
            &active,
            allowed_account_providers.as_ref(),
            &mut claimed,
        ) {
            suffix_meta.insert(
                model_id(&entry.item).to_lowercase(),
                (entry.base_model.to_lowercase(), entry.suffix.to_lowercase()),
            );
            data.push(entry.item);
        }
    }
    crate::server::core::routing_groups::append_public(store, scope, &mut data);
    if suffix_mode {
        sort_items_by_model_name(&mut data, &suffix_meta);
    }
    let source = if data.len() > builtin_count { "aggregate" } else { source };
    list_response_from(data, source, refreshed_at)
}

/// 一家可用提供商都没有时（没加账号），入口校验要跳过「广告里有才放行」与
/// Key 白名单两条判定，把「没有可用账号」那句更可操作的错误留给转发层 ——
/// 与改造前的两条例外逐字同源（见 `pipeline::resolve_model` 的说明）。
///
/// 插件与本体 runtime ID 同样算可用，不能仅因它们没有旧枚举身份而跳过校验。
pub fn has_available_providers(store: &AccountStore) -> bool {
    super::validation_snapshot(store).available
}

pub fn advertised_model_ids(store: &AccountStore) -> Vec<String> {
    super::validation_snapshot(store).models.clone()
}

/// 所有活跃提供商与已配置映射指向的上游模型真名列表（去重排序，供提示词「上游模型」条件联想）。
pub fn upstream_model_ids(store: &AccountStore) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut push = |id: String| {
        let trimmed = id.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            ids.push(trimmed.to_string());
        }
    };
    for (_, manifest) in active_manifests(store) {
        for item in manifest {
            push(model_id(&item));
        }
    }
    for (_, items) in super::super::custom::catalog_providers(store) {
        for item in items {
            push(model_id(&item));
        }
    }
    for mapping in &model_rules::shared().mappings {
        if mapping.enabled {
            push(mapping.target.clone());
        }
    }
    for provider in crate::server::core::custom_providers::list() {
        for item in provider.get("models").and_then(Value::as_array).into_iter().flatten() {
            push(model_id(item));
        }
        for mapping in provider.get("mappings").and_then(Value::as_array).into_iter().flatten() {
            if let Some(target) = mapping.get("target").and_then(Value::as_str) {
                push(target.to_string());
            }
        }
    }
    ids.sort_by_key(|name| name.to_ascii_lowercase());
    ids
}

pub fn advertised_manifest_contains(store: &AccountStore, model: &str) -> bool {
    let snapshot = super::validation_snapshot(store);
    if snapshot.models.iter().any(|id| id.eq_ignore_ascii_case(model)) {
        return true;
    }
    // 兼容英文提供商标识后缀与旧版前缀（例如 `xxx/raccoon`、`小浣熊/xxx` 均对应目录里广告的 `xxx/小浣熊`）
    if let Some((target_provider, inner_model)) = split_provider_prefixed_model(model) {
        let label = super::super::label_of(&target_provider);
        let canonical = format!("{inner_model}/{}", label.trim());
        if snapshot.models.iter().any(|id| id.eq_ignore_ascii_case(&canonical)) {
            return true;
        }
    }
    false
}

pub fn suggest_advertised(store: &AccountStore, model: &str, limit: usize) -> Vec<String> {
    suggest_from(advertised_model_ids(store), model, limit)
}

fn is_chat_catalog_item(item: &Value) -> bool {
    !matches!(
        item.get("kind").and_then(Value::as_str),
        Some("image" | "embedding" | "rerank" | "decision")
    )
}

fn push_bare_owner(owners: &mut HashMap<String, Vec<String>>, id: &str, provider: &str) {
    let entry = owners.entry(id.to_lowercase()).or_default();
    if !entry.iter().any(|existing| existing.eq_ignore_ascii_case(provider)) {
        entry.push(provider.to_string());
    }
}

pub fn models_with_provider(store: &AccountStore, scope: Option<&KeyScope>) -> Vec<(String, Value)> {
    collect_models_with_providers(store, scope, false)
        .into_iter()
        .map(|(provider, item, _)| (provider, item))
        .collect()
}

pub fn models_with_providers(
    store: &AccountStore,
    scope: Option<&KeyScope>,
) -> Vec<(String, Value, Vec<String>)> {
    collect_models_with_providers(store, scope, true)
}

fn collect_models_with_providers(
    store: &AccountStore,
    scope: Option<&KeyScope>,
    collect_all_owners: bool,
) -> Vec<(String, Value, Vec<String>)> {
    let allowed_account_providers = allowed_account_providers_for(store, scope);
    let active = filter_active_manifests(active_manifests(store), scope, allowed_account_providers.as_ref());
    let mut bare_owners = HashMap::<String, Vec<String>>::new();
    if collect_all_owners {
        for (provider, manifest) in &active {
            for (_, item) in public_builtin_items(&[(provider.clone(), manifest.clone())]) {
                let id = model_id(&item);
                if !id.is_empty() && key_scope::allows_model(scope, &id) && is_chat_catalog_item(&item) {
                    push_bare_owner(&mut bare_owners, &id, provider);
                }
            }
        }
        for (provider, models) in super::super::custom::catalog_providers(store) {
            if !key_scope::allows_provider(scope, &provider)
                || allowed_account_providers
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(&provider.to_ascii_lowercase()))
            {
                continue;
            }
            for model in models {
                let item = crate::server::core::models::list_item(&model, &provider);
                let id = model_id(&item);
                if !id.is_empty() && key_scope::allows_model(scope, &id) && is_chat_catalog_item(&item) {
                    push_bare_owner(&mut bare_owners, &id, &provider);
                }
            }
        }
    }
    let mut rows: Vec<(String, Value, Vec<String>)> = public_builtin_items(&active)
        .into_iter()
        .filter(|(_, item)| key_scope::allows_model(scope, &model_id(item)))
        .map(|(provider, item)| {
            let owners = if collect_all_owners {
                bare_owners
                    .get(&model_id(&item).to_lowercase())
                    .cloned()
                    .unwrap_or_else(|| vec![provider.clone()])
            } else {
                Vec::new()
            };
            (provider, item, owners)
        })
        .collect();
    let mut claimed: HashSet<String> = rows
        .iter()
        .map(|(_, item, _)| model_id(item).to_lowercase())
        .collect();
    for (provider, item) in super::super::custom::models_response_with_provider(store, scope, &mut claimed) {
        let owners = if collect_all_owners {
            bare_owners
                .get(&model_id(&item).to_lowercase())
                .cloned()
                .unwrap_or_else(|| vec![provider.clone()])
        } else {
            Vec::new()
        };
        rows.push((provider, item, owners));
    }
    let mut suffix_meta: HashMap<String, (String, String)> = HashMap::new();
    let suffix_mode = crate::server::config::routing_settings().provider_prefixed_models;
    for entry in provider_prefixed_items(
        store,
        scope,
        &active,
        allowed_account_providers.as_ref(),
        &mut claimed,
    ) {
        suffix_meta.insert(
            model_id(&entry.item).to_lowercase(),
            (entry.base_model.to_lowercase(), entry.suffix.to_lowercase()),
        );
        let owners = if collect_all_owners { vec![entry.provider.clone()] } else { Vec::new() };
        rows.push((entry.provider, entry.item, owners));
    }
    let mut group_items: Vec<Value> = rows.iter().map(|(_, item, _)| item.clone()).collect();
    let before = group_items.len();
    crate::server::core::routing_groups::append_public(store, scope, &mut group_items);
    for item in group_items.into_iter().skip(before) {
        rows.push(("routing-group".to_string(), item, Vec::new()));
    }
    if suffix_mode {
        rows.sort_by_key(|(_, item, _)| model_name_sort_key(item, &suffix_meta));
    }
    rows
}

pub fn session_models(store: &AccountStore) -> Vec<Value> {
    models_with_provider(store, None).into_iter().map(|(provider, mut item)| {
            let is_default = item.get("is_default").cloned().unwrap_or(Value::Bool(false));
            let model_key = crate::server::config::tag_model_key(&provider, &model_id(&item));
            if let Some(object) = item.as_object_mut() {
                object.insert("providerLabel".to_string(), Value::String(super::super::label_of(&provider)));
                object.insert("provider".to_string(), Value::String(provider));
                object.insert("isDefault".to_string(), is_default);
                // 模型标签：按 `provider:model` 从 `tags` 配置取绑定，恒为数组。
                object.insert(
                    "tags".to_string(),
                    Value::Array(
                        crate::server::config::tag_ids_for("models", &model_key)
                            .into_iter()
                            .map(Value::String)
                            .collect(),
                    ),
                );
            }
            item
        }).collect()
}

pub fn models_by_provider(store: &AccountStore) -> Value {
    let mut map = Map::new();
    for (provider, manifest) in active_manifests(store) {
        let mut names: Vec<_> = public_builtin_items(&[(provider.clone(), manifest)]).into_iter()
            .map(|(_, item)| model_id(&item)).collect();
        names.sort_by_key(|name| name.to_lowercase());
        map.insert(provider, json!(names));
    }
    for (provider, items) in super::super::custom::catalog_providers(store) {
        let mut names: Vec<_> = items.iter().map(model_id).collect();
        names.sort_by_key(|name| name.to_lowercase());
        map.insert(provider, json!(names));
    }
    let profiles = crate::server::config::routing_profiles();
    for group in profiles.groups.values() {
        let names_for_group = std::iter::once(group.model.as_str()).chain(
            group.exact_aliases().filter(|alias| {
                profiles.group_for_exact_model(alias).is_some_and(|selected| selected.id == group.id)
            }),
        );
        let names_for_group: Vec<_> = names_for_group.collect();
        for member in group.members.iter().filter(|member| member.included) {
            if let Some(names) = map.get_mut(&member.provider).and_then(Value::as_array_mut) {
                for &alias in &names_for_group {
                    if !names.iter().any(|name| name.as_str().is_some_and(|name| name.eq_ignore_ascii_case(alias))) {
                        names.push(alias.into());
                    }
                }
            }
        }
    }
    Value::Object(map)
}

/// 管理视图里的一行模型（`models` 数组的一项）+ 它对应的默认映射。
#[allow(clippy::too_many_arguments)]
fn push_managed_model(
    rules: &model_rules::ModelRules,
    mappings_by_target: &HashMap<String, Vec<usize>>,
    pricing: &crate::server::core::model_pricing::ModelPricingSettings,
    now_ms: i64,
    models: &mut Vec<Value>,
    mappings: &mut Vec<Value>,
    attached: &mut HashSet<usize>,
    claimed: &mut HashSet<(String, String)>,
    provider: &str,
    source: &str,
    refreshed_at: i64,
    manifest: &[Value],
    item: Value,
) {
    let id = model_id(&item);
    if id.is_empty() {
        return;
    }
    if !claimed.insert((provider.to_string(), id.to_lowercase())) {
        return; // 同家同 id 的重复条目（见 `manage_view` 里 claimed 的说明）
    }
    let default = rules.binding(provider, &id, &id);
    let enabled = rules.default_enabled(provider, &id);
    mappings.push(json!({
        "alias": id, "target": id, "provider": provider, "enabled": enabled,
        "reasoning": default.and_then(|mapping| mapping.reasoning.clone()),
        "ownedBy": default.and_then(|mapping| mapping.owned_by.clone()),
        "isDefault": true, "dangling": false, "carried": true,
    }));
    let mut aliases = Vec::new();
    if let Some(indices) = mappings_by_target.get(&id.to_ascii_lowercase()) {
        for &index in indices {
            let mapping = &rules.mappings[index];
            if !mapping.provider.as_deref().map_or(true, |owner| owner.eq_ignore_ascii_case(provider)) {
                continue;
            }
            attached.insert(index);
            if mapping.alias == id
                || aliases.iter().any(|alias: &String| alias == &mapping.alias)
            { continue; }
            let Some(effective) = rules.binding(provider, &mapping.alias, &id) else { continue };
            aliases.push(mapping.alias.clone());
            mappings.push(json!({
                "alias": effective.alias, "target": id, "provider": provider,
                "enabled": rules.binding_enabled(provider, &effective.alias, &id, manifest), "reasoning": effective.reasoning,
                "ownedBy": effective.owned_by,
                "isDefault": false, "dangling": false, "carried": true,
            }));
        }
    }
    let source = if item.get("_manualModel").and_then(Value::as_bool) == Some(true) {
        "manual"
    } else { source };
    // 覆盖键列表从本次规则快照里查，不逐行重新获取配置。
    let cap_overrides: Vec<String> = rules
        .capabilities
        .iter()
        .find(|entry| entry.matches(provider, &id))
        .map(|entry| capability::overridden_keys(&entry.values))
        .unwrap_or_default();
    models.push(json!({
        "id": id, "name": item.get("name"), "credits": item.get("credits"),
        "isDefault": item.get("isDefault").and_then(Value::as_bool).unwrap_or(false),
        "provider": provider, "providerLabel": super::super::label_of(provider),
        "source": source, "enabled": enabled, "aliases": aliases,
        "capabilities": capability::effective(&item),
        "toolCallingMode": item.get("toolCallingMode"),
        "kind": if super::super::images::model_is_image(&item) { json!("image") }
            else if super::super::embeddings::model_is_embedding(&item) { json!("embedding") }
            else if super::super::speech::model_is_speech(&item) { json!("speech") }
            else if super::super::rerank::model_is_rerank(&item) { json!("rerank") }
            else if super::super::decisions::model_is_decision(&item) { json!("decision") }
            else { item.get("kind").cloned().unwrap_or(json!("chat")) },
        "output_modalities": item.get("output_modalities"),
        "supports_image_generation": super::super::images::provider_model_supports_generation(provider, &item),
        "supports_image_editing": super::super::images::provider_model_supports_editing(provider, &item),
        "supports_embeddings": super::super::embeddings::model_is_embedding(&item),
        "supports_rerank": super::super::rerank::model_is_rerank(&item),
        "supports_decisions": super::super::decisions::model_is_decision(&item),
        "capOverrides": cap_overrides,
        // 每个能力键的**来源**（`upstream` / `modelsdev` / `user`，见
        // `core::model_meta` 的模块头）。管理页据它把「上游实测」「社区
        // 库补的」「用户改的」三档分开显示 —— 没有它，六个键看起来一样
        // 可信，而它们的可信度差着量级。缺失（没有这个键）= 那一项没有
        // 任何来源（未声明）。
        "capSources": item.get("capSources"),
        // 模型**自己能配哪些思考档位**（出口键名，由 `core::model_meta`
        // 在清单成型处归一：这家自己声明的 > models.dev 的 effort 列表）。
        // 与上面 `mappings[].reasoning`（用户给某条映射**指定**的档位）
        // 是两件事：这里回答「这个模型支持哪些档」，那里回答「这条映射
        // 用哪一档」。缺失（null）= 该模型未声明，界面据此回落通用档位表。
        "reasoningLevels": item.get("reasoningLevels"),
        "reasoningDefaultLevel": item.get("reasoningDefaultLevel"),
        "reasoningFixedLevel": item.get("reasoningFixedLevel"),
        "reasoningBindingSupported": item.get("reasoningBindingSupported"),
        "reasoningSource": item.get("reasoningSource"),
        "modelsDevCanonical": item.get("modelsDevCanonical"),
        "modelsDevLevelsProvider": item.get("modelsDevLevelsProvider"),
        // 这一家的清单是什么时候拉到的（毫秒；0 = 从未成功拉过）。
        // 缓存恢复的清单与刚拉的清单**都是 `remote`**，时效只能靠这个
        // 时间戳说明（见 `providers::catalog_cache` 的模块头）。
        "refreshedAt": refreshed_at,
        // **可见性**：这个模型在官方客户端里是否会被列出。
        //
        // `"shown"` / `"hidden"` / `"undeclared"` 三态，由各家 `models.rs`
        // 在自己的解析层算出（判据各不相同：Antigravity 按世代、Qoder 读
        // 上游 `enable`、Raccoon 读 `visible`、CodeArts 读 `display_enabled`）。
        // 聚合层不重新判断 —— 它不认识各家的规则，只负责透传。
        //
        // 缺失（`null`）= 这家没有可见性判据（当前是除上面四家之外的所有
        // provider）。界面据此显示 `—`，**不**把它当成「可见」或「不可见」：
        // 「这家没这个信息」和「这家说它不可见」是两件事。
        "upstreamStatus": item.get("upstreamStatus"),
        "visibility": item.get("visibility").cloned().unwrap_or(Value::Null),
        "pricing": crate::server::core::model_pricing::model_manage_pricing_json(pricing, provider, &id, now_ms),
    }));
}

/// 每条原始 ID 都返回一个默认绑定；历史的同名映射合并进默认绑定，避免两个开关
/// 控制同一个请求名。默认绑定不可删除，关闭不影响这一行的其他别名。
///
/// ── 能力位（`capabilities` / `capOverrides`）─────────────────
/// 每行带两个能力字段（管理页的「上下文 / 输出」与「能力」两列读它们）：
///   · `capabilities`：**生效值**（清单原值 + 用户覆盖，六项齐全，
///     `null` = 未声明 —— 与「不支持 / 0」区分开，用户编辑时要靠它分辨
///     「不知道」与「明确不支持」）；
///   · `capOverrides`：被用户覆盖的键（管理页据此给「已改」标记；
///     空数组 = 全部继承清单原值）。
/// 清单原值已由 `manifest_for_provider` 应用过覆盖，所以这里读到的就是生效值。
/// 某个 `(provider, target)` 还能不能在管理页上落到一行模型行。
///
/// 判据与 [`manage_view`] 把映射标成 `dangling` 的那条路径**同源**：行的来源是
/// [`managed_manifests`]（有可用账号的家），带 `provider` 的映射只挂在自己那家、
/// 旧版全局条目（provider 缺失）挂到任何承载 target 的家。
///
/// ── 用途：自映射（默认绑定）能不能删 ─────────────────────────
/// `POST /api/models/mappings/remove` 用它判断一条 `alias == target` 的默认绑定
/// 能不能删。默认绑定跟着模型行走，正常只能关、不能删；但**模型行已经不在了**
/// （上游把模型下线、那家被移除或没有可用账号）时，它的开关没有落点，删除是唯一
/// 出路 —— 管理页的「未挂载的模型映射」正是给这批条目留的入口（见 [`manage_view`]
/// 末尾的 dangling 分支）。这里与视图共用同一份「有没有行」的判据，免得出现
/// 「界面显示为未挂载、点删除却被后端拒掉」的死锁。
pub(crate) fn is_default_host_binding(
    store: &AccountStore,
    provider: Option<&str>,
    alias: &str,
    target: &str,
) -> bool {
    managed_manifests(store)
        .into_iter()
        .any(|(owner, manifest)| {
            provider.map_or(true, |provider| owner.eq_ignore_ascii_case(provider))
                && manifest.iter().any(|item| {
                    let id = model_id(item);
                    id == alias && id.eq_ignore_ascii_case(target)
                })
        })
}

pub fn manage_view(store: &AccountStore) -> Value {
    let rules = model_rules::shared();
    let mut models = Vec::new();
    let mut mappings = Vec::new();
    let mut providers = Vec::new();
    let mut attached = HashSet::new();
    // `(provider, id 小写)` 的出口去重（修复 #177 的兜底一层）。
    //
    // 各家的目录解析**应**在源头去重（如 Trae 的 `parse_catalog` 按
    // `config_name`），但上游形态随时可能变化、别家未必有同样的去重 —— 管理页
    // 是「清单的可视检查」，同 id 画出两行会连带下面那条默认映射也重复一条。
    // 这一层独立于源头：不管哪家目录出了脏数据，这里只认第一次出现的那条。
    let mut claimed: HashSet<(String, String)> = HashSet::new();
    // 按 target 小写预建映射索引，避免每个模型都线性扫描整份 mappings 表。
    let mut mappings_by_target: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, mapping) in rules.mappings.iter().enumerate() {
        mappings_by_target
            .entry(mapping.target.to_ascii_lowercase())
            .or_default()
            .push(index);
    }
    // 本视图里**真正出现了的家**（= 有可用账号的家）及其已构建的清单。悬空映射复用这份清单，
    // 不再在循环里反复调用 `manifest_for_provider`。
    let mut managed_manifests_map: HashMap<String, Vec<Value>> = HashMap::new();
    let pricing = crate::server::core::model_pricing::settings();
    let now_ms = crate::server::logging::now_ms();
    for (provider, mut manifest) in managed_manifests(store) {
        let provider_lower = provider.to_lowercase();
        manifest.sort_by_key(|item| !rules.default_enabled(&provider, &model_id(item)));
        let (remote, refreshed_at) = refresh_meta_for_provider(&provider);
        let source = if remote { "remote" } else { "builtin" };
        let count = manifest.iter().map(model_id).filter(|id| !id.is_empty())
            .map(|id| id.to_lowercase()).collect::<HashSet<_>>().len();
        providers.push(json!({
            "provider": provider,
            "providerLabel": super::super::label_of(&provider),
            "count": count,
            "source": if count == 0 { "none" } else { source },
            "refreshedAt": refreshed_at,
            "settingsAvailable": crate::server::core::plugin_host::provider_settings::available(&provider),
        }));
        for item in manifest.iter().cloned() {
            push_managed_model(
                &rules, &mappings_by_target, &pricing, now_ms, &mut models, &mut mappings, &mut attached, &mut claimed,
                &provider, source, refreshed_at, &manifest, item,
            );
        }
        managed_manifests_map.insert(provider_lower, manifest);
    }
    // 仅在真的存在「无归属家的旧版全局悬空映射」时懒构建一次全量提供商清单，并复用到所有全局悬空映射。
    let mut all_provider_manifests: Option<Vec<(String, Vec<Value>)>> = None;
    let mut custom_providers_cache: Option<std::sync::Arc<Vec<Value>>> = None;
    for (index, mapping) in rules.mappings.iter().enumerate() {
        if attached.contains(&index) { continue; }
        // 归属的家不在本视图里就跳过（见 `managed_manifests_map` 的说明）。旧版全局
        // 条目（provider 缺失）不属于任何一家，不受这条约束 —— 它是「对所有家生效」
        // 的遗留形态，没有「哪一家没出现」这回事。
        let owner_manifest = match mapping.provider.as_deref() {
            Some(provider) => match managed_manifests_map.get(&provider.to_lowercase()) {
                Some(manifest) => Some((provider, manifest.as_slice())),
                None => continue,
            },
            None => None,
        };
        let carried = match owner_manifest {
            Some((_, manifest)) => entry_id_in_manifest(manifest, &mapping.target).is_some(),
            None => {
                let manifests = all_provider_manifests.get_or_insert_with(|| {
                    all_provider_ids()
                        .into_iter()
                        .map(|provider| {
                            let manifest = managed_manifests_map
                                .get(&provider.to_lowercase())
                                .cloned()
                                .unwrap_or_else(|| manifest_for_provider(&provider));
                            (provider, manifest)
                        })
                        .collect()
                });
                let custom_list = custom_providers_cache
                    .get_or_insert_with(crate::server::core::custom_providers::shared_list);
                !providers_for_model_with(&rules, manifests, custom_list, &mapping.target).is_empty()
            }
        };
        let enabled = match owner_manifest {
            Some((provider, manifest)) => {
                rules.binding_enabled(provider, &mapping.alias, &mapping.target, manifest)
            }
            None => mapping.enabled,
        };
        mappings.push(json!({
            "alias": mapping.alias, "target": mapping.target, "provider": mapping.provider,
            "enabled": enabled, "reasoning": mapping.reasoning,
            "ownedBy": mapping.owned_by,
            "isDefault": mapping.alias == mapping.target,
            "dangling": true, "carried": carried,
        }));
    }
    // 模型标签：按 `provider:model` 从 `tags` 配置取绑定（与 /api/session 的 session_models 同口径）。
    for model in &mut models {
        if let Some(object) = model.as_object_mut() {
            let provider = object.get("provider").and_then(Value::as_str).unwrap_or("").to_string();
            let id = object.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let key = crate::server::config::tag_model_key(&provider, &id);
            object.insert(
                "tags".to_string(),
                Value::Array(
                    crate::server::config::tag_ids_for("models", &key)
                        .into_iter()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
    }
    json!({
        "models": models,
        "mappings": mappings,
        "providers": providers,
        "reasoningLevels": model_rules::REASONING_LEVELS,
        "autoEnableNewModels": rules.auto_enable_new_models,
        // models.dev 元数据的当前状态（`builtin` / `cache` / `network` + 生成
        // 时刻 + 条数）。它服务的是「这份档位/能力是什么时候的数据」这个问题 ——
        // 界面上那些档位来自哪一份、新不新，只能由这里回答。
        "modelsDev": model_meta::status(),
        "pricingSettings": crate::server::core::model_pricing::settings_view(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `from_raw` 收的是整份 config（它自己取 `modelRules` 键），所以包一层
    fn rules_with(mappings: Value) -> model_rules::ModelRules {
        let raw = json!({ "modelRules": { "mappings": mappings } });
        model_rules::ModelRules::from_raw(raw.as_object().expect("对象字面量"))
    }

    /// 一条展示名与别名逐字相同的上游条目（`space-bunny-alpha` 是实测命中的那个）
    fn manifest() -> Vec<Value> {
        vec![json!({ "id": "stealth/space-bunny-alpha", "name": "space-bunny-alpha" })]
    }

    /// 被关掉的映射别名不能进广告候选名。漏了这道过滤时，别名会经由
    /// `builtin_target` 的「展示名回落」绕开启停判定 —— 于是「关了映射，
    /// `/v1/models` 里却还在」（2026-10-03 实测复现）。
    #[test]
    fn disabled_mapping_alias_is_not_advertised() {
        let rules = rules_with(json!([
            { "alias": "space-bunny-alpha", "target": "stealth/space-bunny-alpha",
              "provider": "cline-free", "enabled": false }
        ]));
        let names = advertised_names(&rules, "cline-free", &manifest());
        assert!(
            !names.iter().any(|name| name == "space-bunny-alpha"),
            "关掉的别名不该出现在候选名里: {names:?}"
        );
        // 原生 id 不受影响（开关只管别名）
        assert!(names.iter().any(|name| name == "stealth/space-bunny-alpha"));
    }

    /// 开着的映射别名照旧进候选 —— 不能让这次修复把功能一起修没
    #[test]
    fn enabled_mapping_alias_is_advertised() {
        let rules = rules_with(json!([
            { "alias": "space-bunny-alpha", "target": "stealth/space-bunny-alpha",
              "provider": "cline-free", "enabled": true }
        ]));
        let names = advertised_names(&rules, "cline-free", &manifest());
        assert!(names.iter().any(|name| name == "space-bunny-alpha"));
    }

    /// 缺 `enabled` 键 = 开关功能上线前的历史条目 = 默认启用（升级不改行为）
    #[test]
    fn mapping_without_enabled_key_is_advertised() {
        let rules = rules_with(json!([
            { "alias": "space-bunny-alpha", "target": "stealth/space-bunny-alpha",
              "provider": "cline-free" }
        ]));
        let names = advertised_names(&rules, "cline-free", &manifest());
        assert!(names.iter().any(|name| name == "space-bunny-alpha"));
    }

    /// 别家的映射别名不该混进这一家的候选（provider 过滤仍在）
    #[test]
    fn other_providers_alias_is_not_included() {
        let rules = rules_with(json!([
            { "alias": "x-alias", "target": "stealth/space-bunny-alpha",
              "provider": "workbuddy", "enabled": true }
        ]));
        let names = advertised_names(&rules, "cline-free", &manifest());
        assert!(!names.iter().any(|name| name == "x-alias"));
    }

    #[test]
    fn case_only_alias_advertises_alias_casing_while_routing_both_cases() {
        let manifest = vec![json!({ "id": "Kimi-K3", "name": "Kimi-K3" })];
        let raw = json!({
            "modelRules": {
                "disabled": [{ "provider": "workbuddy", "id": "Kimi-K3" }],
                "mappings": [
                    { "alias": "kimi-k3", "target": "Kimi-K3", "provider": "workbuddy", "enabled": true, "reasoning": "high" }
                ]
            }
        });
        let rules = model_rules::ModelRules::from_raw(raw.as_object().expect("对象字面量"));
        let names = advertised_names(&rules, "workbuddy", &manifest);
        assert_eq!(names, vec!["kimi-k3".to_string()]);

        for requested in ["kimi-k3", "Kimi-K3", "KIMI-K3"] {
            let wire = builtin_target(&rules, "workbuddy", &manifest, requested)
                .expect("大小写不敏感路由都应命中 Kimi-K3");
            assert_eq!(wire.model, "Kimi-K3");
            assert_eq!(wire.reasoning.as_deref(), Some("high"));
        }

        // 切回默认启用、别名关闭时，对外仅展示默认大小写
        let raw_default = json!({
            "modelRules": {
                "mappings": [
                    { "alias": "Kimi-K3", "target": "Kimi-K3", "provider": "workbuddy", "enabled": true, "reasoning": "low" },
                    { "alias": "kimi-k3", "target": "Kimi-K3", "provider": "workbuddy", "enabled": false, "reasoning": "high" }
                ]
            }
        });
        let rules_default =
            model_rules::ModelRules::from_raw(raw_default.as_object().expect("对象字面量"));
        assert_eq!(
            advertised_names(&rules_default, "workbuddy", &manifest),
            vec!["Kimi-K3".to_string()]
        );
        let wire = builtin_target(&rules_default, "workbuddy", &manifest, "kimi-k3")
            .expect("默认启用时请求小写也应兼容路由");
        assert_eq!(wire.model, "Kimi-K3");
        assert_eq!(wire.reasoning.as_deref(), Some("low"));
    }

    #[test]
    fn sorts_models_by_base_model_name_keeping_same_model_variants_adjacent() {
        let mut items = vec![
            json!({ "id": "glm-4.6-air" }),
            json!({ "id": "glm-4.6" }),
            json!({ "id": "deepseek-ai/DeepSeek-V3" }),
            json!({ "id": "glm-4.6/智谱" }),
            json!({ "id": "glm-4.6-air/小浣熊" }),
            json!({ "id": "glm-4.6/小浣熊" }),
            json!({ "id": "deepseek-ai/DeepSeek-V3/小浣熊" }),
        ];
        let mut suffix_meta = HashMap::new();
        suffix_meta.insert(
            "glm-4.6/智谱".to_lowercase(),
            ("glm-4.6".to_string(), "智谱".to_string()),
        );
        suffix_meta.insert(
            "glm-4.6/小浣熊".to_lowercase(),
            ("glm-4.6".to_string(), "小浣熊".to_string()),
        );
        suffix_meta.insert(
            "glm-4.6-air/小浣熊".to_lowercase(),
            ("glm-4.6-air".to_string(), "小浣熊".to_string()),
        );
        suffix_meta.insert(
            "deepseek-ai/deepseek-v3/小浣熊".to_string(),
            ("deepseek-ai/deepseek-v3".to_string(), "小浣熊".to_string()),
        );

        sort_items_by_model_name(&mut items, &suffix_meta);

        let ids: Vec<String> = items.iter().map(model_id).collect();
        assert_eq!(
            ids,
            vec![
                "deepseek-ai/DeepSeek-V3",
                "deepseek-ai/DeepSeek-V3/小浣熊",
                "glm-4.6",
                "glm-4.6/小浣熊",
                "glm-4.6/智谱",
                "glm-4.6-air",
                "glm-4.6-air/小浣熊",
            ]
        );
    }
}
