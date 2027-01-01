//! 路由工作台：模型覆盖、实时指标、会话粘滞与持久化的决策回放。

use std::collections::{HashMap, HashSet};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::{config, errors, ServerState};
use crate::server::core::{providers, routing, routing_scope};
use crate::server::http::{ok_json, parse_body};

use super::routing_api;

type Params = HashMap<String, String>;

fn model_of(params: &Params) -> Option<String> {
    params.get("model").map(|model| model.trim()).filter(|model| !model.is_empty()).map(str::to_string)
}

use crate::server::core::routing_scope::available_providers;

pub async fn get_workspace(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let model = model_of(&params);
    let requested_rev = params.get("rev").map(|value| value.trim()).filter(|value| !value.is_empty()).map(str::to_string);
    let state_copy = state.clone();
    match tokio::task::spawn_blocking(move || workspace_response(&state_copy, model, requested_rev.as_deref())).await {
        Ok(value) => ok_json(value),
        Err(error) => errors::management_error(500, format!("读取路由工作台失败: {error}")),
    }
}

fn workspace_response(state: &ServerState, model: Option<String>, requested_rev: Option<&str>) -> Value {
    let mut value = workspace_json(state, model);
    let updated_at = value
        .as_object_mut()
        .and_then(|map| map.remove("updatedAt"))
        .unwrap_or_else(|| json!(crate::server::logging::now_ms()));
    // `sorting.updatedAt` 每次构造快照都会写入当前时间戳，仅在计算哈希时临时摘除。
    let sorting_updated_at = value
        .as_object_mut()
        .and_then(|map| map.get_mut("sorting"))
        .and_then(Value::as_object_mut)
        .and_then(|sorting| sorting.remove("updatedAt"));
    let snapshot_rev = crate::server::http::sha256_json_hex(b"", &value);
    if requested_rev.is_some_and(|rev| rev == snapshot_rev) {
        return json!({
            "unchanged": true,
            "snapshotRev": snapshot_rev,
            "updatedAt": updated_at,
        });
    }
    if let Some(ts) = sorting_updated_at {
        if let Some(sorting) = value
            .as_object_mut()
            .and_then(|map| map.get_mut("sorting"))
            .and_then(Value::as_object_mut)
        {
            sorting.insert("updatedAt".to_string(), ts);
        }
    }
    if let Some(map) = value.as_object_mut() {
        map.insert("snapshotRev".to_string(), Value::String(snapshot_rev));
        map.insert("updatedAt".to_string(), updated_at);
    }
    value
}

fn workspace_json(state: &ServerState, model: Option<String>) -> Value {
    let store = state.store();
    let guard = store.guard();
    let account_state = store.load(&guard);
    let account_snapshot = store.snapshot(&account_state, crate::server::core::account_store::store_view::Visibility::UserFacing);
    let (profiles, base_settings) = config::routing_snapshot();
    let legacy_global_participation = config::routing_workspace::global_accounts::legacy_snapshot(profiles.global.as_ref(), &account_state.accounts);
    drop(guard);
    let cooldowns = store.policy_cooldown_snapshot();
    let now = crate::server::logging::now_ms();
    let accounts: Vec<_> = routing::accounts_of(&account_snapshot)
        .into_iter()
        .map(|account| crate::server::core::account_store::policy_cooldown_view::decorate_with_cooldowns(account, &cooldowns, "", now))
        .collect();
    let all_providers = available_providers(&accounts);
    let eligible = model.as_deref().map(providers::catalog::forwarding_providers)
        .unwrap_or_else(|| all_providers.clone());
    let model_name = model.as_deref().unwrap_or("");
    let effective = routing_scope::materialize_profile_with(&accounts, &eligible, model_name, &profiles);
    let mut inherited = (*profiles).clone();
    inherited.models.remove(&model_name.to_ascii_lowercase());
    let inherited_profile = routing_scope::materialize_profile_with(&accounts, &eligible, model_name, &inherited);
    let mut provider_ids = eligible.clone();
    for id in &effective.providers {
        if !provider_ids.contains(id) { provider_ids.push(id.clone()); }
    }
    let provider_rows: Vec<Value> = provider_ids.iter().map(|id| json!({
        "id": id,
        "label": providers::label_of(id),
        "accountCount": accounts.iter().filter(|account| routing::provider_of(account) == id).count(),
        "custom": crate::server::core::custom_providers::is_custom_provider_id(id),
        "available": eligible.contains(id),
    })).collect();
    let mut models = providers::catalog::advertised_model_ids(&state.store());
    models.retain(|model| profiles.group_for_id(model).is_none());
    for model in profiles.models.keys() {
        if !models.iter().any(|known| known.eq_ignore_ascii_case(model)) { models.push(model.clone()); }
    }
    models.sort_by_key(|model| model.to_ascii_lowercase());
    models.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    let now = crate::server::logging::now_ms();
    let settings = profiles.settings_for(model_name, base_settings);
    let revision = config::routing_workspace::revision(
        profiles.effective(model_name),
        settings,
        profiles.model_profile(model_name).is_some(),
    );
    let keys = routing::CooldownKeys::new(model_name);
    let account_states: HashMap<String, Value> = accounts.iter().filter_map(|account| {
        let id = routing::account_id(account)?;
        let reset_at = (!model_name.is_empty()).then(|| routing::rate_limit_reset_at(account, &keys, now)).unwrap_or(0);
        Some((id.to_string(), json!({ "model": keys.for_account(account), "resetAt": reset_at,
            "limitedModels": account.get("rateLimits").and_then(Value::as_object).map(|limits| limits.values().filter(|limit| limit.get("resetAt").and_then(Value::as_i64).unwrap_or(0) > now).count()).unwrap_or(0) })))
    }).collect();
    let model_last_used = state.request_stats().model_last_used();
    let mut metrics = state.request_stats().routing_metrics(model.as_deref());
    metrics["accountConnections"] = json!(state.upstream().connections().snapshot().into_iter().collect::<HashMap<_, _>>());
    json!({
        "model": model,
        "customized": profiles.model_profile(model_name).is_some(),
        "globalCustomized": profiles.global.is_some(),
        "globalAccountControl": true,
        "legacyGlobalParticipation": legacy_global_participation,
        "configuredModels": profiles.models.keys().collect::<Vec<_>>(),
        "models": models,
        "modelLastUsed": model_last_used.as_ref(),
        "profile": effective,
        "inheritedProfile": inherited_profile,
        "providers": provider_rows,
        "accounts": accounts,
        "sorting": account_snapshot.get("sorting"),
        "queue": routing_api::queue_for_accounts(state, (!model_name.is_empty()).then(|| model_name.to_string()), &accounts),
        "settings": routing_api::routing_json(settings),
        "globalSettings": routing_api::routing_json(profiles.settings_for("", base_settings)),
        "revision": revision,
        "accountStates": account_states,
        "metrics": metrics,
        "gateway": { "port": state.port, "host": state.host.to_string() },
        "stickyCount": state.upstream().route_sticky_sessions(model.as_deref(), now).len(),
        "updatedAt": now,
    })
}

pub async fn put_profile(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    match tokio::task::spawn_blocking(move || put_profile_blocking(state, payload)).await {
        Ok(response) => response,
        Err(error) => errors::management_error(500, format!("保存路由配置失败: {error}")),
    }
}

fn put_profile_blocking(state: ServerState, payload: Value) -> Response {
    let Some(object) = payload.as_object() else { return errors::management_error(400, "请求体必须是 JSON 对象") };
    if let Some(value) = object.get("migrateGlobalAccounts") {
        if object.len() != 1 { return errors::management_error(400, "转换全局账号状态不能与其他配置修改一起提交"); }
        let Some(expected) = value.as_str().filter(|value| value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())) else {
            return errors::management_error(400, "转换确认已失效，请重新读取当前配置");
        };
        if let Err(error) = config::routing_workspace::global_accounts::migrate(&state.store(), expected) {
            return errors::management_error(409, error);
        }
        return ok_json(workspace_json(&state, None));
    }
    let model = match object.get("model") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(model)) => model.clone(),
        _ => return errors::management_error(400, "model 必须是模型名或 null"),
    };
    let model = match config::normalize_routing_model(&model) {
        Ok(model) => model,
        Err(error) => return errors::management_error(400, error),
    };
    if config::routing_profiles().group_for_id(&model).is_some() {
        return errors::management_error(400, "此入口是自定义路由组，请在路由组中修改，不能覆盖为模型独立配置");
    }
    let Some(raw) = object.get("profile") else { return errors::management_error(400, "缺少 profile（恢复继承请传 null）") };
    let mut profile = if raw.is_null() { None } else {
        let profile: config::RoutingProfile = match serde_json::from_value(raw.clone()) {
            Ok(profile) => profile,
            Err(error) => return errors::management_error(400, format!("路由配置格式错误: {error}")),
        };
        if let Err(error) = config::validate_routing_profile(&profile) { return errors::management_error(400, error); }
        let accounts = routing::accounts_of(&state.store().list_accounts());
        let previous = config::routing_profiles();
        let old = previous.effective(&model);
        let known: HashSet<String> = available_providers(&accounts).into_iter()
            .chain(old.into_iter().flat_map(|profile| profile.providers.iter().chain(&profile.disabled_providers).cloned())).collect();
        if let Some(id) = profile.providers.iter().chain(&profile.disabled_providers)
            .find(|id| !known.contains(*id) && !providers::is_known_provider_id(id)) {
            return errors::management_error(400, format!("未知提供商「{id}」"));
        }
        for (provider, ids) in &profile.account_order {
            for id in ids {
                let current = accounts.iter().find(|account| routing::account_id(account) == Some(id));
                if current.is_some_and(|account| routing::provider_of(account) != provider) {
                    return errors::management_error(400, format!("账号「{id}」不属于提供商「{provider}」"));
                }
                if current.is_none() && !old.is_some_and(|profile| profile.account_order.values().any(|ids| ids.contains(id))) {
                    return errors::management_error(400, format!("账号「{id}」不存在，请刷新路由"));
                }
            }
        }
        Some(profile)
    };
    if let Some(revision) = object.get("revision") {
        let Some(revision) = revision.as_str().filter(|value| value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())) else {
            return errors::management_error(400, "配置版本无效，请刷新当前配置");
        };
        if let Err(error) = config::routing_workspace::save_workspace(&state.store(), &model, profile, revision) {
            let status = if error.starts_with("路由配置已在其他位置修改") { 409 } else { 400 };
            return errors::management_error(status, error);
        }
        return ok_json(workspace_json(&state, (!model.is_empty()).then_some(model)));
    }
    if model.is_empty() {
        if let Some(order) = object.get("orderChange") {
            let Some(kind) = order.get("kind").and_then(Value::as_str) else {
                return errors::management_error(400, "顺序修改缺少 kind 字段");
            };
            let provider = match kind {
                "provider" => None,
                "account" => match order.get("provider").and_then(Value::as_str) {
                    Some(provider) => Some(provider),
                    None => return errors::management_error(400, "账号顺序修改缺少 provider 字段"),
                },
                _ => return errors::management_error(400, "顺序修改 kind 必须为 provider 或 account"),
            };
            let Some(profile) = &profile else { return errors::management_error(400, "修改顺序必须提供路由配置") };
            let accounts = routing::accounts_of(&state.store().list_visible_accounts());
            let ids = match crate::server::core::routing_order::global_queue(&accounts, profile, provider) {
                Ok(ids) => ids,
                Err(error) => return errors::management_error(400, error),
            };
            if let Err(error) = state.store().reorder_accounts(&ids) { return super::accounts::store_error(error); }
            return ok_json(workspace_json(&state, None));
        }
        if let Some(profile) = &mut profile {
            profile.account_order.clear();
            profile.account_order_mode.clear();
        }
    }
    if let Err(error) = config::save_routing_profile(&model, profile) {
        return errors::management_error(500, error);
    }
    let model = (!model.is_empty()).then_some(model);
    ok_json(workspace_json(&state, model))
}

pub async fn get_sticky(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let model = model_of(&params);
    match tokio::task::spawn_blocking(move || {
        let now = crate::server::logging::now_ms();
        let snapshot = state.store().routing_snapshot();
        let accounts_by_id: HashMap<&str, &Value> = snapshot
            .public_accounts
            .iter()
            .filter_map(|account| routing::account_id(account).map(|id| (id, account.as_ref())))
            .collect();
        let key_names: HashMap<String, String> = crate::server::core::api_keys::list()
            .into_iter()
            .filter(|entry| !entry.id.is_empty() && !entry.name.is_empty())
            .map(|entry| (entry.id, entry.name))
            .collect();
        let mut entries = state.upstream().route_sticky_sessions(model.as_deref(), now);
        for entry in &mut entries {
            let id = entry.get("accountId").and_then(Value::as_str).unwrap_or("").to_string();
            let account = accounts_by_id.get(id.as_str()).copied();
            if let Some(object) = entry.as_object_mut() {
                object.insert("accountName".to_string(), Value::String(account.map(|account| routing::account_name(account, &id)).unwrap_or(id)));
                let provider = account.map(routing::provider_of).unwrap_or("");
                object.insert("provider".to_string(), Value::String(provider.to_string()));
                object.insert("providerLabel".to_string(), Value::String(providers::label_of(provider)));
                if let Some(key_id) = object.get("apiKeyId").and_then(Value::as_str) {
                    if let Some(live_name) = key_names.get(key_id) {
                        object.insert("apiKeyName".to_string(), Value::String(live_name.clone()));
                    }
                }
            }
        }
        json!({ "entries": entries, "now": now, "sticky": config::routing_settings_for_model(model.as_deref().unwrap_or("")).sticky.as_str() })
    }).await {
        Ok(value) => ok_json(value),
        Err(error) => errors::management_error(500, format!("读取会话粘滞失败: {error}")),
    }
}

struct StickyCandidateItem {
    candidate_id: String,
    account_id: String,
    member_id: Option<String>,
    account_name: String,
    provider: String,
    provider_label: String,
    target_model: String,
    via_mapping: bool,
    current: bool,
    selectable: bool,
    state: &'static str,
    reason: String,
}

struct StickyCandidatesResult {
    api_key_id: Option<String>,
    api_key_name: Option<String>,
    key_status: &'static str,
    group_name: Option<String>,
    notice: Option<String>,
    candidates: Vec<StickyCandidateItem>,
}

fn evaluate_candidate_usability(
    account: &Value,
    has_credentials: bool,
    cooldown_keys: &routing::CooldownKeys<'_>,
    now: i64,
    limiter_facts: &crate::server::core::limiter::sources::Facts,
    limiter_counts: &crate::server::core::limiter::counter::Facts,
    free_cache: &mut crate::server::core::limiter::evaluate::FreeModelCache,
) -> (bool, &'static str, String) {
    if !has_credentials {
        return (false, "no-credentials", "无凭证".to_string());
    }
    let usability = routing::account_usability(account, cooldown_keys, now);
    match usability.reason {
        Some("disabled") => return (false, "disabled", "账号已禁用".to_string()),
        Some("account-model-unavailable") => return (false, "model-unavailable", "该账号不可用此模型".to_string()),
        _ => {}
    }
    let target_model = cooldown_keys.for_account(account);
    if let Some((reason, _)) = crate::server::core::limiter::evaluate::block_info_cached(
        account, &target_model, limiter_facts, limiter_counts, now, free_cache,
    ) {
        let text = if reason.is_empty() {
            "已被账号限制器拦截".to_string()
        } else {
            reason
        };
        return (false, "limiter-blocked", text);
    }
    if usability.reason == Some("rate-limited") {
        return (true, "cooldown", "限流冷却中".to_string());
    }
    if let Some((reason, _)) = crate::server::core::limiter::evaluate::deprioritized_info_cached(
        account, &target_model, limiter_facts, limiter_counts, now, free_cache,
    ) {
        let text = if reason.is_empty() {
            "限制器降级兜底中（正常账号不可用时才启用）".to_string()
        } else {
            reason
        };
        return (true, "limiter-deprioritized", text);
    }
    (true, "usable", String::new())
}

fn resolve_sticky_candidates(
    state: &ServerState,
    entry: &crate::server::core::upstream::StickyEntryInfo,
    now: i64,
) -> StickyCandidatesResult {
    use crate::server::core::key_scope::{self, KeyScope};

    let mut api_key_name = entry.api_key_name.clone();
    let scope: Option<KeyScope> = if let Some(ref kid) = entry.api_key_id {
        let matched = crate::server::core::api_keys::list().into_iter().find(|k| k.id == *kid);
        match matched {
            Some(key_entry) => {
                if !key_entry.name.is_empty() {
                    api_key_name = Some(key_entry.name.clone());
                }
                if !key_entry.is_usable() {
                    return StickyCandidatesResult {
                        api_key_id: entry.api_key_id.clone(),
                        api_key_name,
                        key_status: "disabled",
                        group_name: None,
                        notice: Some("该会话使用的网关 Key 已停用或过期，无法改绑。".to_string()),
                        candidates: Vec::new(),
                    };
                }
                Some(KeyScope::from_entry(&key_entry))
            }
            None => {
                return StickyCandidatesResult {
                    api_key_id: entry.api_key_id.clone(),
                    api_key_name,
                    key_status: "missing",
                    group_name: None,
                    notice: Some("该会话使用的网关 Key 已删除，无法改绑。".to_string()),
                    candidates: Vec::new(),
                };
            }
        }
    } else {
        None
    };

    let key_status = if entry.api_key_id.is_some() { "active" } else { "default" };
    let store = state.store();
    let snapshot = store.routing_snapshot();
    let cooldowns = store.policy_cooldown_snapshot();
    let limiter_facts = crate::server::core::limiter::sources::facts();
    let limiter_counts = crate::server::core::limiter::counter::facts();
    let mut free_cache = crate::server::core::limiter::evaluate::FreeModelCache::default();
    let public_by_id: HashMap<&str, &Value> = snapshot
        .public_accounts
        .iter()
        .filter_map(|account| routing::account_id(account).map(|id| (id, account.as_ref())))
        .collect();
    let cooldown_keys = routing::CooldownKeys::new(&entry.model);

    let directed = crate::server::core::providers::catalog::split_provider_prefixed_model(&entry.model).is_some();
    let matched_group = if directed {
        config::routing_profiles().group_for_exact_model(&entry.model).cloned()
    } else {
        config::routing_profiles().group_for_model(&entry.model).cloned()
    };
    if let Some(group) = matched_group {
        if !key_scope::allows_routing_group(scope.as_ref(), &group.id, &group.model) {
            return StickyCandidatesResult {
                api_key_id: entry.api_key_id.clone(),
                api_key_name,
                key_status,
                group_name: Some(group.name),
                notice: Some("该网关 Key 当前无权访问此路由组。".to_string()),
                candidates: Vec::new(),
            };
        }
        let raw_accounts: Vec<Value> = snapshot.accounts.iter().map(|a| a.as_ref().clone()).collect();
        let projection = crate::server::core::routing_groups::project(
            &group,
            &raw_accounts,
            &crate::server::core::routing_groups::RequestNeeds::default(),
            scope.as_ref(),
        );
        let mut candidates = Vec::new();
        for account in projection.accounts {
            let candidate_id = crate::server::core::routing_groups::attempt_key(&account);
            let Some(account_id) = routing::account_id(&account).map(str::to_string) else { continue };
            let provider = routing::provider_of(&account).to_string();
            if providers::readiness::gated(&provider) {
                continue;
            }
            let member_id = account.get("routingMemberId").and_then(Value::as_str).map(str::to_string);
            let target_model = crate::server::core::routing_groups::candidate_model(&account)
                .unwrap_or(&entry.model)
                .to_string();
            let via_mapping = !target_model.eq_ignore_ascii_case(&entry.model);
            let has_credentials = public_by_id
                .get(account_id.as_str())
                .and_then(|pub_acc| pub_acc.get("hasCredentials"))
                .and_then(Value::as_bool)
                != Some(false);
            let decorated = crate::server::core::account_store::policy_cooldown_view::decorate_with_cooldowns(
                account.clone(), &cooldowns, "", now,
            );
            let (selectable, st, reason) = evaluate_candidate_usability(
                &decorated, has_credentials, &cooldown_keys, now,
                &limiter_facts, &limiter_counts, &mut free_cache,
            );
            let account_name = public_by_id
                .get(account_id.as_str())
                .map(|pub_acc| routing::account_name(pub_acc, &account_id))
                .unwrap_or_else(|| routing::account_name(&account, &account_id));
            candidates.push(StickyCandidateItem {
                current: candidate_id == entry.account_id,
                candidate_id,
                account_id,
                member_id,
                account_name,
                provider_label: providers::label_of(&provider),
                provider,
                target_model,
                via_mapping,
                selectable,
                state: st,
                reason,
            });
        }
        return StickyCandidatesResult {
            api_key_id: entry.api_key_id.clone(),
            api_key_name,
            key_status,
            group_name: Some(group.name),
            notice: None,
            candidates,
        };
    }

    if scope.as_ref().is_some_and(|s| !s.allows_requested_model(&entry.model)) {
        return StickyCandidatesResult {
            api_key_id: entry.api_key_id.clone(),
            api_key_name,
            key_status,
            group_name: None,
            notice: Some("该网关 Key 当前无权访问此模型。".to_string()),
            candidates: Vec::new(),
        };
    }

    let providers_list: Vec<String> = providers::router::route_for_forward(&entry.model)
        .into_iter()
        .filter(|provider| scope.as_ref().is_none_or(|s| s.allows_provider(provider)))
        .filter(|provider| !providers::readiness::gated(provider))
        .collect();
    let provider_set: HashSet<&str> = providers_list.iter().map(String::as_str).collect();
    let scoped: Vec<Value> = snapshot
        .public_accounts
        .iter()
        .filter(|account| provider_set.contains(routing::provider_of(account)))
        .filter(|account| {
            routing::account_id(account)
                .is_some_and(|id| scope.as_ref().is_none_or(|s| s.allows_account(id)))
        })
        .map(|account| account.as_ref().clone())
        .collect();
    let scoped = routing_scope::apply_accounts(&scoped, &entry.model);
    let mut candidates = Vec::new();
    for account in scoped {
        let Some(account_id) = routing::account_id(&account).map(str::to_string) else { continue };
        let provider = routing::provider_of(&account).to_string();
        let target_model = cooldown_keys.for_provider(&provider);
        let via_mapping = !target_model.eq_ignore_ascii_case(&entry.model);
        let has_credentials = account.get("hasCredentials").and_then(Value::as_bool) != Some(false);
        let decorated = crate::server::core::account_store::policy_cooldown_view::decorate_with_cooldowns(
            account.clone(), &cooldowns, "", now,
        );
        let (selectable, st, reason) = evaluate_candidate_usability(
            &decorated, has_credentials, &cooldown_keys, now,
            &limiter_facts, &limiter_counts, &mut free_cache,
        );
        let account_name = routing::account_name(&account, &account_id);
        candidates.push(StickyCandidateItem {
            current: account_id == entry.account_id,
            candidate_id: account_id.clone(),
            account_id,
            member_id: None,
            account_name,
            provider_label: providers::label_of(&provider),
            provider,
            target_model,
            via_mapping,
            selectable,
            state: st,
            reason,
        });
    }
    StickyCandidatesResult {
        api_key_id: entry.api_key_id.clone(),
        api_key_name,
        key_status,
        group_name: None,
        notice: None,
        candidates,
    }
}

pub async fn get_sticky_candidates(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let Some(id) = params.get("id").map(|s| s.trim()).filter(|s| s.len() == 64 && s.chars().all(|ch| ch.is_ascii_hexdigit())).map(str::to_string) else {
        return errors::management_error(400, "id 必须是会话列表返回的完整标识");
    };
    match tokio::task::spawn_blocking(move || {
        let now = crate::server::logging::now_ms();
        let Some(entry) = state.upstream().route_sticky_entry(&id, now) else {
            return Err((404i32, "该会话粘滞已过期或已解除".to_string()));
        };
        let resolved = resolve_sticky_candidates(&state, &entry, now);
        let candidates: Vec<Value> = resolved
            .candidates
            .into_iter()
            .map(|item| {
                json!({
                    "candidateId": item.candidate_id,
                    "accountId": item.account_id,
                    "memberId": item.member_id,
                    "accountName": item.account_name,
                    "provider": item.provider,
                    "providerLabel": item.provider_label,
                    "targetModel": item.target_model,
                    "viaMapping": item.via_mapping,
                    "current": item.current,
                    "selectable": item.selectable,
                    "state": item.state,
                    "reason": item.reason,
                })
            })
            .collect();
        Ok(json!({
            "id": entry.id,
            "model": entry.model,
            "currentCandidateId": entry.account_id,
            "apiKeyId": resolved.api_key_id,
            "apiKeyName": resolved.api_key_name,
            "keyStatus": resolved.key_status,
            "groupName": resolved.group_name,
            "notice": resolved.notice,
            "candidates": candidates,
        }))
    }).await {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err((status, message))) => errors::management_error(status, message),
        Err(error) => errors::management_error(500, format!("读取可改绑候选失败: {error}")),
    }
}

pub async fn rebind_sticky(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let Some(object) = payload.as_object() else {
        return errors::management_error(400, "请求体必须是 JSON 对象");
    };
    let Some(id) = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| id.len() == 64 && id.chars().all(|ch| ch.is_ascii_hexdigit()))
        .map(str::to_string)
    else {
        return errors::management_error(400, "id 必须是会话列表返回的完整标识");
    };
    let Some(candidate_id) = object
        .get("candidateId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return errors::management_error(400, "candidateId 不能为空");
    };
    match tokio::task::spawn_blocking(move || {
        let now = crate::server::logging::now_ms();
        let Some(entry) = state.upstream().route_sticky_entry(&id, now) else {
            return Err((404i32, "该会话粘滞已过期或已解除".to_string()));
        };
        let resolved = resolve_sticky_candidates(&state, &entry, now);
        if let Some(notice) = resolved.notice {
            return Err((400i32, notice));
        }
        let Some(target) = resolved.candidates.into_iter().find(|item| item.candidate_id == candidate_id) else {
            return Err((400i32, "目标账号不在该会话 Key 的可用权限或模型兼容范围内".to_string()));
        };
        if !target.selectable {
            return Err((400i32, format!("目标账号当前不可选择：{}", target.reason)));
        }
        if target.current {
            return Ok(json!({
                "success": true,
                "id": entry.id,
                "model": entry.model,
                "candidateId": target.candidate_id,
                "accountId": target.account_id,
                "accountName": target.account_name,
                "provider": target.provider,
                "providerLabel": target.provider_label,
                "targetModel": target.target_model,
                "viaMapping": target.via_mapping,
            }));
        }
        let Some(updated) = state.upstream().rebind_route_sticky(&id, &candidate_id, now) else {
            return Err((404i32, "该会话粘滞已过期或已解除".to_string()));
        };
        Ok(json!({
            "success": true,
            "id": updated.id,
            "model": updated.model,
            "candidateId": target.candidate_id,
            "accountId": target.account_id,
            "accountName": target.account_name,
            "provider": target.provider,
            "providerLabel": target.provider_label,
            "targetModel": target.target_model,
            "viaMapping": target.via_mapping,
        }))
    }).await {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err((status, message))) => errors::management_error(status, message),
        Err(error) => errors::management_error(500, format!("改绑会话粘滞失败: {error}")),
    }
}

pub async fn clear_sticky(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let Some(object) = payload.as_object() else { return errors::management_error(400, "请求体必须是 JSON 对象") };
    let id = match object.get("id") {
        None => None,
        Some(Value::String(id)) if id.len() == 64 && id.chars().all(|ch| ch.is_ascii_hexdigit()) => Some(id.as_str()),
        _ => return errors::management_error(400, "id 必须是会话列表返回的完整标识"),
    };
    let model = match object.get("model") {
        None => None,
        Some(Value::String(model)) if !model.trim().is_empty() => Some(model.trim()),
        _ => return errors::management_error(400, "model 必须是非空模型名"),
    };
    if id.is_none() && model.is_none() && payload.get("all") != Some(&Value::Bool(true)) {
        return errors::management_error(400, "解除全部会话必须显式传 all: true");
    }
    let cleared = state.upstream().clear_route_sticky(id, model);
    ok_json(json!({ "cleared": cleared, "success": true }))
}

pub async fn get_replays(State(state): State<ServerState>, Query(params): Query<Params>) -> Response {
    let model = model_of(&params);
    let offset = params.get("offset").and_then(|value| value.parse::<usize>().ok()).unwrap_or(0);
    let limit = params.get("limit").and_then(|value| value.parse::<usize>().ok()).unwrap_or(30);
    let include_count = params
        .get("includeCount")
        .map(|value| !matches!(value.trim(), "0" | "false"))
        .unwrap_or(true);
    let stats = state.request_stats();
    let status = params.get("status").cloned().unwrap_or_default();
    match tokio::task::spawn_blocking(move || stats.routing_replays(model.as_deref(), offset, limit, &status, include_count)).await {
        Ok(value) => ok_json(value),
        Err(error) => errors::management_error(500, format!("读取路由回放失败: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::limiter::{counter, sources};
    use crate::server::core::limiter::types::{Action, Condition, Group, Metric, Target, TimeRange, TimeSchedule, TimeScheduleMode};

    #[test]
    fn sticky_candidate_usability_distinguishes_cooldown_and_limiter_states() {
        let now = 1_797_215_400_000i64; // 2026-12-14 10:30 UTC+8 (Monday)
        let cooldown_keys = routing::CooldownKeys::new("claude-sonnet-4");
        let facts = sources::Facts::default();
        let counts = counter::Facts::default();
        let mut cache = crate::server::core::limiter::evaluate::FreeModelCache::default();

        // 1. 正常可用
        let normal = json!({ "id": "acc-1", "provider": "anthropic", "enabled": true });
        let (sel, st, _) = evaluate_candidate_usability(&normal, true, &cooldown_keys, now, &facts, &counts, &mut cache);
        assert!(sel);
        assert_eq!(st, "usable");

        // 2. 无凭证
        let (sel, st, _) = evaluate_candidate_usability(&normal, false, &cooldown_keys, now, &facts, &counts, &mut cache);
        assert!(!sel);
        assert_eq!(st, "no-credentials");

        // 3. 限制器时段拦截（Skip）
        let blocked_group = Group {
            enabled: true,
            target: Target::Account,
            action: Action::Skip,
            conditions: vec![Condition {
                join: crate::server::core::limiter::types::Join::Or,
                source_id: "schedule".into(),
                source: None,
                models: vec![],
                metric: Metric::TimeWindow,
                comparison: crate::server::core::limiter::types::Comparison::Gte,
                threshold: 0.0,
                window: None,
                schedule: Some(TimeSchedule {
                    mode: TimeScheduleMode::Exclude,
                    days: vec![1, 2, 3, 4, 5],
                    ranges: vec![TimeRange { start: "09:00".into(), end: "12:00".into() }],
                    utc_offset_minutes: Some(480),
                }),
            }],
        };
        let blocked_acc = json!({
            "id": "acc-2",
            "provider": "anthropic",
            "enabled": true,
            "limiterGroups": [blocked_group],
        });
        let (sel, st, reason) = evaluate_candidate_usability(&blocked_acc, true, &cooldown_keys, now, &facts, &counts, &mut cache);
        assert!(!sel);
        assert_eq!(st, "limiter-blocked");
        assert!(reason.contains("限制时段"));

        // 4. 限制器时段降级兜底（Deprioritize）
        let deprio_group = Group {
            enabled: true,
            target: Target::Account,
            action: Action::Deprioritize,
            conditions: vec![Condition {
                join: crate::server::core::limiter::types::Join::Or,
                source_id: "schedule".into(),
                source: None,
                models: vec![],
                metric: Metric::TimeWindow,
                comparison: crate::server::core::limiter::types::Comparison::Gte,
                threshold: 0.0,
                window: None,
                schedule: Some(TimeSchedule {
                    mode: TimeScheduleMode::Exclude,
                    days: vec![1, 2, 3, 4, 5],
                    ranges: vec![TimeRange { start: "09:00".into(), end: "12:00".into() }],
                    utc_offset_minutes: Some(480),
                }),
            }],
        };
        let deprio_acc = json!({
            "id": "acc-3",
            "provider": "anthropic",
            "enabled": true,
            "limiterGroups": [deprio_group],
        });
        let (sel, st, reason) = evaluate_candidate_usability(&deprio_acc, true, &cooldown_keys, now, &facts, &counts, &mut cache);
        assert!(sel);
        assert_eq!(st, "limiter-deprioritized");
        assert!(reason.contains("限制时段"));
    }
}
