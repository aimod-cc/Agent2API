//! 客户端配置管理：草稿保存不写客户端；应用与恢复必须持有准确预览的确认令牌。

use axum::{body::Bytes, extract::{Query, State}, response::Response};
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::server::{
    core::agents::{self, Profile},
    errors::management_error,
    http::{ok_json, parse_body},
    ServerState,
};

fn payload(body: &Bytes) -> Result<Value, String> {
    parse_body(body).map_err(|_| "请求内容不是有效 JSON".into())
}
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("").trim()
}
fn definition(value: &Value) -> Result<&'static agents::ClientDef, String> {
    agents::find(text(value, "clientId")).ok_or_else(|| "未知客户端".into())
}

fn response(result: Result<Value, String>) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => management_error(
            if error.contains("已被其他")
                || error.contains("已变化")
                || error.contains("已被其他窗口")
            {
                409
            } else {
                400
            },
            error,
        ),
    }
}

async fn run_json(
    state: ServerState,
    action: impl FnOnce(&ServerState) -> Result<Value, String> + Send + 'static,
) -> Response {
    let result = crate::server::core::blocking::run(move || {
        agents::with_local_gateway(&state, || action(&state))
    }).await;
    match result {
        Ok(result) => response(result),
        Err(error) => management_error(500, error.to_string()),
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    refresh: Option<String>,
}

pub async fn list_agents(
    State(state): State<ServerState>,
    Query(query): Query<ListQuery>,
) -> Response {
    let force_refresh = matches!(
        query.refresh.as_deref().map(str::trim),
        Some("1" | "true" | "TRUE")
    );
    run_json(state, move |state| Ok(agents::snapshot_with_options(state.port, force_refresh))).await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuery {
    gateway_key_id: Option<String>,
}

pub async fn list_models(State(state): State<ServerState>, Query(query): Query<ModelQuery>) -> Response {
    run_json(state, move |state| {
        agents::catalog::models(state.store(), query.gateway_key_id.as_deref())
            .map(|models| json!({ "models": models }))
    })
    .await
}

/// GET /api/agents/gateway-context —— 供桌面远端模式读取默认模型与可用网关 Key（不触发服务端本机客户端扫描）。
pub async fn gateway_context(State(state): State<ServerState>) -> Response {
    run_json(state, move |state| {
        let ctx = agents::local_gateway_context(state.port);
        let keys: Vec<Value> = ctx
            .keys
            .into_iter()
            .map(|key| {
                json!({
                    "id": key.id,
                    "name": key.name,
                    "key": key.key,
                    "allowedModels": key.allowed_models,
                    "allowedProviders": key.allowed_providers,
                    "allowedAccounts": key.allowed_accounts,
                    "allowedRoutingGroups": key.allowed_routing_groups,
                    "providerListMode": key.list_modes.providers.as_str(),
                    "accountListMode": key.list_modes.accounts.as_str(),
                    "routingGroupListMode": key.list_modes.routing_groups.as_str(),
                    "modelListMode": key.list_modes.models.as_str(),
                })
            })
            .collect();
        Ok(json!({
            "defaultModel": ctx.default_model,
            "keys": keys,
        }))
    })
    .await
}

pub async fn save_profiles(State(state): State<ServerState>, body: Bytes) -> Response {
    run_json(state, move |state| {
        let payload = payload(&body)?;
        let def = definition(&payload)?;
        // 路径偏好不改变客户端自身的配置加载位置。
        if text(&payload, "action") == "path" {
            let install_dir = payload.get("installDir").map(|_| text(&payload, "installDir"));
            agents::paths::save_override_with_install_dir(
                def,
                text(&payload, "configPath"),
                install_dir,
            )?;
            return Ok(agents::snapshot(state.port));
        }
        if text(&payload, "action") == "config-save" {
            agents::configuration_actions::save(def, &payload, state.db(), state.port)?;
            return Ok(agents::snapshot(state.port));
        }
        if text(&payload, "action") == "config-remove" {
            agents::configuration_actions::remove_saved(def, &payload, state.db(), state.port)?;
            return Ok(agents::snapshot(state.port));
        }
        let current = agents::store::load_client(def.id)?;
        let config_path = agents::paths::detect(def).path;
        let items = payload
            .get("profiles")
            .and_then(Value::as_array)
            .ok_or("profiles 必须是数组")?;
        if items.len() > 200 {
            return Err("最多保存 200 套方案".into());
        }
        let mut profiles = Vec::new();
        let mut ids = HashSet::new();
        for item in items {
            let old = current
                .iter()
                .find(|profile| profile.id == text(item, "id"));
            let mut profile = agents::store::from_request(item, old)?;
            agents::model_config::normalize_at(def, Some(&config_path), &mut profile);
            if !ids.insert(profile.id.clone()) || profile.id.is_empty() {
                return Err("方案 ID 不能为空或重复".into());
            }
            let unchanged = old.is_some_and(|old| same_profile(old, &profile));
            if !unchanged {
                agents::validate::profile_at(def, Some(&config_path), &profile)?;
                agents::validate::require_gateway_url(&profile, state.port)?;
                profile.updated_at = crate::server::logging::now_ms();
            } else if let Some(old) = old {
                profile.updated_at = old.updated_at;
            }
            profiles.push(profile);
        }
        agents::store::save_client(state.db(), def.id, &profiles, text(&payload, "revision"))?;
        Ok(agents::snapshot(state.port))
    })
    .await
}

fn same_profile(a: &Profile, b: &Profile) -> bool {
    a.name == b.name
        && a.kind == b.kind
        && a.protocol == b.protocol
        && a.base_url == b.base_url
        && a.model == b.model
        && a.effort == b.effort
        && a.enabled == b.enabled
        && a.default == b.default
        && a.models == b.models
        && a.claude_models == b.claude_models
        && a.auth_mode == b.auth_mode
        && a.api_key == b.api_key
        && a.env_key == b.env_key
        && a.gateway_key_id == b.gateway_key_id
        && a.note == b.note
}

fn operation(def: &agents::ClientDef, payload: &Value) -> Result<String, String> {
    let operation = text(payload, "operation");
    let operation = if operation.is_empty() {
        if def.behavior == "single" {
            "default"
        } else {
            "apply"
        }
    } else {
        operation
    };
    if !["apply", "default"].contains(&operation) {
        return Err("应用操作无效".into());
    }
    if operation == "default" && !def.default_model {
        return Err("这个客户端没有本页可修改的默认模型字段".into());
    }
    Ok(operation.into())
}

fn selected_profile(
    def: &agents::ClientDef,
    payload: &Value,
    draft: bool,
) -> Result<Profile, String> {
    let profiles = agents::store::load_client(def.id)?;
    if draft {
        if let Some(value) = payload.get("profile") {
            let old = profiles
                .iter()
                .find(|profile| profile.id == text(value, "id"));
            let mut profile = agents::store::from_request(value, old)?;
            agents::model_config::normalize(def, &mut profile);
            return Ok(profile);
        }
    }
    let wanted = text(payload, "profileId");
    let mut profile = profiles.into_iter().find(|profile| profile.id == wanted)
        .ok_or_else(|| "没有找到要应用的已保存方案".to_string())?;
    agents::model_config::normalize(def, &mut profile);
    Ok(profile)
}

pub async fn preview_profile(State(state): State<ServerState>, body: Bytes) -> Response {
    run_json(state, move |state| {
        let payload = payload(&body)?;
        let def = definition(&payload)?;
        let path = agents::paths::detect(def).path;
        let action = text(&payload, "operation");
        if action.starts_with("config-") {
            return agents::configuration_actions::create_preview(def, &payload, state.store(), state.port);
        }
        if action == "codex-context" {
            return agents::codex_context::create_preview(def, &path, &payload);
        }
        if action == "native-edit" || action == "native-delete" {
            return agents::native::create_preview(def, &path, &payload, state.port);
        }
        if action == "restore" || action == "disconnect" {
            return agents::apply::restore_preview(def, &path, action == "disconnect");
        }
        let mut profile = selected_profile(def, &payload, true)?;
        let sync_all = payload
            .get("syncCatalog")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        agents::catalog::sync_profile(state.store(), def, Some(&path), &mut profile, None, sync_all)?;
        agents::catalog::validate_profile(state.store(), &profile)?;
        agents::preview::create(def, &path, &profile, &operation(def, &payload)?, state.port)
    })
    .await
}

pub async fn apply_profile(State(state): State<ServerState>, body: Bytes) -> Response {
    run_json(state, move |state| {
        let payload = payload(&body)?;
        let def = definition(&payload)?;
        let path = agents::paths::detect(def).path;
        let action = text(&payload, "operation");
        let applied = if action.starts_with("config-") {
            agents::configuration_actions::apply(def, &payload, state.store(), state.db(), state.port)?
        } else if action == "codex-context" {
            agents::codex_context::apply(def, &path, &payload)?
        } else if action == "native-edit" || action == "native-delete" {
            agents::native::apply(def, &path, &payload, state.port)?
        } else {
            let mut profile = selected_profile(def, &payload, false)?;
            let sync_all = payload
                .get("syncCatalog")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            agents::catalog::sync_profile(state.store(), def, Some(&path), &mut profile, None, sync_all)?;
            agents::catalog::validate_profile(state.store(), &profile)?;
            agents::apply::apply(def, &path, &profile, &operation(def, &payload)?, text(&payload, "token"), state.port)?
        };
        let mut snapshot = agents::snapshot(state.port);
        if let Some(object) = snapshot.as_object_mut() {
            object.insert("applied".into(), applied);
        }
        Ok(snapshot)
    })
    .await
}

pub async fn restore_client(State(state): State<ServerState>, body: Bytes) -> Response {
    run_json(state, move |state| {
        let payload = payload(&body)?;
        let def = definition(&payload)?;
        let path = agents::paths::detect(def).path;
        let restored = agents::apply::restore(
            def,
            &path,
            text(&payload, "operation") == "disconnect",
            text(&payload, "token"),
        )?;
        let mut snapshot = agents::snapshot(state.port);
        if let Some(object) = snapshot.as_object_mut() {
            object.insert("restored".into(), restored);
        }
        Ok(snapshot)
    })
    .await
}

pub async fn import_client(State(state): State<ServerState>, body: Bytes) -> Response {
    run_json(state, move |state| {
        let payload = payload(&body)?;
        let def = definition(&payload)?;
        let path = agents::paths::detect(def).path;
        let mut live = agents::discover::read(def, &path)?;
        let gateway = agents::validate::gateway_base_or(state.port);
        for profile in &mut live {
            profile.kind = agents::kind_of(&profile.base_url, &gateway).into();
        }
        if !payload
            .get("adopt")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(json!({ "profiles": live.iter().map(Profile::view).collect::<Vec<_>>() }));
        }
        let current = agents::store::load_client(def.id)?;
        let mut merged = current.clone();
        let mut count = 0;
        for mut profile in live {
            if merged.iter().any(|entry| {
                entry.native.source_id == profile.native.source_id && same_profile(entry, &profile)
            }) {
                continue;
            }
            if merged.iter().any(|entry| entry.id == profile.id) {
                let base_id = profile.id.clone();
                let mut suffix = 2;
                while merged
                    .iter()
                    .any(|entry| entry.id == format!("{base_id}-{suffix}"))
                {
                    suffix += 1;
                }
                profile.id = format!("{base_id}-{suffix}");
            }
            profile.updated_at = crate::server::logging::now_ms();
            merged.push(profile);
            count += 1;
        }
        if count > 0 {
            agents::store::save_client(state.db(), def.id, &merged, text(&payload, "revision"))?;
        }
        let mut snapshot = agents::snapshot(state.port);
        if let Some(object) = snapshot.as_object_mut() {
            object.insert("imported".into(), json!({"clientId":def.id,"count":count}));
        }
        Ok(snapshot)
    })
    .await
}

pub async fn get_local_direct(State(state): State<ServerState>) -> Response {
    let stats = state.request_stats();
    match crate::server::core::blocking::run(move || {
        Ok::<Value, String>(crate::server::core::local_direct::status_json(&stats))
    })
    .await
    {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err(error)) => management_error(400, error),
        Err(error) => management_error(500, error.to_string()),
    }
}

pub async fn update_local_direct(
    State(state): State<ServerState>,
    body: Bytes,
) -> Response {
    let body = match payload(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, error),
    };
    let stats = state.request_stats();
    let updated = match crate::server::core::blocking::run(move || {
        let saved = crate::server::core::local_direct::settings::update_from_json(&body)?;
        crate::server::core::local_direct::notify_settings_changed();
        Ok::<(bool, Value), String>((
            saved.enabled,
            crate::server::core::local_direct::status_json(&stats),
        ))
    })
    .await
    {
        Ok(Ok(pair)) => pair,
        Ok(Err(error)) => return management_error(400, error),
        Err(error) => return management_error(500, error.to_string()),
    };

    if updated.0 {
        crate::server::core::local_direct::trigger_background_sync(
            state.request_stats(),
            Some(state.store().clone()),
            false,
            None,
        );
    }
    let mut status = updated.1;
    if let Some(obj) = status.as_object_mut() {
        obj.insert("success".to_string(), Value::Bool(true));
    }
    ok_json(status)
}

pub async fn sync_local_direct(
    State(state): State<ServerState>,
    body: Bytes,
) -> Response {
    let parsed = if body.is_empty() {
        Value::Null
    } else {
        match payload(&body) {
            Ok(value) => value,
            Err(error) => return management_error(400, error),
        }
    };
    let force_rescan = parsed
        .get("forceRescan")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let agent_id = parsed
        .get("agentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    match crate::server::core::local_direct::sync_now(
        state.request_stats(),
        Some(state.store().clone()),
        force_rescan,
        agent_id,
    )
    .await
    {
        Ok(value) => ok_json(value),
        Err(error) => management_error(500, error),
    }
}

fn valid_device_id(raw: &str) -> bool {
    let len = raw.len();
    (1..=64).contains(&len)
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClientStatsQuery {
    device_id: Option<String>,
}

/// GET /api/agents/local-direct/client-stats?deviceId=... —— 查询指定远程客户端电脑已上报到本服务器的采集统计。
pub async fn client_local_direct_stats(
    State(state): State<ServerState>,
    Query(query): Query<ClientStatsQuery>,
) -> Response {
    let device_id = query
        .device_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if !valid_device_id(&device_id) {
        return management_error(400, "缺少有效的 deviceId");
    }
    let stats = state.request_stats();
    match crate::server::core::blocking::run(move || {
        let map = stats.local_direct_agent_stats_for_device(&device_id);
        Ok::<Value, String>(json!({
            "deviceId": device_id,
            "stats": map,
        }))
    })
    .await
    {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err(error)) => management_error(400, error),
        Err(error) => management_error(500, error.to_string()),
    }
}

/// POST /api/agents/local-direct/ingest —— 接收远程桌面客户端在本机扫描到的直连用量统计并汇总入库（不含对话原文）。
pub async fn ingest_client_local_direct(
    State(state): State<ServerState>,
    body: Bytes,
) -> Response {
    const MAX_RECORDS_PER_BATCH: usize = 500;
    let parsed = match payload(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, error),
    };
    let device_id = text(&parsed, "deviceId").to_string();
    if !valid_device_id(&device_id) {
        return management_error(400, "缺少有效的 deviceId");
    }
    let device_name: String = text(&parsed, "deviceName").chars().take(64).collect();
    let collector_id = text(&parsed, "collectorId").to_ascii_lowercase();
    if !crate::server::core::local_direct::manifest::is_valid_slug(&collector_id) {
        return management_error(400, "缺少有效的 collectorId");
    }
    let collector_name = {
        let raw = text(&parsed, "collectorName");
        if raw.is_empty() {
            collector_id.clone()
        } else {
            raw.chars().take(64).collect()
        }
    };
    let Some(raw_records) = parsed.get("records").and_then(Value::as_array) else {
        return management_error(400, "records 必须是数组");
    };
    if raw_records.len() > MAX_RECORDS_PER_BATCH {
        return management_error(
            400,
            format!("单批最多上报 {MAX_RECORDS_PER_BATCH} 条采集记录"),
        );
    }
    let mut records = Vec::with_capacity(raw_records.len());
    for item in raw_records {
        match serde_json::from_value::<crate::server::core::local_direct::protocol::CollectorScanRecord>(
            item.clone(),
        ) {
            Ok(rec) => records.push(rec),
            Err(err) => return management_error(400, format!("采集记录格式无效：{err}")),
        }
    }

    let stats = state.request_stats();
    let store = state.store().clone();
    match crate::server::core::blocking::run(move || {
        let now_ms = crate::server::logging::now_ms();
        let account_names = store.antigravity_email_names();
        let items: Vec<_> = records
            .into_iter()
            .filter_map(|rec| {
                crate::server::core::local_direct::protocol::record_to_ingest_item_for_device(
                    &collector_id,
                    &collector_name,
                    &account_names,
                    rec,
                    now_ms,
                    &device_id,
                    &device_name,
                )
            })
            .collect();
        let report = stats
            .ingest_local_direct(items, &[])
            .ok_or_else(|| "数据库不可用，无法写入本机直连采集记录".to_string())?;
        if report.inserted > 0 {
            let host_label = if device_name.is_empty() {
                device_id.as_str()
            } else {
                device_name.as_str()
            };
            let msg = format!(
                "已接收客户端「{host_label}」上报的 {} 条本机直连请求（去重网关同源 {} 条）",
                report.inserted, report.deduped_gateway
            );
            crate::server::logging::log_event(
                "info",
                "server",
                &format!("[LocalDirect] {msg}"),
                Some(json!({
                    "routine": true,
                    "component": "LocalDirect",
                    "deviceId": device_id,
                    "deviceName": device_name,
                    "collector": collector_id,
                    "inserted": report.inserted,
                    "dedupedGateway": report.deduped_gateway,
                })),
            );
        }
        let device_stats = stats.local_direct_agent_stats_for_device(&device_id);
        Ok::<Value, String>(json!({
            "success": true,
            "report": report,
            "stats": device_stats,
        }))
    })
    .await
    {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err(error)) => management_error(400, error),
        Err(error) => management_error(500, error.to_string()),
    }
}

/// PUT /api/agents/local-direct/device-name —— 更新指定远端客户端设备在历史本机直连记录中的别名。
pub async fn rename_client_local_direct_device(
    State(state): State<ServerState>,
    body: Bytes,
) -> Response {
    let parsed = match payload(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, error),
    };
    let device_id = text(&parsed, "deviceId").to_string();
    if !valid_device_id(&device_id) {
        return management_error(400, "缺少有效的 deviceId");
    }
    let raw_name = text(&parsed, "deviceName");
    if raw_name.is_empty() {
        return management_error(400, "设备名称不能为空");
    }
    if raw_name.chars().any(char::is_control) {
        return management_error(400, "设备名称不能包含控制字符");
    }
    let device_name: String = raw_name.chars().take(48).collect();
    let stats = state.request_stats();
    match crate::server::core::blocking::run(move || {
        let updated = stats.rename_local_direct_device(&device_id, &device_name)?;
        Ok::<Value, String>(json!({
            "success": true,
            "deviceId": device_id,
            "deviceName": device_name,
            "updated": updated,
        }))
    })
    .await
    {
        Ok(Ok(value)) => ok_json(value),
        Ok(Err(error)) => management_error(400, error),
        Err(error) => management_error(500, error.to_string()),
    }
}
