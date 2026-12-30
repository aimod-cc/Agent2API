//! 远端模式下的当前电脑本机 Agent 配置与资源管理（`/api/client-agents*`）。
//!
//! 职责边界：
//! - 客户端检测、配置文件读写、提示词 / Skill / MCP 资源、自定义路径偏好（`agent-paths.json`）
//!   与事务备份（`agent-backups/`）全部作用在**当前电脑**；
//! - 已保存的方案草稿按远端服务器 ID 隔离持久化在 `{config_dir}/remote-agent-profiles.json`，
//!   不启动本机网关、不触碰本机 `agent2api.db`；
//! - 网关地址取当前所连远程服务器的访问地址（`profile.base`），模型目录与网关 Key 凭证取自远程服务器。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde_json::{json, Value};

use agent2api_server::server::core::agents::{
    self, configuration_actions::ModelValidator, store::Backend, validate, GatewayContext,
    GatewayKeyRecord, Model, Profile,
};
use agent2api_server::server::core::crypto;
use agent2api_server::server::logging;

use super::{store, transport};

const PROFILES_FILE: &str = "remote-agent-profiles.json";

fn profiles_path() -> PathBuf {
    crate::gateway::config_dir().join(PROFILES_FILE)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn definition(value: &Value) -> Result<&'static agents::ClientDef, String> {
    agents::find(text(value, "clientId")).ok_or_else(|| "未知客户端".into())
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(raw.as_bytes())
        .into_owned()
        .collect()
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_gateway_keys(value: &Value) -> Vec<GatewayKeyRecord> {
    value
        .get("keys")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    if matches!(item.get("enabled"), Some(Value::Bool(false)))
                        || matches!(item.get("expired"), Some(Value::Bool(true)))
                    {
                        return None;
                    }
                    let id = item.get("id").and_then(Value::as_str)?.trim();
                    let key = item.get("key").and_then(Value::as_str)?.trim();
                    if id.is_empty() || key.is_empty() || crypto::is_envelope(key) {
                        return None;
                    }
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .unwrap_or(id);
                    Some(GatewayKeyRecord {
                        id: id.to_string(),
                        name: name.to_string(),
                        key: key.to_string(),
                        allowed_models: string_array(item.get("allowedModels")),
                        allowed_providers: string_array(item.get("allowedProviders")),
                        allowed_accounts: string_array(item.get("allowedAccounts")),
                        allowed_routing_groups: string_array(item.get("allowedRoutingGroups")),
                        list_modes: agent2api_server::server::core::api_keys::KeyListModes {
                            providers: agent2api_server::server::core::api_keys::ListMode::from_value_tolerant(
                                item.get("providerListMode"),
                            ),
                            accounts: agent2api_server::server::core::api_keys::ListMode::from_value_tolerant(
                                item.get("accountListMode"),
                            ),
                            routing_groups: agent2api_server::server::core::api_keys::ListMode::from_value_tolerant(
                                item.get("routingGroupListMode"),
                            ),
                            models: agent2api_server::server::core::api_keys::ListMode::from_value_tolerant(
                                item.get("modelListMode"),
                            ),
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 判断远端接口报错是否属于「目标路由不存在」（兼容旧版远端服务器回退）：
/// 服务端 404 JSON 拆包后的文案形如 `Not found: GET /api/...`（不含 `404`），
/// 非 JSON / 代理 404 则可能带 `HTTP 404`、`404` 或 `Not Found`。
pub(super) fn looks_like_not_found(error: &str) -> bool {
    let trimmed = error.trim();
    let lower = trimmed.to_ascii_lowercase();
    trimmed.contains("404")
        || trimmed.contains("接口不存在")
        || lower == "not found"
        || lower.contains("not found:")
}

/// 从当前所连远端服务器拉取网关上下文（基址、默认模型与可用网关 Key）。
///
/// 优先调用 `/api/agents/gateway-context`（轻量且含环境变量 Key 与默认模型）；
/// 兼容旧版远端服务器时自动回退到 `/api/keys`。
pub(super) async fn fetch_gateway_context(
    connection: Option<&str>,
) -> Result<(store::Profile, String, GatewayContext), String> {
    let (profile, conn, cred) = store::current(connection)?;
    if cred.is_none() {
        return Err("需要登录远端服务器".into());
    }
    let data = match transport::request(&conn, "GET", "/api/agents/gateway-context", None, None, false).await {
        Ok(value) => value,
        Err(error) if looks_like_not_found(&error) => {
            transport::request(&conn, "GET", "/api/keys", None, None, false).await?
        }
        Err(error) => return Err(error),
    };
    let default_model = data
        .get("defaultModel")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let keys = parse_gateway_keys(&data);
    let ctx = GatewayContext {
        base_url: profile.base.trim_end_matches('/').to_string(),
        default_model,
        keys,
        allow_remote_host: true,
    };
    Ok((profile, conn, ctx))
}

async fn fetch_remote_catalog_models(
    conn: &str,
    gateway_key_id: Option<&str>,
) -> Result<Vec<Model>, String> {
    let path = match gateway_key_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => {
            let encoded: String =
                url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
            format!("/api/agents/models?gatewayKeyId={encoded}")
        }
        None => "/api/agents/models".to_string(),
    };
    let data = transport::request(conn, "GET", &path, None, None, false).await?;
    let models = data
        .get("models")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<Model>(item.clone()).ok())
                .filter(|model| !model.id.trim().is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(models)
}

fn catalog_ids(models: &[Model]) -> HashSet<String> {
    models
        .iter()
        .map(|model| model.id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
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

fn operation_for(def: &agents::ClientDef, payload: &Value) -> Result<String, String> {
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
    backend: Backend<'_>,
    def: &agents::ClientDef,
    payload: &Value,
    draft: bool,
) -> Result<Profile, String> {
    let profiles = agents::store::load_client_from(backend, def.id)?;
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
    let mut profile = profiles
        .into_iter()
        .find(|profile| profile.id == wanted)
        .ok_or_else(|| "没有找到要应用的已保存方案".to_string())?;
    agents::model_config::normalize(def, &mut profile);
    Ok(profile)
}

/// 预判本次 preview / apply 是否需要从远端服务器拉取模型目录（用于能力同步与权限校验）。
/// 返回 `Some(Some(key_id))` 按指定网关 Key 过滤；`Some(None)` 拉取全量目录；`None` 跳过。
fn remote_catalog_request(
    def: &agents::ClientDef,
    payload: &Value,
    server_id: &str,
) -> Option<Option<String>> {
    let action = text(payload, "operation");
    if matches!(
        action,
        "config-delete" | "restore" | "disconnect" | "native-edit" | "native-delete"
    ) {
        return None;
    }
    if let Some(profile_val) = payload.get("profile") {
        if text(profile_val, "kind") != "gateway" {
            return None;
        }
        let auth_mode = text(profile_val, "authMode");
        return Some(
            (auth_mode.is_empty() || auth_mode == "gateway")
                .then(|| text(profile_val, "gatewayKeyId").to_string()),
        );
    }
    let wanted = text(payload, "profileId");
    if wanted.is_empty() {
        return None;
    }
    let path = profiles_path();
    let backend = Backend::File {
        path: &path,
        namespace: server_id,
    };
    let saved = agents::store::load_client_from(backend, def.id).ok();
    if let Some(target) = saved.and_then(|list| list.into_iter().find(|p| p.id == wanted)) {
        if target.kind != "gateway" {
            return None;
        }
        return Some((target.auth_mode == "gateway").then_some(target.gateway_key_id));
    }
    (action == "config-use").then_some(None)
}

async fn run_blocking<T>(action: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|error| format!("本机客户端操作执行中断：{error}"))?
}

fn parse_resource_route(pathname: &str) -> Option<(String, &str)> {
    let rest = pathname.strip_prefix("/api/client-agents/")?;
    let (raw_id, suffix) = rest.split_once('/')?;
    if !matches!(suffix, "resources" | "resources/preview" | "resources/apply") {
        return None;
    }
    let id = url::form_urlencoded::parse(format!("id={raw_id}").as_bytes())
        .next()
        .map(|(_, value)| value.into_owned())
        .unwrap_or_else(|| raw_id.to_string());
    Some((id, suffix))
}

/// 统一处理 `/api/client-agents*` 路由（仅在桌面远端模式下由 `commands::api_request` 拦截调用）。
pub async fn handle(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let (pathname, raw_query) = path.split_once('?').unwrap_or((path, ""));
    let query = parse_query(raw_query);

    if let Some((client_id, suffix)) = parse_resource_route(pathname) {
        let _ = store::current(connection)?;
        let payload = body.cloned().unwrap_or_else(|| json!({}));
        return match (method.to_ascii_uppercase().as_str(), suffix) {
            ("GET", "resources") => {
                let kind = query
                    .get("kind")
                    .cloned()
                    .unwrap_or_else(|| "prompt".to_string());
                let skill_id = query.get("id").cloned().unwrap_or_default();
                run_blocking(move || {
                    let def = agents::find(&client_id).ok_or("未知客户端")?;
                    if kind == "skill" {
                        agents::resources::skill(def, &skill_id)
                    } else {
                        agents::resources::snapshot(def, &kind)
                    }
                })
                .await
            }
            ("POST", "resources/preview") => {
                run_blocking(move || {
                    let def = agents::find(&client_id).ok_or("未知客户端")?;
                    agents::resources::create_preview_for(def, &payload, true)
                })
                .await
            }
            ("POST", "resources/apply") => {
                run_blocking(move || {
                    let def = agents::find(&client_id).ok_or("未知客户端")?;
                    agents::resources::apply_for(def, &payload, true)
                })
                .await
            }
            _ => Err("不支持的本机客户端资源接口".into()),
        };
    }

    let payload = body.cloned().unwrap_or_else(|| json!({}));
    match (method.to_ascii_uppercase().as_str(), pathname) {
        ("GET", "/api/client-agents") => {
            let force_refresh = matches!(
                query.get("refresh").map(|v| v.trim()),
                Some("1" | "true" | "TRUE")
            );
            let (profile, _, ctx) = fetch_gateway_context(connection).await?;
            let server_id = profile.id;
            run_blocking(move || {
                let file = profiles_path();
                let backend = Backend::File {
                    path: &file,
                    namespace: &server_id,
                };
                Ok(agents::snapshot_with_context(&ctx, backend, force_refresh))
            })
            .await
        }
        ("POST", "/api/client-agents/profiles") => {
            let (profile, _, ctx) = fetch_gateway_context(connection).await?;
            let server_id = profile.id;
            run_blocking(move || {
                let def = definition(&payload)?;
                let file = profiles_path();
                let backend = Backend::File {
                    path: &file,
                    namespace: &server_id,
                };
                let action = text(&payload, "action");
                if action == "path" {
                    let install_dir = payload.get("installDir").map(|_| text(&payload, "installDir"));
                    agents::paths::save_override_with_install_dir(
                        def,
                        text(&payload, "configPath"),
                        install_dir,
                    )?;
                    return Ok(agents::snapshot_with_context(&ctx, backend, false));
                }
                if action == "config-save" {
                    validate::with_gateway_context(&ctx, || {
                        agents::configuration_actions::save_with(def, &payload, backend, 0)
                    })?;
                    return Ok(agents::snapshot_with_context(&ctx, backend, false));
                }
                if action == "config-remove" {
                    validate::with_gateway_context(&ctx, || {
                        agents::configuration_actions::remove_saved_with(def, &payload, backend, 0)
                    })?;
                    return Ok(agents::snapshot_with_context(&ctx, backend, false));
                }
                validate::with_gateway_context(&ctx, || -> Result<(), String> {
                    let current = agents::store::load_client_from(backend, def.id)?;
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
                            agents::validate::require_gateway_url_for(&profile, &ctx.base_url)?;
                            profile.updated_at = logging::now_ms();
                        } else if let Some(old) = old {
                            profile.updated_at = old.updated_at;
                        }
                        profiles.push(profile);
                    }
                    agents::store::save_client_into(
                        backend,
                        def.id,
                        &profiles,
                        text(&payload, "revision"),
                    )
                })?;
                Ok(agents::snapshot_with_context(&ctx, backend, false))
            })
            .await
        }
        ("POST", "/api/client-agents/preview") => {
            let (profile, conn, ctx) = fetch_gateway_context(connection).await?;
            let def = definition(&payload)?;
            let remote_models =
                if let Some(key_id) = remote_catalog_request(def, &payload, &profile.id) {
                    fetch_remote_catalog_models(&conn, key_id.as_deref()).await?
                } else {
                    Vec::new()
                };
            let server_id = profile.id;
            run_blocking(move || {
                let file = profiles_path();
                let backend = Backend::File {
                    path: &file,
                    namespace: &server_id,
                };
                validate::with_gateway_context(&ctx, || {
                    let path = agents::paths::detect(def).path;
                    let action = text(&payload, "operation");
                    if action.starts_with("config-") {
                        return agents::configuration_actions::create_preview_with(
                            def,
                            &payload,
                            backend,
                            ModelValidator::RemoteCatalog(&remote_models),
                            0,
                        );
                    }
                    if action == "codex-context" {
                        return agents::codex_context::create_preview(def, &path, &payload);
                    }
                    if action == "native-edit" || action == "native-delete" {
                        return agents::native::create_preview(def, &path, &payload, 0);
                    }
                    if action == "restore" || action == "disconnect" {
                        return agents::apply::restore_preview(def, &path, action == "disconnect");
                    }
                    let mut selected = selected_profile(backend, def, &payload, true)?;
                    let sync_all = payload
                        .get("syncCatalog")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    agents::catalog::sync_profile_models(def, Some(&path), &mut selected, None, sync_all, &remote_models);
                    let allowed_ids = catalog_ids(&remote_models);
                    agents::catalog::validate_profile_against_ids(&selected, &allowed_ids)?;
                    agents::preview::create(
                        def,
                        &path,
                        &selected,
                        &operation_for(def, &payload)?,
                        0,
                    )
                })
            })
            .await
        }
        ("POST", "/api/client-agents/apply") => {
            let (profile, conn, ctx) = fetch_gateway_context(connection).await?;
            let def = definition(&payload)?;
            let remote_models =
                if let Some(key_id) = remote_catalog_request(def, &payload, &profile.id) {
                    fetch_remote_catalog_models(&conn, key_id.as_deref()).await?
                } else {
                    Vec::new()
                };
            let server_id = profile.id;
            run_blocking(move || {
                let file = profiles_path();
                let backend = Backend::File {
                    path: &file,
                    namespace: &server_id,
                };
                let applied = validate::with_gateway_context(&ctx, || {
                    let path = agents::paths::detect(def).path;
                    let action = text(&payload, "operation");
                    if action.starts_with("config-") {
                        agents::configuration_actions::apply_with(
                            def,
                            &payload,
                            backend,
                            ModelValidator::RemoteCatalog(&remote_models),
                            0,
                        )
                    } else if action == "codex-context" {
                        agents::codex_context::apply(def, &path, &payload)
                    } else if action == "native-edit" || action == "native-delete" {
                        agents::native::apply(def, &path, &payload, 0)
                    } else {
                        let mut selected = selected_profile(backend, def, &payload, false)?;
                        let sync_all = payload
                            .get("syncCatalog")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        agents::catalog::sync_profile_models(def, Some(&path), &mut selected, None, sync_all, &remote_models);
                        let allowed_ids = catalog_ids(&remote_models);
                        agents::catalog::validate_profile_against_ids(&selected, &allowed_ids)?;
                        agents::apply::apply(
                            def,
                            &path,
                            &selected,
                            &operation_for(def, &payload)?,
                            text(&payload, "token"),
                            0,
                        )
                    }
                })?;
                let mut snapshot = agents::snapshot_with_context(&ctx, backend, false);
                if let Some(object) = snapshot.as_object_mut() {
                    object.insert("applied".into(), applied);
                }
                Ok(snapshot)
            })
            .await
        }
        ("POST", "/api/client-agents/restore") => {
            let (profile, _, ctx) = fetch_gateway_context(connection).await?;
            let server_id = profile.id;
            run_blocking(move || {
                let def = definition(&payload)?;
                let file = profiles_path();
                let backend = Backend::File {
                    path: &file,
                    namespace: &server_id,
                };
                let path = agents::paths::detect(def).path;
                let restored = agents::apply::restore(
                    def,
                    &path,
                    text(&payload, "operation") == "disconnect",
                    text(&payload, "token"),
                )?;
                let mut snapshot = agents::snapshot_with_context(&ctx, backend, false);
                if let Some(object) = snapshot.as_object_mut() {
                    object.insert("restored".into(), restored);
                }
                Ok(snapshot)
            })
            .await
        }
        ("POST", "/api/client-agents/import") => {
            let (profile, _, ctx) = fetch_gateway_context(connection).await?;
            let server_id = profile.id;
            run_blocking(move || {
                let def = definition(&payload)?;
                let file = profiles_path();
                let backend = Backend::File {
                    path: &file,
                    namespace: &server_id,
                };
                let path = agents::paths::detect(def).path;
                let mut live = agents::discover::read(def, &path)?;
                for item in &mut live {
                    item.kind = agents::kind_of(&item.base_url, &ctx.base_url).into();
                }
                if !payload
                    .get("adopt")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    return Ok(json!({
                        "profiles": live.iter().map(Profile::view).collect::<Vec<_>>()
                    }));
                }
                let current = agents::store::load_client_from(backend, def.id)?;
                let mut merged = current.clone();
                let mut count = 0;
                for mut item in live {
                    if merged.iter().any(|entry| {
                        entry.native.source_id == item.native.source_id
                            && same_profile(entry, &item)
                    }) {
                        continue;
                    }
                    if merged.iter().any(|entry| entry.id == item.id) {
                        let base_id = item.id.clone();
                        let mut suffix = 2;
                        while merged
                            .iter()
                            .any(|entry| entry.id == format!("{base_id}-{suffix}"))
                        {
                            suffix += 1;
                        }
                        item.id = format!("{base_id}-{suffix}");
                    }
                    item.updated_at = logging::now_ms();
                    merged.push(item);
                    count += 1;
                }
                if count > 0 {
                    agents::store::save_client_into(
                        backend,
                        def.id,
                        &merged,
                        text(&payload, "revision"),
                    )?;
                }
                let mut snapshot = agents::snapshot_with_context(&ctx, backend, false);
                if let Some(object) = snapshot.as_object_mut() {
                    object.insert("imported".into(), json!({ "clientId": def.id, "count": count }));
                }
                Ok(snapshot)
            })
            .await
        }
        _ => Err("不支持的本机客户端配置接口".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent2api_server::server::core::agents::{self, Model};

    #[test]
    fn parse_resource_route_extracts_client_id_and_suffix() {
        assert_eq!(
            parse_resource_route("/api/client-agents/claude-code/resources"),
            Some(("claude-code".into(), "resources"))
        );
        assert_eq!(
            parse_resource_route("/api/client-agents/vscode-copilot/resources/preview"),
            Some(("vscode-copilot".into(), "resources/preview"))
        );
        assert_eq!(
            parse_resource_route("/api/client-agents/workbuddy/resources/apply"),
            Some(("workbuddy".into(), "resources/apply"))
        );
        assert_eq!(parse_resource_route("/api/client-agents/profiles"), None);
    }

    #[test]
    fn looks_like_not_found_matches_server_envelope_and_http_404() {
        assert!(looks_like_not_found("Not found: GET /api/agents/gateway-context"));
        assert!(looks_like_not_found("Not found: GET /api/tools/custom-mcps/foo/install-spec"));
        assert!(looks_like_not_found("not found: GET /api/tools/custom-skills/bar/package"));
        assert!(looks_like_not_found("HTTP 404"));
        assert!(looks_like_not_found("服务器未返回 Agent2API 数据（HTTP 404 Not Found）"));
        assert!(looks_like_not_found("Not Found"));
        assert!(looks_like_not_found("接口不存在"));

        assert!(!looks_like_not_found("需要登录远端服务器"));
        assert!(!looks_like_not_found("HTTP 401"));
        assert!(!looks_like_not_found("未找到该自定义 MCP"));
        assert!(!looks_like_not_found("等待服务器 https://example.com 响应超时"));
    }

    #[test]
    fn parse_gateway_keys_skips_disabled_and_unreadable_envelopes() {
        let data = json!({
            "keys": [
                { "id": "k1", "name": "Prod", "key": "sk-live-12345678", "enabled": true, "allowedModels": ["m1"] },
                { "id": "k2", "name": "Disabled", "key": "sk-disabled-1234", "enabled": false },
                { "id": "k3", "name": "Broken", "key": "enc1:opaque-ciphertext", "enabled": true },
                { "id": "env", "name": "环境变量 Key", "key": "sk-env-99999999" }
            ]
        });
        let keys = parse_gateway_keys(&data);
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].id, "k1");
        assert_eq!(keys[0].allowed_models, vec!["m1"]);
        assert_eq!(keys[1].id, "env");
    }

    #[test]
    fn remote_gateway_context_validates_remote_origin_and_key_scope() {
        let ctx = GatewayContext {
            base_url: "https://remote.example.com:8443".into(),
            default_model: "m1".into(),
            keys: vec![GatewayKeyRecord {
                id: "k1".into(),
                name: "Key 1".into(),
                key: "sk-remote-abcdef".into(),
                allowed_models: vec!["m1".into()],
                allowed_providers: Vec::new(),
                allowed_accounts: Vec::new(),
                allowed_routing_groups: Vec::new(),
                list_modes: agent2api_server::server::core::api_keys::KeyListModes::default(),
            }],
            allow_remote_host: true,
        };
        let workbuddy = agents::find("workbuddy").unwrap();
        let mut p = Profile::new(
            "p-1",
            "Remote",
            "openai_chat",
            "https://remote.example.com:8443/v1",
        );
        p.kind = "gateway".into();
        p.auth_mode = "gateway".into();
        p.gateway_key_id = "k1".into();
        p.model = "m1".into();
        p.models = vec![Model {
            id: "m1".into(),
            name: "M1".into(),
            context_window: Some(128_000),
            max_output_tokens: Some(8_192),
            ..Default::default()
        }];

        assert!(validate::profile_at(workbuddy, None, &p).is_err());

        validate::with_gateway_context(&ctx, || {
            assert!(validate::profile_at(workbuddy, None, &p).is_ok());
            assert!(validate::require_gateway_url(&p, 0).is_ok());
            assert_eq!(
                validate::credential(&p).unwrap().as_deref(),
                Some("sk-remote-abcdef")
            );

            let mut wrong = p.clone();
            wrong.base_url = "https://other.example.com/v1".into();
            assert!(validate::profile_at(workbuddy, None, &wrong).is_err());
        });
    }
}
