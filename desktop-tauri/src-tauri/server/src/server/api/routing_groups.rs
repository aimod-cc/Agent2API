//! 路由组管理及无副作用的草稿预演。

use axum::{body::Bytes, extract::State, response::Response};
use serde::Deserialize;
use serde_json::{json, Value};
use crate::server::{config, errors, http::{ok_json, parse_body}, ServerState};
use crate::server::core::{routing, routing_groups::{self, RequestNeeds}, routing_scope};

pub fn groups_json(state: &ServerState) -> Value {
    let profiles = config::routing_profiles();
    json!({ "groups": profiles.groups.values().map(|group| json!({ "group": group, "revision": config::routing_groups::revision(Some(group)) })).collect::<Vec<_>>(),
        "newRevision": config::routing_groups::revision(None), "catalog": routing_groups::choices(&state.store()) })
}

pub async fn get_groups(State(state): State<ServerState>) -> Response {
    match tokio::task::spawn_blocking(move || groups_json(&state)).await {
        Ok(value) => ok_json(value), Err(error) => errors::management_error(500, error.to_string()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupSave { id: String, group: Option<config::RoutingGroup>, revision: String }

pub async fn put_group(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body).and_then(|value| serde_json::from_value::<GroupSave>(value).map_err(|error| errors::GatewayError::bad_request(error.to_string()))) {
        Ok(value) => value, Err(error) => return errors::management_error(400, error.message),
    };
    match tokio::task::spawn_blocking(move || {
        let previous = config::routing_profiles();
        let old = previous.groups.get(&payload.id);
        if let Some(group) = &payload.group {
            config::routing_groups::validate(group)?;
            let accounts = routing::accounts_of(&state.store().list_visible_accounts());
            routing_groups::validate_members(group, old, &accounts)?;
        }
        config::routing_groups::save(&payload.id, payload.group.clone(), &payload.revision)?;
        if let Some(old) = old { state.upstream().clear_route_sticky(None, Some(&old.model)); }
        Ok::<_, String>(groups_json(&state))
    }).await {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err(error)) => errors::management_error(if error.starts_with("路由配置已在其他位置修改") { 409 } else { 400 }, error),
        Err(error) => errors::management_error(500, error.to_string()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Preview {
    #[serde(default)] model: String,
    #[serde(default)] group: Option<config::RoutingGroup>,
    #[serde(default)] profile: Option<config::RoutingProfile>,
    #[serde(default)] global: bool,
    #[serde(default)] needs: RequestNeeds,
    #[serde(default)] fail_first: bool,
}

pub async fn preview(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body).and_then(|value| serde_json::from_value::<Preview>(value).map_err(|error| errors::GatewayError::bad_request(error.to_string()))) {
        Ok(value) => value, Err(error) => return errors::management_error(400, error.message),
    };
    if let Some(group) = &payload.group { if let Err(error) = config::routing_groups::validate(group) { return errors::management_error(400, error); } }
    if let Some(profile) = &payload.profile { if let Err(error) = config::validate_routing_profile(profile) { return errors::management_error(400, error); } }
    if config::normalize_routing_model(&payload.model).is_err() { return errors::management_error(400, "模型 ID 格式不正确"); }
    if payload.group.as_ref().is_some_and(|group| !group.model.eq_ignore_ascii_case(&payload.model)) {
        return errors::management_error(400, "预演入口与路由组模型 ID 不一致");
    }
    match tokio::task::spawn_blocking(move || preview_json(&state, payload)).await {
        Ok(value) => ok_json(value), Err(error) => errors::management_error(500, error.to_string()),
    }
}

pub fn group_queue(state: &ServerState, group: config::RoutingGroup) -> Value {
    preview_json(state, Preview { model: group.model.clone(), group: Some(group), profile: None,
        global: false, needs: Default::default(), fail_first: false })["queue"].clone()
}

fn preview_json(state: &ServerState, payload: Preview) -> Value {
    let accounts = routing::accounts_of(&state.store().list_visible_accounts());
    let (profiles, base) = config::routing_snapshot();
    let settings;
    let mut member_blocked = Vec::new();
    let group = payload.group.or_else(|| profiles.group_for_model(&payload.model).cloned());
    let mut candidates = if let Some(group) = &group {
        settings = group.settings(profiles.settings_for("", base));
        let projection = routing_groups::project(group, &accounts, &payload.needs, None);
        member_blocked = projection.blocked;
        projection.accounts
    } else {
        let providers = if payload.model.is_empty() { routing_scope::available_providers(&accounts) }
            else { crate::server::core::providers::catalog::forwarding_providers(&payload.model) };
        let mut snapshot = (*profiles).clone();
        let global_draft = if payload.global && snapshot.model_profile(&payload.model).is_none() { payload.profile.clone() } else { None };
        if let Some(profile) = payload.profile {
            if payload.global { snapshot.global = Some(profile); } else { snapshot.models.insert(payload.model.to_ascii_lowercase(), profile); }
        }
        settings = snapshot.settings_for(&payload.model, base);
        let profile = if let Some(mut profile) = global_draft {
            profile.account_order_mode.clear();
            let sorting = crate::server::core::account_order::sorting(&accounts, crate::server::logging::now_ms());
            for (provider, rules) in &sorting.rules {
                let automatic = rules.iter().any(|rule| sorting.rule_enabled(provider, rule));
                if automatic { profile.account_order.remove(provider); }
            }
            profile
        } else { routing_scope::materialize_profile_with(&accounts, &providers, &payload.model, &snapshot) };
        routing_scope::project_accounts(&accounts, &profile).into_iter().filter(|account| providers.iter().any(|id| id == routing::provider_of(account))).collect()
    };
    for (index, account) in candidates.iter_mut().enumerate() { account["routingPriority"] = index.into(); }
    let now = crate::server::logging::now_ms();
    let any_ready = candidates.iter().any(|account| !crate::server::core::providers::readiness::gated(routing::provider_of(account)));
    candidates.retain(|account| {
        let cooling = account.get("upstreamCooldownUntil").and_then(Value::as_i64).is_some_and(|until| until > now);
        let gated = any_ready && crate::server::core::providers::readiness::gated(routing::provider_of(account));
        if cooling || gated {
            let model = routing_groups::candidate_model(account);
            let member_model = routing_groups::candidate_member_model(account)
                .filter(|value| Some(*value) != model);
            let mut row = json!({ "id": routing::account_id(account), "candidateId": routing_groups::attempt_key(account),
                "memberId": account.get("routingMemberId"), "model": model, "provider": routing::provider_of(account),
                "name": routing::account_name(account, routing::account_id(account).unwrap_or("")), "state": if cooling { "cooldown" } else { "unavailable" },
                "reason": if cooling { "账号处于上游冷却" } else { "提供商暂未就绪" } });
            if let Some(member_model) = member_model {
                row["memberModel"] = member_model.into();
            }
            member_blocked.push(row);
            return false;
        }
        true
    });
    let keys = routing::CooldownKeys::new(&payload.model);
    let counts = state.upstream().connections().snapshot().into_iter().collect();
    let (sunk, resting, open) = state.upstream().route_queue_facts_for(&candidates, &keys, now);
    let facts = crate::server::core::limiter::sources::facts();
    let counters = crate::server::core::limiter::counter::facts();
    let mut free_cache = crate::server::core::limiter::evaluate::FreeModelCache::default();
    let mut limiter = std::collections::HashSet::new();
    let mut limiter_reasons = std::collections::HashMap::new();
    let mut limiter_deprioritized = std::collections::HashMap::new();
    for account in &candidates {
        let key = routing_groups::attempt_key(account);
        let model_key = keys.for_account(account);
        if let Some(info) = crate::server::core::limiter::evaluate::block_info_cached(account, &model_key, &facts, &counters, now, &mut free_cache) {
            limiter.insert(key.clone());
            if !info.0.is_empty() || info.1 > 0 { limiter_reasons.insert(key, info); }
        } else if let Some(info) = crate::server::core::limiter::evaluate::deprioritized_info_cached(account, &model_key, &facts, &counters, now, &mut free_cache) {
            limiter_deprioritized.insert(key, info);
        }
    }
    let rpm_used = state.upstream().rate_limiter().used_snapshot();
    let meta = routing::PlanMeta { strategy: settings.strategy, sunk: &sunk, resting: &resting, open: &open,
        limiter_blocked: &limiter, limiter_reasons: Some(&limiter_reasons), limiter_deprioritized: Some(&limiter_deprioritized), cursor: None, provider_cursors: None, sticky_account: None,
        sticky_beats_order: settings.priority.sticky_beats_order(), rpm_used: Some(&rpm_used) };
    let mut plan = routing::plan_route(&candidates, &keys, &counts, &[], now, &meta);
    if payload.fail_first {
        if let Some(first) = plan.ordered.first() {
            let member = first.account.get("routingMemberId").and_then(Value::as_str);
            let excluded: Vec<_> = candidates.iter().filter(|account| member.map_or_else(|| routing::provider_of(account) == first.provider,
                |member| account.get("routingMemberId").and_then(Value::as_str) == Some(member))).map(routing_groups::attempt_key).collect();
            plan = routing::plan_route(&candidates, &keys, &counts, &excluded, now, &meta);
        }
    }
    let row = |entry: &routing::PlanEntry| {
        let model = keys.for_account(&entry.account);
        let member_model = routing_groups::candidate_member_model(&entry.account)
            .filter(|value| *value != model);
        let mut item = json!({ "id": entry.id, "candidateId": routing_groups::attempt_key(&entry.account),
            "memberId": entry.account.get("routingMemberId"), "model": model, "name": entry.name,
            "provider": entry.provider, "providerLabel": crate::server::core::providers::label_of(&entry.provider),
            "state": entry.state, "reason": if payload.fail_first && entry.state == "tried" { "模拟首选成员失败，未实际发送" } else { &entry.reason }, "resetAt": entry.reset_at });
        if let Some(member_model) = member_model {
            item["memberModel"] = member_model.into();
        }
        item
    };
    let mut blocked: Vec<_> = plan.blocked.iter().map(row).collect(); blocked.extend(member_blocked);
    json!({ "model": payload.model, "customized": group.is_some() || profiles.model_profile(&payload.model).is_some(),
        "group": group, "preview": true, "settings": super::routing_api::routing_json(settings),
        "queue": { "strategy": settings.strategy.as_str(), "sticky": settings.sticky.as_str(), "priority": settings.priority.as_str(),
            "busyPolicy": settings.busy_policy.as_str(),
            "pickedId": plan.ordered.first().map(|entry| &entry.id), "ordered": plan.ordered.iter().map(row).collect::<Vec<_>>(), "blocked": blocked } })
}
