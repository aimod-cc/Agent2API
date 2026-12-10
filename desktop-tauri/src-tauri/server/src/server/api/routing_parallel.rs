//! 路由并发请求配置管理端点（GET / PUT `/api/routing/parallel`）。

use std::collections::{HashMap, HashSet};

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::config::parallel_policy::{self, ParallelPolicySnapshot, ParallelSettings};
use crate::server::core::{account_order, providers, routing, routing_groups, routing_scope};
use crate::server::errors::{management_error, GatewayError};
use crate::server::http::{ok_json, parse_body};
use crate::server::ServerState;

pub async fn get(State(state): State<ServerState>) -> Response {
    let state_copy = state.clone();
    match tokio::task::spawn_blocking(move || view(&state_copy, &parallel_policy::snapshot())).await {
        Ok(value) => ok_json(value),
        Err(error) => management_error(500, format!("读取并发请求配置失败: {error}")),
    }
}

pub async fn put(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(error.status_code, error.message),
    };
    let state_copy = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let raw_settings = payload
            .get("settings")
            .cloned()
            .ok_or_else(|| GatewayError::bad_request("缺少并发请求设置"))?;
        let settings: ParallelSettings = serde_json::from_value(raw_settings)
            .map_err(|_| GatewayError::bad_request("并发请求设置格式不正确"))?;
        let revision = payload["revision"]
            .as_str()
            .ok_or_else(|| GatewayError::bad_request("缺少设置版本，请重新读取"))?;
        let snapshot = parallel_policy::save(settings, revision)?;
        Ok::<Value, GatewayError>(view(&state_copy, &snapshot))
    })
    .await;
    match result {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err(error)) => management_error(error.status_code, error.message),
        Err(error) => management_error(500, format!("保存并发请求配置失败: {error}")),
    }
}

fn view(state: &ServerState, snapshot: &ParallelPolicySnapshot) -> Value {
    let store = state.store();
    let guard = store.guard();
    let account_state = store.load(&guard);
    let account_snapshot = store.snapshot(
        &account_state,
        crate::server::core::account_store::store_view::Visibility::UserFacing,
    );
    let (profiles, _base_settings) = crate::server::config::routing_snapshot();
    drop(guard);

    let accounts = routing::accounts_of(&account_snapshot);
    let now = crate::server::logging::now_ms();
    let sorting = account_order::sorting(&accounts, now);
    let baseline = account_order::ordered_accounts(&accounts, &sorting);
    // 绝大多数模型不设独立路由配置，直接复用全局过滤和排好序的就绪账号快照。
    let global_profile = routing_scope::materialize_profile_with_sorting(
        &sorting,
        &sorting.provider_order,
        "",
        &profiles,
    );
    let global_ready: Vec<&Value> = routing_scope::project_accounts_with_baseline(&baseline, &sorting, &global_profile)
        .into_iter()
        .filter(|acc| acc["enabled"] != false && acc["hasCredentials"] != false)
        .collect();
    let chat_index = providers::catalog::ChatRoutingIndex::build();
    let mut label_cache: HashMap<String, String> = HashMap::new();
    let mut targets: Vec<Value> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    // 1. 自定义路由组
    for group in profiles.groups.values() {
        let projection = routing_groups::project(
            group,
            &accounts,
            &routing_groups::RequestNeeds::default(),
            None,
        );
        let ready: Vec<&Value> = projection
            .accounts
            .iter()
            .filter(|acc| acc["enabled"] != false && acc["hasCredentials"] != false)
            .collect();
        let providers_set: HashSet<&str> = ready.iter().map(|acc| routing::provider_of(acc)).collect();
        let candidates: Vec<Value> = ready
            .iter()
            .take(8)
            .map(|acc| candidate_preview(acc, routing_groups::candidate_model(acc), &mut label_cache))
            .collect();
        let id = format!("group:{}", group.id);
        seen_ids.insert(parallel_policy::target_lookup_key(&id));
        targets.push(json!({
            "id": id,
            "kind": "group",
            "groupId": group.id,
            "label": group.name,
            "modelId": group.model,
            "providerCount": providers_set.len(),
            "accountCount": ready.len(),
            "candidates": candidates,
        }));
    }

    // 2. 对话模型（命中路由组的对话请求使用组级并发配置）。
    let mut models = providers::catalog::advertised_model_ids(&state.store());
    for model in profiles.models.keys() {
        if !models.iter().any(|known| known.eq_ignore_ascii_case(model)) {
            models.push(model.clone());
        }
    }
    models.retain(|model| profiles.group_for_model(model).is_none());
    models.sort_by_key(|model| model.to_ascii_lowercase());
    models.dedup_by(|left, right| left.eq_ignore_ascii_case(right));

    for model in models {
        let eligible = chat_index.eligible_providers(&model);
        let has_model_profile = profiles.model_profile(&model).is_some();
        if eligible.is_empty() && !has_model_profile {
            continue;
        }
        let eligible_set: HashSet<&str> = eligible.iter().map(String::as_str).collect();
        let ready: Vec<&Value> = if has_model_profile {
            let profile = routing_scope::materialize_profile_with_sorting(&sorting, eligible, &model, &profiles);
            routing_scope::project_accounts_with_baseline(&baseline, &sorting, &profile)
                .into_iter()
                .filter(|acc| {
                    acc["enabled"] != false
                        && acc["hasCredentials"] != false
                        && eligible_set.contains(routing::provider_of(acc))
                })
                .collect()
        } else {
            global_ready
                .iter()
                .copied()
                .filter(|acc| eligible_set.contains(routing::provider_of(acc)))
                .collect()
        };
        let providers_set: HashSet<&str> = ready.iter().map(|acc| routing::provider_of(acc)).collect();
        let candidates: Vec<Value> = ready
            .iter()
            .take(8)
            .map(|acc| candidate_preview(acc, None, &mut label_cache))
            .collect();
        let id = format!("model:{model}");
        seen_ids.insert(parallel_policy::target_lookup_key(&id));
        targets.push(json!({
            "id": id,
            "kind": "model",
            "label": model,
            "modelId": model,
            "providerCount": providers_set.len(),
            "accountCount": ready.len(),
            "candidates": candidates,
        }));
    }

    // 3. 保留白名单中已保存但当前目录里暂未出现的条目（防止用户看不到自己之前勾选的项）
    for key in &snapshot.settings.enabled_targets {
        let lookup = parallel_policy::target_lookup_key(key);
        if seen_ids.contains(&lookup) {
            continue;
        }
        if let Some(model) = key.strip_prefix("model:") {
            targets.push(json!({
                "id": key,
                "kind": "model",
                "label": model,
                "modelId": model,
                "providerCount": 0,
                "accountCount": 0,
                "candidates": [],
                "missing": true,
            }));
        }
    }

    let model_last_used = state.request_stats().model_last_used();
    json!({
        "settings": snapshot.settings,
        "defaults": ParallelSettings::default(),
        "revision": parallel_policy::revision(snapshot),
        "configured": snapshot.configured,
        "targets": targets,
        "modelLastUsed": model_last_used.as_ref(),
    })
}

fn candidate_preview(
    account: &Value,
    member_model: Option<&str>,
    label_cache: &mut HashMap<String, String>,
) -> Value {
    let provider_id = routing::provider_of(account);
    let provider_label = label_cache
        .entry(provider_id.to_string())
        .or_insert_with(|| providers::label_of(provider_id))
        .clone();
    let id = routing::account_id(account).unwrap_or("");
    let raw_name = account
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| account.get("email").and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()))
        .unwrap_or(id);
    let name = match member_model.filter(|m| !m.is_empty()) {
        Some(model) => format!("{raw_name} · {model}"),
        None => raw_name.to_string(),
    };
    json!({
        "id": id,
        "name": name,
        "providerId": provider_id,
        "providerLabel": provider_label,
    })
}
