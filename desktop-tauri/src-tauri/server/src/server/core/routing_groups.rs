//! 跨模型成员投影。运行时字段只存在于候选副本，不写入账号库。

use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::server::config::{self, RoutingGroup};
use super::{account_store::AccountStore, capability, custom_providers, key_scope::{self, KeyScope}, model_rules, models::model_id, providers, routing};

mod bindings;
pub use bindings::ResolvedMember;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestNeeds {
    #[serde(default)] pub tools: bool,
    #[serde(default)] pub images: bool,
    #[serde(default)] pub video: bool,
    #[serde(default)] pub tool_chars: Option<usize>,
    #[serde(default)] pub web_tool_prompt_chars: Option<usize>,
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
        if needs.tools {
            if let Some(chars) = crate::server::core::upstream::web_tools::estimate_request_chars(body) {
                needs.tool_chars = (chars.tool_chars > 0).then_some(chars.tool_chars);
                needs.web_tool_prompt_chars = chars.prompt_chars;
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
        if self.tools {
            let mode = item.get("toolCallingMode").and_then(Value::as_str);
            let emulated = mode == Some("emulated")
                || (mode != Some("disabled") && crate::server::config::web_tools::enabled());
            if emulated {
                if let Some(profile) = crate::server::core::upstream::web_tools::Profile::from_model(item) {
                    let limit = profile.max_prompt_chars();
                    if let Some(chars) = self.tool_chars.filter(|&chars| chars > limit) {
                        return Some(format!(
                            "工具声明约 {chars} 字符超出该成员网页工具预算 {limit}，已顺延"
                        ));
                    }
                    if let Some(chars) = self.web_tool_prompt_chars.filter(|&chars| chars > limit) {
                        return Some(format!(
                            "网页工具请求约 {chars} 字符超出该成员预算 {limit}，已顺延"
                        ));
                    }
                }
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

pub fn resolve_member(provider: &str, model: &str) -> Option<ResolvedMember> {
    let rules = model_rules::shared();
    let owner = custom_providers::get(provider);
    let items = manifest(provider);
    bindings::resolve_member_with(&rules, owner.as_ref(), &items, provider, model)
}

pub fn choices(store: &AccountStore) -> Vec<Value> {
    bindings::member_choices(store)
}

pub fn raw_choices(store: &AccountStore) -> Vec<Value> {
    bindings::raw_choices(store)
}

pub fn candidate_key(member: &str, account: &str) -> String { format!("{member}\0{account}") }
pub fn account_key(key: &str) -> &str { key.split_once('\0').map(|(_, account)| account).unwrap_or(key) }
pub fn member_key(key: &str) -> Option<&str> { key.split_once('\0').map(|(member, _)| member) }
pub fn attempt_key(account: &Value) -> String {
    account.get("routingCandidateId").and_then(Value::as_str).unwrap_or_else(|| routing::account_id(account).unwrap_or("")).to_string()
}
pub fn candidate_member_id(account: &Value) -> Option<&str> { account.get("routingMemberId").and_then(Value::as_str) }
pub fn candidate_model(account: &Value) -> Option<&str> { account.get("routingModel").and_then(Value::as_str) }
pub fn candidate_member_model(account: &Value) -> Option<&str> { account.get("routingMemberModel").and_then(Value::as_str) }
pub fn candidate_reasoning(account: &Value) -> Option<&str> {
    account.get("routingReasoning").and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}
pub fn candidate_service_tier(account: &Value) -> Option<&str> {
    account.get("routingServiceTier").and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}
pub fn candidate_cache_model(account: &Value) -> Option<&str> {
    candidate_member_model(account).or_else(|| candidate_model(account))
}
pub fn candidate_wire_target(account: &Value, provider_id: &str) -> Option<providers::catalog::WireTarget> {
    let model = candidate_model(account)?;
    if candidate_member_id(account).is_some() {
        Some(providers::catalog::WireTarget {
            model: model.to_string(),
            reasoning: candidate_reasoning(account).map(str::to_string),
        })
    } else {
        Some(providers::catalog::direct_wire_target_for_provider(model, provider_id))
    }
}
pub fn candidate_custom_binding(account: &Value) -> Option<custom_providers::ResolvedBinding> {
    if candidate_member_id(account).is_none() {
        return None;
    }
    let model = candidate_model(account)?;
    Some(custom_providers::ResolvedBinding {
        model: model.to_string(),
        reasoning: candidate_reasoning(account).map(str::to_string),
        service_tier: candidate_service_tier(account).map(str::to_string),
    })
}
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

fn member_block_reason(
    member: &config::RoutingMember,
    resolved: Option<&ResolvedMember>,
    active_aliases: &[String],
    provider_is_active: bool,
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
    let Some(resolved) = resolved else {
        return Some("模型或映射已不在提供商目录中，配置保留但不参与转发".to_string());
    };
    if let Some(reason) = bindings::non_chat_block_reason(&resolved.item) {
        return Some(reason.to_string());
    }
    if !resolved.enabled {
        // 模型管理里的「启用 / 映射」开关与自定义模型启停开关控制该绑定可见性；
        // 关掉后路由组不应继续转发，同时保留成员配置便于随时重新打开。
        let mut reason = "模型已在模型管理中关闭（启用/映射开关），配置保留但不参与转发".to_string();
        if !resolved.is_alias && !active_aliases.is_empty() {
            reason.push_str("；可改选已启用的映射别名：");
            reason.push_str(&active_aliases.join("、"));
        }
        return Some(reason);
    }
    let mut requirements = needs.clone();
    if vision.is_some_and(|settings| {
        settings.mode_for_request(group_model, &member.provider, &resolved.upstream_model).is_some()
            || settings.mode_for_request(group_model, &member.provider, &member.model).is_some()
            || requested_model.is_some_and(|model| {
                settings.mode_for_request(model, &member.provider, &resolved.upstream_model).is_some()
                    || settings.mode_for_request(model, &member.provider, &member.model).is_some()
            })
    }) {
        requirements.images = false;
    }
    requirements.reason(&resolved.item)
}

pub fn active_member_channels(store: &AccountStore, group: &RoutingGroup) -> Vec<(String, String)> {
    let snapshot = store.routing_snapshot();
    let rules = model_rules::shared();
    group.members.iter()
        .filter(|member| {
            member.included
                && provider_active(&member.provider)
                && snapshot.available_providers.contains(&member.provider)
                && member_has_enabled_account(member, &snapshot.accounts, None)
        })
        .filter_map(|member| {
            let owner = custom_providers::get(&member.provider);
            let items = manifest(&member.provider);
            let resolved = bindings::resolve_member_with(&rules, owner.as_ref(), &items, &member.provider, &member.model)?;
            (resolved.enabled && bindings::is_chat_model(&resolved.item))
                .then(|| (member.provider.clone(), resolved.upstream_model))
        })
        .collect()
}

pub fn project_with_vision(group: &RoutingGroup, accounts: &[Value], needs: &RequestNeeds, scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>) -> GroupProjection {
    project_with_vision_for_model(group, accounts, needs, scope, vision, None)
}

pub fn project_with_vision_for_model(group: &RoutingGroup, accounts: &[Value], needs: &RequestNeeds, scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>, requested_model: Option<&str>) -> GroupProjection {
    let rules = model_rules::shared();
    let provider_ids: HashSet<String> = group.members.iter().map(|member| member.provider.clone()).collect();
    let custom_owners: HashMap<String, Option<Value>> = provider_ids.iter().map(|id| (id.clone(), custom_providers::get(id))).collect();
    let manifests: HashMap<_, _> = provider_ids.into_iter().map(|id| { let items = manifest(&id); (id, items) }).collect();
    project_with_sources(group, accounts, needs, scope, vision, requested_model, &rules, &custom_owners, &manifests, provider_active)
}

#[allow(clippy::too_many_arguments)]
fn project_with_sources(
    group: &RoutingGroup,
    accounts: &[Value],
    needs: &RequestNeeds,
    scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>,
    requested_model: Option<&str>,
    rules: &model_rules::ModelRules,
    custom_owners: &HashMap<String, Option<Value>>,
    manifests: &HashMap<String, Vec<Value>>,
    is_active: impl Fn(&str) -> bool,
) -> GroupProjection {
    let mut result = GroupProjection::default();
    let account_refs: Vec<&Value> = accounts.iter().collect();
    let sorting = super::account_order::sorting_for_routing(&account_refs, crate::server::logging::now_ms());
    let by_id: HashMap<_, _> = accounts.iter().filter_map(|account| routing::account_id(account).map(|id| (id, account))).collect();
    for member in group.members.iter().filter(|member| member.included) {
        let owner = custom_owners.get(&member.provider).and_then(|entry| entry.as_ref());
        let items = manifests.get(&member.provider).map(Vec::as_slice).unwrap_or(&[]);
        let resolved = bindings::resolve_member_with(rules, owner, items, &member.provider, &member.model);
        let active_aliases = match resolved.as_ref() {
            Some(entry) if !entry.enabled && !entry.is_alias => {
                bindings::active_aliases_for_target(rules, owner, items, &member.provider, &entry.upstream_model)
            }
            _ => Vec::new(),
        };
        let reason = member_block_reason(
            member,
            resolved.as_ref(),
            &active_aliases,
            is_active(&member.provider),
            needs,
            scope,
            vision,
            &group.model,
            requested_model,
        );
        let display = resolved.as_ref().map(|entry| entry.display_model.clone()).unwrap_or_else(|| member.model.clone());
        let target_model = resolved.as_ref().filter(|entry| entry.is_alias).map(|entry| entry.upstream_model.clone());
        let push_blocked = |blocked: &mut Vec<Value>, id: &str, name: &str, state: &str, reason: &str| {
            let mut row = json!({
                "id": id,
                "memberId": member.id,
                "provider": member.provider,
                "providerLabel": providers::label_of(&member.provider),
                "model": display,
                "name": name,
                "state": state,
                "reason": reason,
            });
            if let Some(target) = &target_model {
                row["targetModel"] = target.clone().into();
            }
            blocked.push(row);
        };
        if let Some(reason) = reason {
            push_blocked(&mut result.blocked, &member.id, &display, "unavailable", &reason);
            continue;
        }
        let Some(resolved) = resolved else { continue; };
        let ordered_ids = resolve_member_account_ids(member, accounts, &sorting);
        if ordered_ids.is_empty() {
            push_blocked(&mut result.blocked, &member.id, &display, "excluded", "该成员没有参与账号");
        }
        for id in &ordered_ids {
            if !key_scope::allows_account(scope, id) {
                let name = by_id
                    .get(id.as_str())
                    .map(|account| routing::account_name(account, id))
                    .unwrap_or_else(|| id.clone());
                push_blocked(&mut result.blocked, id, &name, "unavailable", "网关 Key 不允许此账号");
                continue;
            }
            let Some(account) = by_id.get(id.as_str()).filter(|account| routing::provider_of(account) == member.provider) else {
                push_blocked(&mut result.blocked, id, id, "unavailable", "参与账号已移除或不属于此提供商");
                continue;
            };
            let mut account = (*account).clone();
            account["routingCandidateId"] = candidate_key(&member.id, id).into();
            account["routingMemberId"] = member.id.clone().into();
            account["routingModel"] = resolved.upstream_model.clone().into();
            account["routingMemberModel"] = resolved.display_model.clone().into();
            if let Some(level) = &resolved.reasoning {
                account["routingReasoning"] = level.clone().into();
            }
            if let Some(tier) = &resolved.service_tier {
                account["routingServiceTier"] = tier.clone().into();
            }
            account["routingPriority"] = result.accounts.len().into();
            result.accounts.push(account);
        }
    }
    result
}

pub fn validate_members(group: &RoutingGroup, old: Option<&RoutingGroup>, accounts: &[Value]) -> Result<(), String> {
    let rules = model_rules::shared();
    for member in &group.members {
        let previous = old.and_then(|group| group.members.iter().find(|item| item.id == member.id && item.provider == member.provider && item.model == member.model));
        let owner = custom_providers::get(&member.provider);
        let items = manifest(&member.provider);
        match bindings::resolve_member_with(&rules, owner.as_ref(), &items, &member.provider, &member.model) {
            Some(resolved) => {
                if let Some(reason) = bindings::non_chat_block_reason(&resolved.item) {
                    return Err(format!("对话路由组不能加入{}", reason.replace("不能用于对话路由", "")));
                }
            }
            None if previous.is_none() => return Err(format!("提供商中找不到模型或映射 {}，请刷新后重试", member.model)),
            None => {},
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
    let mut custom_owners = HashMap::new();
    let mut manifests = HashMap::new();
    let mut entries = HashMap::new();
    for group in profiles.groups.values() {
        if !key_scope::allows_routing_group(scope, &group.id, &group.model) { continue; }
        let members: Vec<_> = group.members.iter().filter(|member| member.included && key_scope::allows_provider(scope, &member.provider)
            && provider_active(&member.provider)
            && accounts.available_providers.contains(&member.provider) && member_has_enabled_account(member, &accounts.accounts, scope))
            .filter_map(|member| {
                let owner = custom_owners.entry(member.provider.clone()).or_insert_with(|| custom_providers::get(&member.provider));
                let items = manifests.entry(member.provider.clone()).or_insert_with(|| manifest(&member.provider));
                let resolved = bindings::resolve_member_with(&rules, owner.as_ref(), items, &member.provider, &member.model)?;
                (resolved.enabled && bindings::is_chat_model(&resolved.item)).then_some(resolved.item)
            })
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
    bindings::is_chat_model(item)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let demo_manifest = vec![
            json!({ "id": "m-on" }),
            json!({ "id": "m-off" }),
            json!({ "id": "m-map-off" }),
        ];
        assert!(bindings::resolve_member_with(&disabled, None, &demo_manifest, "demo", "m-on").unwrap().enabled);
        assert!(!bindings::resolve_member_with(&disabled, None, &demo_manifest, "demo", "m-off").unwrap().enabled);
        assert!(!bindings::resolve_member_with(&disabled, None, &demo_manifest, "demo", "m-map-off").unwrap().enabled);

        let custom = json!({
            "id": "custom-demo",
            "models": [
                { "id": "c-on", "enabled": true },
                { "id": "c-off", "enabled": false },
                { "id": "c-legacy" }
            ]
        });
        let custom_manifest = vec![
            json!({ "id": "c-on" }),
            json!({ "id": "c-off" }),
            json!({ "id": "c-legacy" }),
        ];
        let empty = model_rules::ModelRules::from_raw(&serde_json::Map::new());
        assert!(bindings::resolve_member_with(&empty, Some(&custom), &custom_manifest, "custom-demo", "c-on").unwrap().enabled);
        assert!(!bindings::resolve_member_with(&empty, Some(&custom), &custom_manifest, "custom-demo", "c-off").unwrap().enabled);
        assert!(bindings::resolve_member_with(&empty, Some(&custom), &custom_manifest, "custom-demo", "c-legacy").unwrap().enabled);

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
        let off = ResolvedMember {
            display_model: "m-off".into(),
            upstream_model: "m-off".into(),
            item: json!({ "id": "m-off" }),
            enabled: false,
            is_alias: false,
            reasoning: None,
            service_tier: None,
        };
        let on = ResolvedMember { enabled: true, ..off.clone() };
        let blocked = member_block_reason(&member, Some(&off), &[], true, &RequestNeeds::default(), None, None, "", None);
        assert_eq!(blocked.as_deref(), Some("模型已在模型管理中关闭（启用/映射开关），配置保留但不参与转发"));
        let hinted = member_block_reason(&member, Some(&off), &["flash-alias".into()], true, &RequestNeeds::default(), None, None, "", None);
        assert_eq!(hinted.as_deref(), Some("模型已在模型管理中关闭（启用/映射开关），配置保留但不参与转发；可改选已启用的映射别名：flash-alias"));
        assert_eq!(member_block_reason(&member, Some(&on), &[], true, &RequestNeeds::default(), None, None, "", None), None);
        assert_eq!(
            member_block_reason(&member, None, &[], true, &RequestNeeds::default(), None, None, "", None).as_deref(),
            Some("模型或映射已不在提供商目录中，配置保留但不参与转发")
        );
    }

    #[test]
    fn member_block_reason_relaxes_images_for_public_group_and_requested_alias() {
        let member = config::RoutingMember {
            id: "m1".into(),
            provider: "demo".into(),
            model: "text-alias".into(),
            included: true,
            accounts: vec!["a1".into()],
            account_scope: None,
            excluded_accounts: Vec::new(),
            account_order_mode: None,
        };
        let resolved = ResolvedMember {
            display_model: "text-alias".into(),
            upstream_model: "text-only".into(),
            item: json!({ "id": "text-only", "supportsImages": false }),
            enabled: true,
            is_alias: true,
            reasoning: None,
            service_tier: None,
        };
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
            member_block_reason(&member, Some(&resolved), &[], true, &needs, None, Some(&vision), "my-group", None),
            None
        );
        assert_eq!(
            member_block_reason(&member, Some(&resolved), &[], true, &needs, None, Some(&vision), "other-group", Some("my-group")),
            None
        );
        assert!(
            member_block_reason(&member, Some(&resolved), &[], true, &needs, None, Some(&vision), "other-group", Some("other-alias")).is_some()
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
                busy_policy: None,
                members: Vec::new(),
            },
        );
        let item = json!({ "id": "glm-4.6/小浣熊", "object": "model" });
        assert!(match_public_group(&profiles, &item, "glm-4.6/小浣熊", true).is_none());
        assert!(match_public_group(&profiles, &item, "glm-4.6", false).is_some());
    }

    #[test]
    fn web_tool_emulation_budget_blocks_only_emulated_member_in_projection() {
        let group = RoutingGroup {
            id: "grp-tools".into(),
            name: "Tool Group".into(),
            model: "tools-group".into(),
            description: String::new(),
            owned_by: None,
            matchers: Vec::new(),
            strategy: "order".into(),
            sticky: "off".into(),
            priority: None,
            busy_policy: None,
            members: vec![
                config::RoutingMember {
                    id: "m-web".into(),
                    provider: "web-prov".into(),
                    model: "glm-web".into(),
                    included: true,
                    accounts: vec!["a-web".into()],
                    account_scope: None,
                    excluded_accounts: Vec::new(),
                    account_order_mode: None,
                },
                config::RoutingMember {
                    id: "m-native".into(),
                    provider: "native-prov".into(),
                    model: "gpt-native".into(),
                    included: true,
                    accounts: vec!["a-native".into()],
                    account_scope: None,
                    excluded_accounts: Vec::new(),
                    account_order_mode: None,
                },
            ],
        };
        let accounts = vec![
            json!({ "id": "a-web", "provider": "web-prov", "enabled": true }),
            json!({ "id": "a-native", "provider": "native-prov", "enabled": true }),
        ];
        let rules = model_rules::ModelRules::from_raw(&serde_json::Map::new());
        let owners = HashMap::from([("web-prov".into(), None), ("native-prov".into(), None)]);
        let manifests = HashMap::from([
            (
                "web-prov".into(),
                vec![json!({
                    "id": "glm-web",
                    "supportsToolCall": true,
                    "toolCallingMode": "emulated",
                    "toolEmulation": { "protocol": "tagged_json_v1", "maxPromptChars": 16000 }
                })],
            ),
            (
                "native-prov".into(),
                vec![json!({
                    "id": "gpt-native",
                    "supportsToolCall": true
                })],
            ),
        ]);

        let large_tool_body = json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "BigTool",
                    "description": "d".repeat(17000),
                    "parameters": { "type": "object", "properties": {} }
                }
            }]
        });
        let large_needs = RequestNeeds::from_body(&large_tool_body);
        assert!(large_needs.tool_chars.is_some_and(|chars| chars > 16000));
        let large = project_with_sources(&group, &accounts, &large_needs, None, None, None, &rules, &owners, &manifests, |_| true);
        assert_eq!(large.accounts.len(), 1);
        assert_eq!(large.accounts[0]["routingMemberId"], "m-native");
        assert_eq!(large.blocked.len(), 1);
        assert_eq!(large.blocked[0]["memberId"], "m-web");
        assert!(large.blocked[0]["reason"].as_str().unwrap().contains("16000"));

        let large_prompt_body = json!({
            "messages": [{ "role": "user", "content": "u".repeat(17000) }],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "SmallTool",
                    "description": "ok",
                    "parameters": { "type": "object", "properties": {} }
                }
            }]
        });
        let prompt_needs = RequestNeeds::from_body(&large_prompt_body);
        assert!(prompt_needs.tool_chars.is_some_and(|chars| chars <= 16000));
        assert!(prompt_needs.web_tool_prompt_chars.is_some_and(|chars| chars > 16000));
        let prompt_proj = project_with_sources(&group, &accounts, &prompt_needs, None, None, None, &rules, &owners, &manifests, |_| true);
        assert_eq!(prompt_proj.accounts.len(), 1);
        assert_eq!(prompt_proj.accounts[0]["routingMemberId"], "m-native");
        assert_eq!(prompt_proj.blocked.len(), 1);
        assert_eq!(prompt_proj.blocked[0]["memberId"], "m-web");

        let small_body = json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "SmallTool",
                    "description": "ok",
                    "parameters": { "type": "object", "properties": {} }
                }
            }]
        });
        let small_needs = RequestNeeds::from_body(&small_body);
        let small = project_with_sources(&group, &accounts, &small_needs, None, None, None, &rules, &owners, &manifests, |_| true);
        assert_eq!(small.accounts.len(), 2);
        assert!(small.blocked.is_empty());

        let legacy: RequestNeeds = serde_json::from_value(json!({
            "tools": true,
            "images": false,
            "video": true
        }))
        .unwrap();
        assert!(legacy.tools && !legacy.images && legacy.video);
        assert_eq!(legacy.tool_chars, None);
        assert_eq!(legacy.web_tool_prompt_chars, None);

        let partial: RequestNeeds = serde_json::from_value(json!({
            "tools": true,
            "toolChars": 20000
        }))
        .unwrap();
        assert!(partial.tools);
        assert_eq!(partial.tool_chars, Some(20000));
        assert_eq!(partial.web_tool_prompt_chars, None);
    }
}
