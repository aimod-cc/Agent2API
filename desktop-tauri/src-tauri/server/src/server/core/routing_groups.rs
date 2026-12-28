//! 跨模型成员投影。运行时字段只存在于候选副本，不写入账号库。

use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::server::config::{self, RoutingGroup};
use super::{account_store::AccountStore, capability, custom_providers, key_scope::{self, KeyScope}, model_rules, models::model_id, providers, routing};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestNeeds {
    #[serde(default)] pub tools: bool,
    #[serde(default)] pub images: bool,
    #[serde(default)] pub video: bool,
}

impl RequestNeeds {
    pub fn from_body(body: &Value) -> Self {
        let mut needs = Self {
            tools: ["tools", "functions"].iter().any(|key| body.get(key).and_then(Value::as_array).is_some_and(|tools| !tools.is_empty())),
            ..Default::default()
        };
        for message in body.get("messages").and_then(Value::as_array).into_iter().flatten() {
            needs.tools |= matches!(message.get("role").and_then(Value::as_str), Some("tool" | "function"))
                || message.get("function_call").is_some()
                || message.get("tool_calls").and_then(Value::as_array).is_some_and(|calls| !calls.is_empty());
            for part in message.get("content").and_then(Value::as_array).into_iter().flatten() {
                match part.get("type").and_then(Value::as_str) {
                    Some("image_url" | "input_image" | "image") => needs.images = true,
                    Some("video_url" | "input_video" | "video") => needs.video = true,
                    _ => {},
                }
            }
        }
        needs
    }

    pub fn reason(&self, item: &Value) -> Option<String> {
        for (required, key, label) in [(self.tools, "supportsToolCall", "工具调用"),
            (self.images, "supportsImages", "图片输入"), (self.video, "supportsVideo", "视频输入")] {
            if required && item.get(key).and_then(Value::as_bool) != Some(true) {
                return Some(if item.get(key).and_then(Value::as_bool) == Some(false) {
                    format!("该模型不支持{label}，已跳过")
                } else { format!("该模型的{label}能力未声明，请先在模型管理中确认") });
            }
        }
        None
    }
}

fn manifest(provider: &str) -> Vec<Value> {
    if let Some(owner) = custom_providers::get(provider) {
        owner
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|item| {
                let mut enriched = custom_providers::enrich_model(&item).0;
                let id = model_id(&enriched);
                let effective = custom_providers::effective_protocol_of_provider(&owner, Some(&id));
                if effective == custom_providers::PROTOCOL_IMAGES
                    || effective == custom_providers::PROTOCOL_IMAGES_EDITS
                {
                    if let Some(map) = enriched.as_object_mut() {
                        map.insert("kind".into(), Value::String("image".into()));
                    }
                } else if effective == custom_providers::PROTOCOL_EMBEDDINGS {
                    if let Some(map) = enriched.as_object_mut() {
                        map.insert("kind".into(), Value::String("embedding".into()));
                    }
                } else if effective == custom_providers::PROTOCOL_RERANK {
                    if let Some(map) = enriched.as_object_mut() {
                        map.insert("kind".into(), Value::String("rerank".into()));
                    }
                } else if effective == custom_providers::PROTOCOL_DECISIONS
                    || effective == custom_providers::PROTOCOL_SYSTEMONE
                {
                    if let Some(map) = enriched.as_object_mut() {
                        map.insert("kind".into(), Value::String("decision".into()));
                    }
                } else if custom_providers::is_speech_protocol(&effective) {
                    if let Some(map) = enriched.as_object_mut() {
                        map.insert("kind".into(), Value::String("speech".into()));
                    }
                } else if custom_providers::is_transcription_protocol(&effective) {
                    if let Some(map) = enriched.as_object_mut() {
                        map.insert("kind".into(), Value::String("transcription".into()));
                    }
                }
                enriched
            })
            .collect()
    } else { providers::catalog::manifest_for_provider(provider) }
}

pub fn catalog_model(provider: &str, model: &str) -> Option<Value> {
    manifest(provider).into_iter().find(|item| model_id(item).eq_ignore_ascii_case(model))
}

pub fn choices(store: &AccountStore) -> Vec<Value> {
    let accounts = store.routing_snapshot();
    let rules = model_rules::shared();
    let mut ids: Vec<_> = accounts.accounts.iter().map(|account| routing::provider_of(account).to_string()).collect();
    ids.extend(providers::executable_provider_ids());
    ids.extend(custom_providers::list().iter().filter_map(|provider| provider.get("id").and_then(Value::as_str).map(str::to_string)));
    ids.sort(); ids.dedup();
    let mut result = Vec::new();
    for provider in ids {
        if !super::account_store::store_view::account_visible(&provider) { continue; }
        let custom_owner = custom_providers::get(&provider);
        let account_count = accounts.accounts.iter().filter(|account| routing::provider_of(account) == provider).count();
        let models = manifest(&provider);
        let mut seen = HashSet::new();
        for item in models {
            let model = model_id(&item);
            if model.is_empty() || !seen.insert(model.to_ascii_lowercase()) { continue; }
            if providers::images::model_is_image(&item)
                || providers::embeddings::model_is_embedding(&item)
                || providers::speech::model_is_speech(&item)
                || providers::transcription::model_is_transcription(&item)
                || providers::rerank::model_is_rerank(&item)
                || providers::decisions::model_is_decision(&item)
            {
                continue;
            }
            let enabled = model_enabled_with(&rules, custom_owner.as_ref(), &provider, &model);
            result.push(json!({ "provider": provider, "providerLabel": providers::label_of(&provider), "model": model,
                "name": item.get("name").and_then(Value::as_str).unwrap_or(&model), "capabilities": capability::effective(&item),
                "accountCount": account_count, "enabled": enabled }));
        }
    }
    result
}

pub fn candidate_key(member: &str, account: &str) -> String { format!("{member}\0{account}") }
pub fn account_key(key: &str) -> &str { key.split_once('\0').map(|(_, account)| account).unwrap_or(key) }
pub fn member_key(key: &str) -> Option<&str> { key.split_once('\0').map(|(member, _)| member) }
pub fn attempt_key(account: &Value) -> String {
    account.get("routingCandidateId").and_then(Value::as_str).unwrap_or_else(|| routing::account_id(account).unwrap_or("")).to_string()
}
pub fn candidate_model(account: &Value) -> Option<&str> { account.get("routingModel").and_then(Value::as_str) }
pub fn family_key(account: &Value) -> &str {
    account.get("routingMemberId").and_then(Value::as_str).unwrap_or_else(|| routing::provider_of(account))
}

#[derive(Clone, Default)]
pub struct GroupProjection {
    pub accounts: Vec<Value>,
    pub blocked: Vec<Value>,
}

fn provider_active(provider: &str) -> bool {
    super::account_store::store_view::account_visible(provider)
        && custom_providers::get(provider).map_or_else(|| providers::adapter::adapter_by_id(provider).is_some(), |owner| owner.get("enabled") != Some(&Value::Bool(false)))
}

pub fn project(group: &RoutingGroup, accounts: &[Value], needs: &RequestNeeds, scope: Option<&KeyScope>) -> GroupProjection {
    project_with_vision(group, accounts, needs, scope, None)
}

fn order_member_accounts(member: &config::RoutingMember, sorting: &super::account_order::AccountSorting) -> Vec<String> {
    let mut ordered = member.accounts.clone();
    if member.order_mode() == config::AccountOrderMode::FollowGroup {
        if let Some(group_order) = sorting.account_order.get(&member.provider) {
            let positions: HashMap<&str, usize> = group_order
                .iter()
                .enumerate()
                .map(|(index, id)| (id.as_str(), index))
                .collect();
            let original: HashMap<&str, usize> = member
                .accounts
                .iter()
                .enumerate()
                .map(|(index, id)| (id.as_str(), index))
                .collect();
            ordered.sort_by_key(|id| {
                (
                    positions.get(id.as_str()).copied().unwrap_or(usize::MAX),
                    original.get(id.as_str()).copied().unwrap_or(usize::MAX),
                )
            });
        }
    }
    ordered
}

fn resolve_member_account_ids(
    member: &config::RoutingMember,
    accounts: &[Value],
    sorting: &super::account_order::AccountSorting,
) -> Vec<String> {
    if member.account_scope() == config::MemberAccountScope::Selected {
        return order_member_accounts(member, sorting);
    }
    let excluded: HashSet<&str> = member.excluded_accounts.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for account in accounts {
        if routing::provider_of(account) != member.provider {
            continue;
        }
        let Some(id) = routing::account_id(account) else {
            continue;
        };
        if excluded.contains(id) || !seen.insert(id) {
            continue;
        }
        ids.push(id.to_string());
    }
    let group_positions: HashMap<&str, usize> = sorting
        .account_order
        .get(&member.provider)
        .map(|order| order.iter().enumerate().map(|(index, id)| (id.as_str(), index)).collect())
        .unwrap_or_default();
    let original: HashMap<String, usize> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.clone(), index))
        .collect();
    if member.order_mode() == config::AccountOrderMode::Manual {
        let manual_positions: HashMap<&str, usize> = member
            .accounts
            .iter()
            .enumerate()
            .map(|(index, id)| (id.as_str(), index))
            .collect();
        ids.sort_by_key(|id| {
            (
                manual_positions.get(id.as_str()).copied().unwrap_or(usize::MAX),
                group_positions.get(id.as_str()).copied().unwrap_or(usize::MAX),
                original.get(id.as_str()).copied().unwrap_or(usize::MAX),
            )
        });
    } else {
        ids.sort_by_key(|id| {
            (
                group_positions.get(id.as_str()).copied().unwrap_or(usize::MAX),
                original.get(id.as_str()).copied().unwrap_or(usize::MAX),
            )
        });
    }
    ids
}

fn custom_model_enabled(owner: &Value, model: &str) -> bool {
    owner
        .get("models")
        .and_then(Value::as_array)
        .and_then(|models| models.iter().find(|item| model_id(item).eq_ignore_ascii_case(model)))
        .is_none_or(|item| item.get("enabled") != Some(&Value::Bool(false)))
}

fn model_enabled_with(
    rules: &model_rules::ModelRules,
    custom_owner: Option<&Value>,
    provider: &str,
    model: &str,
) -> bool {
    match custom_owner {
        Some(owner) => custom_model_enabled(owner, model),
        None => rules.default_enabled(provider, model),
    }
}

fn member_block_reason(
    member: &config::RoutingMember,
    item: Option<&Value>,
    provider_is_active: bool,
    model_is_enabled: bool,
    needs: &RequestNeeds,
    scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>,
    group_model: &str,
    requested_model: Option<&str>,
) -> Option<String> {
    if !key_scope::allows_provider(scope, &member.provider) {
        return Some("网关 Key 不允许此提供商".to_string());
    }
    if !provider_is_active {
        return Some("提供商当前不可用".to_string());
    }
    let Some(item) = item else {
        return Some("模型已不在提供商目录中，配置保留但不参与转发".to_string());
    };
    if providers::images::model_is_image(item) {
        return Some("生图模型不能用于对话路由".to_string());
    }
    if providers::embeddings::model_is_embedding(item) {
        return Some("嵌入模型不能用于对话路由".to_string());
    }
    if providers::rerank::model_is_rerank(item) {
        return Some("重排模型不能用于对话路由".to_string());
    }
    if providers::decisions::model_is_decision(item) {
        return Some("决策模型不能用于对话路由".to_string());
    }
    if !model_is_enabled {
        // 模型管理里的「启用 / 映射」开关与自定义模型启停开关控制全局可见性；
        // 关掉后路由组也不应继续转发，同时保留成员配置便于随时重新打开。
        return Some("模型已在模型管理中关闭（启用/映射开关），配置保留但不参与转发".to_string());
    }
    let mut requirements = needs.clone();
    if vision.is_some_and(|settings| {
        settings.mode_for_request(group_model, &member.provider, &member.model).is_some()
            || requested_model.is_some_and(|model| {
                settings.mode_for_request(model, &member.provider, &member.model).is_some()
            })
    }) {
        requirements.images = false;
    }
    requirements.reason(item)
}

pub fn active_member_channels(store: &AccountStore, group: &RoutingGroup) -> Vec<(String, String)> {
    let snapshot = store.routing_snapshot();
    let rules = model_rules::shared();
    group.members.iter()
        .filter(|member| {
            member.included
                && provider_active(&member.provider)
                && model_enabled_with(&rules, custom_providers::get(&member.provider).as_ref(), &member.provider, &member.model)
                && snapshot.available_providers.contains(&member.provider)
                && member_has_enabled_account(member, &snapshot.accounts, None)
        })
        .filter_map(|member| {
            let item = catalog_model(&member.provider, &member.model)?;
            is_chat_model(&item).then(|| (member.provider.clone(), model_id(&item)))
        })
        .collect()
}

pub fn project_with_vision(group: &RoutingGroup, accounts: &[Value], needs: &RequestNeeds, scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>) -> GroupProjection {
    project_with_vision_for_model(group, accounts, needs, scope, vision, None)
}

/// `sources` 非空时把各 provider 目录里的全量对话模型展开成虚拟成员
/// （口径同 [`choices`]：过滤生图/嵌入/语音/转写/重排/决策，按 model_id 小写去重，
/// 账号范围 = 该 provider 全部账号）。返回空列表表示没有可展开的来源。
pub fn sources_to_virtual_members(group: &RoutingGroup) -> Vec<config::RoutingMember> {
    if group.sources.is_empty() {
        return Vec::new();
    }
    let rules = model_rules::shared();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<config::RoutingMember> = Vec::new();
    for source in &group.sources {
        let provider = source.provider.as_str();
        if !provider_active(provider) {
            continue;
        }
        let owner = custom_providers::get(provider);
        for item in manifest(provider) {
            let model = model_id(&item);
            if model.is_empty() || !seen.insert(model.to_ascii_lowercase()) {
                continue;
            }
            if providers::images::model_is_image(&item)
                || providers::embeddings::model_is_embedding(&item)
                || providers::speech::model_is_speech(&item)
                || providers::transcription::model_is_transcription(&item)
                || providers::rerank::model_is_rerank(&item)
                || providers::decisions::model_is_decision(&item) {
                continue;
            }
            if !model_enabled_with(&rules, owner.as_ref(), provider, &model) {
                continue;
            }
            // 虚拟成员 id 带 `src-` 前缀避免与手选成员撞；账号范围 = 该 provider 全部账号。
            let member_id = format!("src-{provider}-{model}");
            out.push(config::RoutingMember {
                id: member_id,
                provider: provider.to_string(),
                model: model.to_string(),
                included: true,
                accounts: Vec::new(),
                account_scope: Some(config::MemberAccountScope::All),
                excluded_accounts: Vec::new(),
                account_order_mode: None,
            });
        }
    }
    out
}

pub fn project_with_vision_for_model(group: &RoutingGroup, accounts: &[Value], needs: &RequestNeeds, scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>, requested_model: Option<&str>) -> GroupProjection {
    let mut result = GroupProjection::default();
    let account_refs: Vec<&Value> = accounts.iter().collect();
    let sorting = super::account_order::sorting_for_routing(&account_refs, crate::server::logging::now_ms());
    let by_id: HashMap<_, _> = accounts.iter().filter_map(|account| routing::account_id(account).map(|id| (id, account))).collect();
    let rules = model_rules::shared();
    // sources 非空时并入虚拟成员（手选与合成互斥，见 config::validate）。
    let virtual_members = sources_to_virtual_members(group);
    let member_refs: Vec<&config::RoutingMember> = group
        .members
        .iter()
        .chain(virtual_members.iter())
        .collect();
    let provider_ids: HashSet<String> = member_refs.iter().map(|member| member.provider.clone()).collect();
    let custom_owners: HashMap<String, Option<Value>> = provider_ids.iter().map(|id| (id.clone(), custom_providers::get(id))).collect();
    let manifests: HashMap<_, _> = provider_ids.into_iter().map(|id| { let items = manifest(&id); (id, items) }).collect();
    for member in member_refs.iter().filter(|member| member.included) {
        let item = manifests.get(&member.provider).and_then(|items| items.iter().find(|item| model_id(item).eq_ignore_ascii_case(&member.model))).cloned();
        let owner = custom_owners.get(&member.provider).and_then(|entry| entry.as_ref());
        let reason = member_block_reason(
            member,
            item.as_ref(),
            provider_active(&member.provider),
            model_enabled_with(&rules, owner, &member.provider, &member.model),
            needs,
            scope,
            vision,
            &group.model,
            requested_model,
        );
        let actual = item.as_ref().map(model_id).unwrap_or_else(|| member.model.clone());
        if let Some(reason) = reason {
            result.blocked.push(json!({ "id": member.id, "memberId": member.id, "provider": member.provider,
                "providerLabel": providers::label_of(&member.provider), "model": actual, "name": actual, "state": "unavailable", "reason": reason }));
            continue;
        }
        let ordered_ids = resolve_member_account_ids(member, accounts, &sorting);
        if ordered_ids.is_empty() {
            result.blocked.push(json!({ "id": member.id, "memberId": member.id, "provider": member.provider, "model": actual,
                "name": actual, "state": "excluded", "reason": "该成员没有参与账号" }));
        }
        for id in &ordered_ids {
            if !key_scope::allows_account(scope, id) {
                let name = by_id
                    .get(id.as_str())
                    .map(|account| routing::account_name(account, id))
                    .unwrap_or_else(|| id.clone());
                result.blocked.push(json!({ "id": id, "memberId": member.id, "provider": member.provider, "model": actual,
                    "name": name, "state": "unavailable", "reason": "网关 Key 不允许此账号" }));
                continue;
            }
            let Some(account) = by_id.get(id.as_str()).filter(|account| routing::provider_of(account) == member.provider) else {
                result.blocked.push(json!({ "id": id, "memberId": member.id, "provider": member.provider, "model": actual,
                    "name": id, "state": "unavailable", "reason": "参与账号已移除或不属于此提供商" }));
                continue;
            };
            let mut account = (*account).clone();
            account["routingCandidateId"] = candidate_key(&member.id, id).into();
            account["routingMemberId"] = member.id.clone().into();
            account["routingModel"] = actual.clone().into();
            account["routingPriority"] = result.accounts.len().into();
            result.accounts.push(account);
        }
    }
    result
}

pub fn validate_members(group: &RoutingGroup, old: Option<&RoutingGroup>, accounts: &[Value]) -> Result<(), String> {
    for member in &group.members {
        let previous = old.and_then(|group| group.members.iter().find(|item| item.id == member.id && item.provider == member.provider && item.model == member.model));
        match catalog_model(&member.provider, &member.model) {
            Some(item) if providers::images::model_is_image(&item) => return Err("对话路由组不能加入生图模型".into()),
            Some(item) if providers::embeddings::model_is_embedding(&item) => return Err("对话路由组不能加入嵌入模型".into()),
            Some(item) if providers::rerank::model_is_rerank(&item) => return Err("对话路由组不能加入重排模型".into()),
            Some(item) if providers::decisions::model_is_decision(&item) => return Err("对话路由组不能加入决策模型".into()),
            None if previous.is_none() => return Err(format!("提供商中找不到模型 {}，请刷新后重试", member.model)),
            _ => {},
        }
        for id in &member.accounts {
            if let Some(account) = accounts.iter().find(|account| routing::account_id(account) == Some(id)) {
                if routing::provider_of(account) != member.provider { return Err("参与账号不属于所选提供商".into()); }
            } else if !previous.is_some_and(|item| item.accounts.contains(id)) { return Err("参与账号不存在，请刷新后重试".into()); }
        }
        for id in &member.excluded_accounts {
            if let Some(account) = accounts.iter().find(|account| routing::account_id(account) == Some(id)) {
                if routing::provider_of(account) != member.provider { return Err("排除账号不属于所选提供商".into()); }
            } else if !previous.is_some_and(|item| item.excluded_accounts.contains(id)) { return Err("排除账号不存在，请刷新后重试".into()); }
        }
    }
    Ok(())
}

fn match_public_group<'a>(
    profiles: &'a config::RoutingProfiles,
    item: &Value,
    model: &str,
    directed: bool,
) -> Option<&'a config::RoutingGroup> {
    if is_chat_model(item) && !directed {
        profiles.group_for_model(model)
    } else {
        profiles.group_for_exact_model(model)
    }
}

pub fn append_public(store: &AccountStore, scope: Option<&KeyScope>, data: &mut Vec<Value>) {
    let accounts = store.routing_snapshot();
    let profiles = config::routing_profiles();
    let rules = model_rules::shared();
    let mut entries = HashMap::new();
    for group in profiles.groups.values() {
        if !key_scope::allows_routing_group(scope, &group.id, &group.model) { continue; }
        let members: Vec<_> = group.members.iter().filter(|member| member.included && key_scope::allows_provider(scope, &member.provider)
            && provider_active(&member.provider)
            && model_enabled_with(&rules, custom_providers::get(&member.provider).as_ref(), &member.provider, &member.model)
            && accounts.available_providers.contains(&member.provider) && member_has_enabled_account(member, &accounts.accounts, scope))
            .filter_map(|member| catalog_model(&member.provider, &member.model))
            .filter(is_chat_model)
            .collect();
        if members.is_empty() { continue; }
        let owned_by = crate::server::core::models::resolve_owned_by(
            &group.model,
            group.owned_by.as_deref(),
            "routing-group",
        );
        let mut item = json!({ "id": group.model, "name": group.name, "object": "model", "owned_by": owned_by, "kind": "chat", "routing_group": true });
        for (key, public) in [("supportsToolCall", "supports_tool_call"), ("supportsImages", "supports_images"),
            ("supportsVideo", "supports_video"), ("supportsReasoning", "supports_reasoning")] {
            item[public] = members.iter().all(|item| item.get(key).and_then(Value::as_bool) == Some(true)).into();
        }
        for (key, public) in [("maxInputTokens", "max_input_tokens"), ("maxOutputTokens", "max_output_tokens")] {
            let values: Option<Vec<u64>> = members
                .iter()
                .map(|item| {
                    item.get(key)
                        .and_then(|value| capability::normalize_value(key, value))
                        .and_then(|value| value.as_u64())
                })
                .collect();
            if let Some(min) = values.and_then(|vals| vals.into_iter().min()) {
                item[public] = Value::from(min);
            }
        }
        let mut modalities = vec!["text"];
        if item["supports_images"] == true { modalities.push("image"); }
        if item["supports_video"] == true { modalities.push("video"); }
        item["input_modalities"] = json!(modalities);
        item["created"] = 0.into();
        item["is_default"] = false.into();
        entries.insert(group.id.clone(), item);
    }
    // 已有目录名称被重定向后，能力声明也必须来自实际路由组。
    // 与 pipeline.rs 对齐：定向「模型名/供应商名」（或旧前缀）条目只匹配精确路由组，
    // 防止宽泛的前缀/包含规则（如 glm-*）把后缀模型误劫持或从 /v1/models 删除。
    data.retain_mut(|item| {
        let model = model_id(item);
        let directed = crate::server::core::providers::catalog::split_provider_prefixed_model(&model).is_some();
        let group = match_public_group(&profiles, item, &model, directed);
        let Some(group) = group else { return true; };
        let Some(entry) = entries.get(&group.id) else { return false; };
        if !key_scope::allows_routing_group(scope, &group.id, &model) { return false; }
        *item = entry.clone();
        item["id"] = model.into();
        true
    });
    for group in profiles.groups.values() {
        let Some(entry) = entries.get(&group.id) else { continue; };
        let names = std::iter::once(group.model.as_str()).chain(group.exact_aliases());
        for name in names {
            if !key_scope::allows_routing_group(scope, &group.id, name)
                || profiles.group_for_exact_model(name).is_none_or(|selected| selected.id != group.id)
                || data.iter().any(|item| model_id(item).eq_ignore_ascii_case(name)) { continue; }
            let mut item = entry.clone();
            item["id"] = name.into();
            data.push(item);
        }
    }
}

fn member_has_enabled_account<A: std::borrow::Borrow<Value>>(
    member: &config::RoutingMember,
    accounts: &[A],
    scope: Option<&KeyScope>,
) -> bool {
    if member.account_scope() == config::MemberAccountScope::All {
        return accounts.iter().any(|entry| {
            let account = entry.borrow();
            routing::provider_of(account) == member.provider
                && account.get("enabled") != Some(&Value::Bool(false))
                && routing::account_id(account).is_some_and(|id| {
                    !member.excluded_accounts.iter().any(|excluded| excluded == id)
                        && key_scope::allows_account(scope, id)
                })
        });
    }
    member.accounts.iter().any(|id| {
        key_scope::allows_account(scope, id)
            && accounts.iter().any(|entry| {
                let account = entry.borrow();
                routing::account_id(account) == Some(id)
                    && routing::provider_of(account) == member.provider
                    && account.get("enabled") != Some(&Value::Bool(false))
            })
    })
}

fn is_chat_model(item: &Value) -> bool {
    !providers::images::model_is_image(item)
        && !providers::embeddings::model_is_embedding(item)
        && !providers::rerank::model_is_rerank(item)
        && !providers::decisions::model_is_decision(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_expand_to_virtual_members_deduped_by_lowercase_model_id() {
        // 判据 1：sources 非空 → 展开成虚拟成员，口径同 choices()（过滤非对话类型、按 model_id 小写去重、
        // 账号范围 = 该 provider 全部账号）。这里 provider_active 走的是真实 catalog，
        // 所以挑一个测试里真实存在的 provider 来断言结构，不依赖具体模型数。
        let group = config::RoutingGroup {
            id: "g-src".into(),
            name: "G".into(),
            model: "g-auto".into(),
            description: String::new(),
            owned_by: None,
            matchers: Vec::new(),
            strategy: "order".into(),
            sticky: "auto".into(),
            priority: None,
            sources: vec![
                config::ProviderSource { provider: "workbuddy".into() },
                config::ProviderSource { provider: "workbuddy".into() }, // 重复 provider 不报错（validate 已拦），展开去重
            ],
            members: Vec::new(),
        };
        let virtuals = sources_to_virtual_members(&group);
        // 重复 provider 只展开一次（provider_active 命中后遍历 catalog 一次即可，
        // 但我们的实现会对每个 source 各遍历一遍 —— 用去重断言保证结果里同一 model 只出现一次）
        let mut seen: HashSet<String> = HashSet::new();
        for member in &virtuals {
            // 虚拟成员 id 一律带 `src-` 前缀、账号范围 = All（全部账号）
            assert!(member.id.starts_with("src-"), "{:?}", member.id);
            assert!(member.included);
            assert!(matches!(member.account_scope, Some(config::MemberAccountScope::All)));
            assert!(member.accounts.is_empty());
            let model_key = member.model.to_ascii_lowercase();
            assert!(seen.insert(model_key.clone()), "同一 model 重复展开：{model_key}");
        }
        // 空 sources → 空展开（手选成员组不受影响）
        let plain = config::RoutingGroup {
            sources: Vec::new(),
            members: vec![config::RoutingMember {
                id: "m1".into(),
                provider: "workbuddy".into(),
                model: "gpt-x".into(),
                included: true,
                accounts: vec!["a1".into()],
                account_scope: None,
                excluded_accounts: Vec::new(),
                account_order_mode: None,
            }],
            ..group
        };
        assert!(sources_to_virtual_members(&plain).is_empty());
    }

    #[test]
    fn group_member_follows_provider_order_by_default_and_respects_manual_mode() {
        let accounts = vec![
            json!({ "id": "a2", "provider": "demo", "priority": 100 }),
            json!({ "id": "a3", "provider": "demo", "priority": 200 }),
            json!({ "id": "a1", "provider": "demo", "priority": 300 }),
        ];
        let sorting = super::super::account_order::sorting(&accounts, 1_700_000_000_000);
        let follow = config::RoutingMember {
            id: "m1".into(),
            provider: "demo".into(),
            model: "demo-model".into(),
            included: true,
            accounts: vec!["a1".into(), "a2".into(), "missing".into()],
            account_scope: None,
            excluded_accounts: Vec::new(),
            account_order_mode: None,
        };
        assert_eq!(order_member_accounts(&follow, &sorting), vec!["a2", "a1", "missing"]);

        let manual = config::RoutingMember {
            account_order_mode: Some(config::AccountOrderMode::Manual),
            ..follow
        };
        assert_eq!(order_member_accounts(&manual, &sorting), vec!["a1", "a2", "missing"]);
    }

    #[test]
    fn model_enabled_respects_model_rules_and_custom_provider_switches() {
        let disabled = model_rules::ModelRules::from_raw(json!({
            "modelRules": {
                "disabled": [{ "provider": "demo", "id": "m-off" }],
                "mappings": [{ "alias": "m-map-off", "target": "m-map-off", "provider": "demo", "enabled": false }]
            }
        }).as_object().unwrap());
        assert!(model_enabled_with(&disabled, None, "demo", "m-on"));
        assert!(!model_enabled_with(&disabled, None, "demo", "m-off"));
        assert!(!model_enabled_with(&disabled, None, "demo", "m-map-off"));

        let custom = json!({
            "id": "custom-demo",
            "models": [
                { "id": "c-on", "enabled": true },
                { "id": "c-off", "enabled": false },
                { "id": "c-legacy" }
            ]
        });
        let empty = model_rules::ModelRules::from_raw(&serde_json::Map::new());
        assert!(model_enabled_with(&empty, Some(&custom), "custom-demo", "c-on"));
        assert!(!model_enabled_with(&empty, Some(&custom), "custom-demo", "c-off"));
        assert!(model_enabled_with(&empty, Some(&custom), "custom-demo", "c-legacy"));

        let member = config::RoutingMember {
            id: "m1".into(),
            provider: "demo".into(),
            model: "m-off".into(),
            included: true,
            accounts: vec!["a1".into()],
            account_scope: None,
            excluded_accounts: Vec::new(),
            account_order_mode: None,
        };
        let item = json!({ "id": "m-off" });
        let blocked = member_block_reason(&member, Some(&item), true, false, &RequestNeeds::default(), None, None, "", None);
        assert_eq!(blocked.as_deref(), Some("模型已在模型管理中关闭（启用/映射开关），配置保留但不参与转发"));
        assert_eq!(member_block_reason(&member, Some(&item), true, true, &RequestNeeds::default(), None, None, "", None), None);
        assert_eq!(
            member_block_reason(&member, None, true, false, &RequestNeeds::default(), None, None, "", None).as_deref(),
            Some("模型已不在提供商目录中，配置保留但不参与转发")
        );
    }

    #[test]
    fn member_block_reason_relaxes_images_for_public_group_and_requested_alias() {
        let member = config::RoutingMember {
            id: "m1".into(),
            provider: "demo".into(),
            model: "text-only".into(),
            included: true,
            accounts: vec!["a1".into()],
            account_scope: None,
            excluded_accounts: Vec::new(),
            account_order_mode: None,
        };
        let item = json!({ "id": "text-only", "supportsImages": false });
        let needs = RequestNeeds { images: true, ..Default::default() };
        let vision = config::vision_compat::VisionSettings {
            enabled: true,
            rules: vec![config::vision_compat::VisionRule {
                enabled: true,
                models: vec![config::vision_compat::ModelRef::public("my-group")],
                mode: config::vision_compat::Mode::Assist,
                ..config::vision_compat::VisionRule::default()
            }],
            ..config::vision_compat::VisionSettings::default()
        };
        assert_eq!(
            member_block_reason(&member, Some(&item), true, true, &needs, None, Some(&vision), "my-group", None),
            None
        );
        assert_eq!(
            member_block_reason(&member, Some(&item), true, true, &needs, None, Some(&vision), "other-group", Some("my-group")),
            None
        );
        assert!(
            member_block_reason(&member, Some(&item), true, true, &needs, None, Some(&vision), "other-group", Some("other-alias")).is_some()
        );
    }

    #[test]
    fn key_scope_account_filter_and_routing_group_binding_work_independently() {
        let scope_group_only = KeyScope::from_allowlists_full(
            &[],
            &[],
            &["grp-1".into()],
            &[],
        );
        assert!(scope_group_only.is_restricted());
        assert!(scope_group_only.allows_routing_group("grp-1", "any-renamed-model"));
        assert!(!scope_group_only.allows_routing_group("grp-2", "other-model"));
        assert!(!scope_group_only.allows_model("gpt-4o"));

        let scope_acct = KeyScope::from_allowlists_full(
            &[],
            &["acct-1".into()],
            &[],
            &[],
        );
        assert!(scope_acct.is_restricted());
        assert!(scope_acct.allows_account("acct-1"));
        assert!(!scope_acct.allows_account("acct-2"));
        assert!(!scope_acct.allows_account(""));
        assert!(scope_acct.allows_model("gpt-4o"));
    }

    #[test]
    fn member_all_scope_auto_includes_new_accounts_and_respects_exclusions_and_order() {
        let accounts = vec![
            json!({ "id": "a2", "provider": "demo", "priority": 100, "enabled": true }),
            json!({ "id": "a3", "provider": "demo", "priority": 200, "enabled": true }),
            json!({ "id": "a1", "provider": "demo", "priority": 300, "enabled": true }),
            json!({ "id": "a4", "provider": "demo", "priority": 400, "enabled": true }),
            json!({ "id": "other-1", "provider": "other", "priority": 50, "enabled": true }),
        ];
        let sorting = super::super::account_order::sorting(&accounts, 1_700_000_000_000);
        let all_follow = config::RoutingMember {
            id: "m-all".into(),
            provider: "demo".into(),
            model: "demo-model".into(),
            included: true,
            accounts: Vec::new(),
            account_scope: Some(config::MemberAccountScope::All),
            excluded_accounts: vec!["a3".into()],
            account_order_mode: None,
        };
        assert_eq!(
            resolve_member_account_ids(&all_follow, &accounts, &sorting),
            vec!["a2", "a1", "a4"]
        );

        let all_manual = config::RoutingMember {
            accounts: vec!["a1".into(), "a2".into()],
            account_order_mode: Some(config::AccountOrderMode::Manual),
            ..all_follow.clone()
        };
        assert_eq!(
            resolve_member_account_ids(&all_manual, &accounts, &sorting),
            vec!["a1", "a2", "a4"]
        );

        // Enabled check for public catalog respects excluded_accounts and enabled flag
        let disabled_only = vec![
            json!({ "id": "a1", "provider": "demo", "enabled": false }),
            json!({ "id": "a3", "provider": "demo", "enabled": true }),
        ];
        assert!(!member_has_enabled_account(&all_follow, &disabled_only, None));
        let with_new_enabled = vec![
            json!({ "id": "a1", "provider": "demo", "enabled": false }),
            json!({ "id": "a3", "provider": "demo", "enabled": true }),
            json!({ "id": "a5", "provider": "demo", "enabled": true }),
        ];
        assert!(member_has_enabled_account(&all_follow, &with_new_enabled, None));
    }

    #[test]
    fn member_legacy_none_scope_defaults_to_selected_list() {
        let accounts = vec![
            json!({ "id": "a1", "provider": "demo", "priority": 100, "enabled": true }),
            json!({ "id": "a2", "provider": "demo", "priority": 200, "enabled": true }),
        ];
        let sorting = super::super::account_order::sorting(&accounts, 1_700_000_000_000);
        let legacy = config::RoutingMember {
            id: "m-legacy".into(),
            provider: "demo".into(),
            model: "demo-model".into(),
            included: true,
            accounts: vec!["a1".into()],
            account_scope: None,
            excluded_accounts: Vec::new(),
            account_order_mode: None,
        };
        assert_eq!(legacy.account_scope(), config::MemberAccountScope::Selected);
        assert_eq!(resolve_member_account_ids(&legacy, &accounts, &sorting), vec!["a1"]);
    }

    #[test]
    fn directed_suffixed_model_ignores_prefix_routing_group_in_public_listing() {
        let mut profiles = config::RoutingProfiles::default();
        profiles.groups.insert(
            "glm-prefix".into(),
            config::RoutingGroup {
                id: "glm-prefix".into(),
                name: "GLM Prefix Group".into(),
                model: "glm-group".into(),
                description: String::new(),
                owned_by: None,
                matchers: vec![config::routing_groups::ModelMatcher {
                    mode: config::routing_groups::ModelMatchMode::Prefix,
                    pattern: "glm-".into(),
                }],
                strategy: "order".into(),
                sticky: "off".into(),
                priority: None,
                sources: Vec::new(),
                members: Vec::new(),
            },
        );
        let item = json!({ "id": "glm-4.6/小浣熊", "object": "model" });
        assert!(match_public_group(&profiles, &item, "glm-4.6/小浣熊", true).is_none());
        assert!(match_public_group(&profiles, &item, "glm-4.6", false).is_some());
    }
}
