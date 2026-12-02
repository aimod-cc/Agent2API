//! 跨模型成员投影。运行时字段只存在于候选副本，不写入账号库。

use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::server::config::{self, RoutingGroup};
use super::{account_store::AccountStore, capability, custom_providers, key_scope::{self, KeyScope}, models::model_id, providers, routing};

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
            .map(|item| custom_providers::enrich_model(&item).0)
            .collect()
    } else { providers::catalog::manifest_for_provider(provider) }
}

pub fn catalog_model(provider: &str, model: &str) -> Option<Value> {
    manifest(provider).into_iter().find(|item| model_id(item).eq_ignore_ascii_case(model))
}

pub fn choices(store: &AccountStore) -> Vec<Value> {
    let accounts = store.routing_snapshot();
    let mut ids: Vec<_> = accounts.accounts.iter().map(|account| routing::provider_of(account).to_string()).collect();
    ids.extend(providers::executable_provider_ids());
    ids.extend(custom_providers::list().iter().filter_map(|provider| provider.get("id").and_then(Value::as_str).map(str::to_string)));
    ids.sort(); ids.dedup();
    let mut result = Vec::new();
    for provider in ids {
        if !super::account_store::store_view::account_visible(&provider) { continue; }
        let models = manifest(&provider);
        let mut seen = HashSet::new();
        for item in models {
            let model = model_id(&item);
            if model.is_empty() || !seen.insert(model.to_ascii_lowercase()) { continue; }
            if providers::images::model_is_image(&item) { continue; }
            result.push(json!({ "provider": provider, "providerLabel": providers::label_of(&provider), "model": model,
                "name": item.get("name").and_then(Value::as_str).unwrap_or(&model), "capabilities": capability::effective(&item),
                "accountCount": accounts.accounts.iter().filter(|account| routing::provider_of(account) == provider).count() }));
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

pub fn project_with_vision(group: &RoutingGroup, accounts: &[Value], needs: &RequestNeeds, scope: Option<&KeyScope>,
    vision: Option<&config::vision_compat::VisionSettings>) -> GroupProjection {
    let mut result = GroupProjection::default();
    let sorting = super::account_order::sorting(accounts, crate::server::logging::now_ms());
    let by_id: HashMap<_, _> = accounts.iter().filter_map(|account| routing::account_id(account).map(|id| (id, account))).collect();
    let manifests: HashMap<_, _> = group.members.iter().map(|member| member.provider.clone()).collect::<HashSet<_>>()
        .into_iter().map(|id| { let items = manifest(&id); (id, items) }).collect();
    for member in group.members.iter().filter(|member| member.included) {
        let item = manifests.get(&member.provider).and_then(|items| items.iter().find(|item| model_id(item).eq_ignore_ascii_case(&member.model))).cloned();
        let reason = if !key_scope::allows_provider(scope, &member.provider) { Some("网关 Key 不允许此提供商".to_string()) }
            else if !provider_active(&member.provider) { Some("提供商当前不可用".to_string()) }
            else if let Some(item) = &item {
                if providers::images::model_is_image(item) { Some("生图模型不能用于对话路由".to_string()) }
                else {
                    let mut requirements = needs.clone();
                    if vision.is_some_and(|settings| settings.mode_for(&member.provider, &member.model).is_some()) {
                        requirements.images = false;
                    }
                    requirements.reason(item)
                }
            } else { Some("模型已不在提供商目录中，配置保留但不参与转发".to_string()) };
        let actual = item.as_ref().map(model_id).unwrap_or_else(|| member.model.clone());
        if let Some(reason) = reason {
            result.blocked.push(json!({ "id": member.id, "memberId": member.id, "provider": member.provider,
                "providerLabel": providers::label_of(&member.provider), "model": actual, "name": actual, "state": "unavailable", "reason": reason }));
            continue;
        }
        // 成员的参与账号：**空名单 = 该提供商的全部可用账号**（#644「全加入路由」）。
        // 少勾一个账号就等于少一条退路；路由组不该因为漏选而在失败时静默少候选。
        let mut candidates: Vec<(String, Value)> = Vec::new();
        if member.accounts.is_empty() {
            // 没有显式名单时按该提供商的分组排序取全部启用账号；没有排序就按账号列表原序。
            let in_provider = |account: &&Value| {
                routing::provider_of(account) == member.provider
                    && account.get("enabled") != Some(&Value::Bool(false))
            };
            match sorting.account_order.get(&member.provider) {
                Some(ids) if !ids.is_empty() => {
                    for id in ids {
                        if let Some(account) = by_id.get(id.as_str()).copied().filter(in_provider) {
                            candidates.push((id.clone(), (*account).clone()));
                        }
                    }
                }
                _ => {
                    for account in accounts.iter().filter(in_provider) {
                        if let Some(id) = routing::account_id(account) {
                            candidates.push((id.to_string(), (*account).clone()));
                        }
                    }
                }
            }
            if candidates.is_empty() {
                result.blocked.push(json!({ "id": member.id, "memberId": member.id, "provider": member.provider, "model": actual,
                    "name": actual, "state": "excluded", "reason": "该提供商没有可用账号" }));
            }
        } else {
            for id in order_member_accounts(member, &sorting) {
                match by_id.get(id.as_str()).filter(|account| routing::provider_of(account) == member.provider) {
                    Some(account) => candidates.push((id, (*account).clone())),
                    None => result.blocked.push(json!({ "id": id, "memberId": member.id, "provider": member.provider, "model": actual,
                        "name": id, "state": "unavailable", "reason": "参与账号已移除或不属于此提供商" })),
                }
            }
        }
        for (id, mut account) in candidates {
            account["routingCandidateId"] = candidate_key(&member.id, &id).into();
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
            None if previous.is_none() => return Err(format!("提供商中找不到模型 {}，请刷新后重试", member.model)),
            _ => {},
        }
        for id in &member.accounts {
            if let Some(account) = accounts.iter().find(|account| routing::account_id(account) == Some(id)) {
                if routing::provider_of(account) != member.provider { return Err("参与账号不属于所选提供商".into()); }
            } else if !previous.is_some_and(|item| item.accounts.contains(id)) { return Err("参与账号不存在，请刷新后重试".into()); }
        }
    }
    Ok(())
}

pub fn append_public(store: &AccountStore, scope: Option<&KeyScope>, data: &mut Vec<Value>) {
    let accounts = store.routing_snapshot();
    for group in config::routing_profiles().groups.values() {
        if !key_scope::allows_model(scope, &group.model) || data.iter().any(|item| model_id(item).eq_ignore_ascii_case(&group.model)) { continue; }
        let members: Vec<_> = group.members.iter().filter(|member| member.included && key_scope::allows_provider(scope, &member.provider)
            && provider_active(&member.provider) && accounts.available_providers.contains(&member.provider)
            && if member.accounts.is_empty() {
                // 空名单 = 该提供商的全部账号（与 `project` 同口径）
                accounts.accounts.iter().any(|account| routing::provider_of(account) == member.provider
                    && account.get("enabled") != Some(&Value::Bool(false)))
            } else {
                member.accounts.iter().any(|id| accounts.accounts.iter().any(|account| routing::account_id(account) == Some(id)
                    && routing::provider_of(account) == member.provider && account.get("enabled") != Some(&Value::Bool(false))))
            })
            .filter_map(|member| catalog_model(&member.provider, &member.model)).filter(|item| !providers::images::model_is_image(item)).collect();
        if members.is_empty() { continue; }
        let mut item = json!({ "id": group.model, "name": group.name, "object": "model", "owned_by": "routing-group", "kind": "chat", "routing_group": true });
        for (key, public) in [("supportsToolCall", "supports_tool_call"), ("supportsImages", "supports_images"),
            ("supportsVideo", "supports_video"), ("supportsReasoning", "supports_reasoning")] {
            item[public] = members.iter().all(|item| item.get(key).and_then(Value::as_bool) == Some(true)).into();
        }
        for (key, public) in [("maxInputTokens", "max_input_tokens"), ("maxOutputTokens", "max_output_tokens")] {
            if members.iter().all(|item| item.get(key).and_then(Value::as_u64).is_some()) {
                item[public] = members.iter().filter_map(|item| item.get(key).and_then(Value::as_u64)).min().map(Value::from).unwrap_or(Value::Null);
            }
        }
        let mut modalities = vec!["text"];
        if item["supports_images"] == true { modalities.push("image"); }
        if item["supports_video"] == true { modalities.push("video"); }
        item["input_modalities"] = json!(modalities);
        item["created"] = 0.into();
        item["is_default"] = false.into();
        data.push(item);
    }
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
            account_order_mode: None,
        };
        assert_eq!(order_member_accounts(&follow, &sorting), vec!["a2", "a1", "missing"]);

        let manual = config::RoutingMember {
            account_order_mode: Some(config::AccountOrderMode::Manual),
            ..follow
        };
        assert_eq!(order_member_accounts(&manual, &sorting), vec!["a1", "a2", "missing"]);
    }
}
