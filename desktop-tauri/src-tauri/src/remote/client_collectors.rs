//! 远端模式下的当前电脑本机采集插件管理与配置。
//!
//! 职责边界：
//! - 管理安装在当前电脑 `{config_dir}/local-collectors/` 的离线只读 WASM 采集插件，
//!   不启动本机网关、不触碰本机 `agent2api.db`；
//! - 复用远端服务器已同步的官方 / 社区 / 自定义源商店目录，在当前电脑本地完成下载、
//!   校验（官方 Ed25519 签名或第三方权限预览确认）与落盘；
//! - 读写当前电脑的设备身份与采集配置，供 `client_collectors_sync` 执行本地扫描与上报。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use agent2api_server::server::core::agents::files::write_atomic;
use agent2api_server::server::core::local_direct::{
    manifest::{self, AllowedRootSpec, CollectorRegistry, PreparedCollectorZip},
    roots, settings, store_remote,
};
use agent2api_server::server::core::plugin_host::{third_party, PackInstallSource};
use agent2api_server::server::logging;
use agent2api_server::server::request_stats::LocalDirectAgentStats;

use super::client_collectors_sync as sync;
use super::{store, transport};

const DEVICE_FILE: &str = "remote-collector-device.json";
const SETTINGS_FILE: &str = "remote-collector-settings.json";
const MAX_ICON_BYTES: usize = 256 * 1024;
const STAGED_TTL_MS: i64 = 10 * 60_000;
const MAX_STAGED: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceIdentity {
    pub device_id: String,
    pub device_name: String,
}

struct StagedThirdParty {
    created_at: i64,
    prepared: PreparedCollectorZip,
    source: PackInstallSource,
}

fn device_cache() -> &'static Mutex<Option<DeviceIdentity>> {
    static CACHE: OnceLock<Mutex<Option<DeviceIdentity>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn staged_store() -> &'static Mutex<HashMap<String, StagedThirdParty>> {
    static STORE: OnceLock<Mutex<HashMap<String, StagedThirdParty>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn device_path() -> PathBuf {
    crate::gateway::config_dir().join(DEVICE_FILE)
}

fn settings_path() -> PathBuf {
    crate::gateway::config_dir().join(SETTINGS_FILE)
}

fn random_hex(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    let _ = getrandom::getrandom(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn detect_host_name() -> String {
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(48).collect();
            }
        }
    }
    "当前电脑".to_string()
}

/// 读取或生成当前电脑的持久化设备身份（同一台电脑稳定不变，用于多机上报隔离与原机预览）。
pub fn device_identity() -> DeviceIdentity {
    if let Ok(guard) = device_cache().lock() {
        if let Some(id) = guard.as_ref() {
            return id.clone();
        }
    }
    let path = device_path();
    if let Ok(bytes) = fs::read(&path) {
        if let Ok(mut parsed) = serde_json::from_slice::<DeviceIdentity>(&bytes) {
            if !parsed.device_id.trim().is_empty() {
                if parsed.device_name.trim().is_empty() {
                    parsed.device_name = detect_host_name();
                }
                if let Ok(mut guard) = device_cache().lock() {
                    *guard = Some(parsed.clone());
                }
                return parsed;
            }
        }
    }
    let created = DeviceIdentity {
        device_id: format!("pc-{}", random_hex(12)),
        device_name: detect_host_name(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&created) {
        let _ = write_atomic(&path, text.as_bytes());
    }
    if let Ok(mut guard) = device_cache().lock() {
        *guard = Some(created.clone());
    }
    created
}

/// 修改当前电脑的持久化设备别名（保留稳定的 `device_id`，立即写入本地文件并刷新内存缓存）。
pub fn update_device_name(raw_name: &str) -> Result<DeviceIdentity, String> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Err("设备名称不能为空".to_string());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("设备名称不能包含控制字符".to_string());
    }
    let next_name: String = trimmed.chars().take(48).collect();
    let mut current = device_identity();
    current.device_name = next_name;
    let text = serde_json::to_string_pretty(&current)
        .map_err(|err| format!("序列化设备信息失败：{err}"))?;
    write_atomic(&device_path(), text.as_bytes())
        .map_err(|err| format!("保存设备名称失败：{err}"))?;
    if let Ok(mut guard) = device_cache().lock() {
        *guard = Some(current.clone());
    }
    Ok(current)
}

pub fn load_settings() -> settings::LocalDirectSettings {
    let path = settings_path();
    let parsed = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<settings::LocalDirectSettings>(&bytes).ok())
        .unwrap_or_default();
    settings::normalize_settings(parsed).unwrap_or_default()
}

pub fn save_settings(
    cfg: &settings::LocalDirectSettings,
) -> Result<settings::LocalDirectSettings, String> {
    let normalized = settings::normalize_settings(cfg.clone())?;
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|err| format!("保存当前电脑采集设置失败：{err}"))?;
    write_atomic(&settings_path(), json.as_bytes())
        .map_err(|err| format!("写入当前电脑采集设置失败：{err}"))?;
    Ok(normalized)
}

pub fn ensure_settings_entry(collector_id: &str, default_enabled: bool) {
    let mut current = load_settings();
    current
        .agents
        .entry(collector_id.to_string())
        .or_insert_with(|| settings::LocalDirectAgentConfig {
            enabled: default_enabled,
            custom_paths: Vec::new(),
        });
    let _ = save_settings(&current);
}

pub fn set_settings_collector_enabled(collector_id: &str, enabled: bool) {
    let mut current = load_settings();
    let entry = current.agents.entry(collector_id.to_string()).or_default();
    entry.enabled = enabled;
    let _ = save_settings(&current);
}

pub fn update_settings_from_json(payload: &Value) -> Result<settings::LocalDirectSettings, String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| "配置内容必须是 JSON 对象".to_string())?;
    let mut current = load_settings();
    if let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) {
        current.enabled = enabled;
    }
    if let Some(secs) = obj.get("pollIntervalSecs").and_then(Value::as_u64) {
        current.poll_interval_secs = secs;
    }
    let mut registry = CollectorRegistry::load();
    let mut registry_dirty = false;

    if let Some(agents) = obj.get("agents").and_then(Value::as_object) {
        for (id, raw_cfg) in agents {
            let slug = id.trim().to_ascii_lowercase();
            let installed_pack = registry.packs.iter_mut().find(|p| p.collector_id == slug);
            if installed_pack.is_none() && !current.agents.contains_key(&slug) {
                return Err(format!("当前电脑尚未安装本机采集插件：{id}"));
            }
            let Some(cfg_obj) = raw_cfg.as_object() else {
                return Err(format!("采集插件 {id} 的配置必须是对象"));
            };
            let entry = current.agents.entry(slug.clone()).or_default();
            if let Some(enabled) = cfg_obj.get("enabled").and_then(Value::as_bool) {
                entry.enabled = enabled;
                if let Some(pack) = installed_pack {
                    if pack.enabled != enabled {
                        pack.enabled = enabled;
                        registry_dirty = true;
                    }
                }
            }
            if let Some(paths_val) = cfg_obj.get("customPaths") {
                let paths_arr = paths_val
                    .as_array()
                    .ok_or_else(|| format!("采集插件 {id} 的自定义路径必须是数组"))?;
                let mut next = Vec::with_capacity(paths_arr.len());
                for item in paths_arr {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "自定义路径必须是字符串".to_string())?;
                    next.push(s.to_string());
                }
                entry.custom_paths = next;
            }
        }
    }
    if registry_dirty {
        registry.save()?;
    }
    save_settings(&current)
}

/// 将本机采集插件包内图标编码为 data URL（远端模式无本地 HTTP 端口）。
pub fn pack_icon_data_url(pack_id: &str) -> String {
    let Some((path, mime)) = manifest::resolve_icon_file(pack_id) else {
        return String::new();
    };
    let Ok(bytes) = fs::read(&path) else {
        return String::new();
    };
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return String::new();
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("data:{mime};base64,{encoded}")
}

pub fn build_installed_cards(
    cfg: &settings::LocalDirectSettings,
    server_stats: &HashMap<String, LocalDirectAgentStats>,
    agent_errors: &HashMap<String, String>,
) -> Vec<Value> {
    let installed = manifest::list_installed();
    installed
        .into_iter()
        .map(|pack| {
            let acfg = cfg
                .agents
                .get(&pack.collector_id)
                .cloned()
                .unwrap_or_else(|| settings::LocalDirectAgentConfig {
                    enabled: pack.enabled,
                    custom_paths: Vec::new(),
                });
            let resolved = roots::discover_for_manifest(&pack.allowed_roots, &acfg.custom_paths);
            let detected = resolved.primary.iter().any(|r| !r.custom && r.exists);
            let row_stats = server_stats.get(&pack.collector_id).cloned().unwrap_or_default();
            let icon_url = pack_icon_data_url(&pack.id);
            let last_error = agent_errors.get(&pack.collector_id).cloned();
            let enabled = pack.enabled && acfg.enabled;

            json!({
                "id": pack.collector_id,
                "packId": pack.id,
                "name": pack.name,
                "description": pack.description,
                "version": pack.version,
                "signed": pack.signed,
                "verified": pack.verified,
                "source": pack.source,
                "sourceInfo": pack.effective_source(),
                "homepage": pack.homepage,
                "iconUrl": icon_url,
                "pathHint": pack.path_hint,
                "pathNote": pack.path_note,
                "enabled": enabled,
                "detected": detected,
                "detectedRoots": resolved.primary,
                "customPaths": acfg.custom_paths,
                "allowedRoots": pack.allowed_roots,
                "requires": pack.requires,
                "requests": row_stats.requests,
                "totalTokens": row_stats.total_tokens,
                "lastTs": row_stats.last_ts,
                "lastError": last_error,
            })
        })
        .collect()
}

pub fn is_server_unsupported_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("404") || lower.contains("not found") || err.contains("未找到")
}

pub async fn fetch_remote_store(conn: &str) -> Vec<Value> {
    match transport::request(conn, "GET", "/api/local-collectors", None, None, false).await {
        Ok(val) => val
            .get("store")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub async fn fetch_remote_client_stats(
    conn: &str,
    device_id: &str,
) -> (bool, HashMap<String, LocalDirectAgentStats>) {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("deviceId", device_id)
        .finish();
    let path = format!("/api/agents/local-direct/client-stats?{query}");
    match transport::request(conn, "GET", &path, None, None, false).await {
        Ok(val) => {
            let map = val
                .get("stats")
                .cloned()
                .and_then(|v| serde_json::from_value::<HashMap<String, LocalDirectAgentStats>>(v).ok())
                .unwrap_or_default();
            (true, map)
        }
        Err(err) if is_server_unsupported_error(&err) => (false, HashMap::new()),
        Err(_) => (true, sync::cached_stats_snapshot()),
    }
}

/// 统一处理 `/api/client-collectors*` 与 `/api/agents/client-local-direct*` 本地路由。
pub async fn handle(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let (route, query_str) = match path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path, ""),
    };
    match (method, route) {
        ("GET", "/api/client-collectors") => list(connection).await,
        ("GET", "/api/client-collectors/device") => {
            let device = device_identity();
            Ok(json!({
                "deviceId": device.device_id,
                "deviceName": device.device_name,
            }))
        }
        ("POST", "/api/client-collectors/install-store") => {
            let id = body
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "缺少插件标识 id".to_string())?;
            install_store(connection, id).await
        }
        ("POST", "/api/client-collectors/enable") => {
            let id = body
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "缺少插件标识 id".to_string())?;
            let enabled = body
                .and_then(|v| v.get("enabled"))
                .and_then(Value::as_bool)
                .ok_or_else(|| "缺少 enabled 布尔值".to_string())?;
            set_enabled(connection, id, enabled).await
        }
        ("GET", p) if p.starts_with("/api/client-collectors/") && p.ends_with("/export") => {
            let raw_id = p
                .strip_prefix("/api/client-collectors/")
                .and_then(|rest| rest.strip_suffix("/export"))
                .map(|rest| rest.trim_end_matches('/'))
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "缺少插件标识 id".to_string())?;
            let pack_id = percent_decode_segment(raw_id)?;
            let (filename, bytes) = tokio::task::spawn_blocking(move || {
                agent2api_server::server::core::local_direct::manifest::export_pack_zip(&pack_id)
            })
            .await
            .map_err(|err| format!("采集插件导出任务中断：{err}"))??;
            Ok(agent2api_server::server::core::plugin_host::export::export_zip_json(
                filename, bytes,
            ))
        }
        ("POST", "/api/client-collectors/uninstall") => {
            let id = body
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "缺少插件标识 id".to_string())?;
            uninstall(id).await
        }
        ("POST", "/api/client-collectors/install") => {
            install_local_zip(connection, query_str, body).await
        }
        ("POST", "/api/client-collectors/third-party/prepare") => {
            third_party_prepare(connection, body.unwrap_or(&Value::Null)).await
        }
        ("POST", "/api/client-collectors/third-party/confirm") => {
            third_party_confirm(connection, body.unwrap_or(&Value::Null)).await
        }
        ("GET", "/api/agents/client-local-direct") => sync::status_json(connection).await,
        ("PUT", "/api/agents/client-local-direct") => {
            sync::update_settings(connection, body.unwrap_or(&Value::Null)).await
        }
        ("PUT", "/api/agents/client-local-direct/device-name") => {
            rename_device(connection, body.unwrap_or(&Value::Null)).await
        }
        ("POST", "/api/agents/client-local-direct/sync") => {
            let force_rescan = body
                .and_then(|v| v.get("forceRescan"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let agent_id = body
                .and_then(|v| v.get("agentId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            sync::sync_now(connection, force_rescan, agent_id).await
        }
        _ => Err("不支持的当前电脑采集插件接口".to_string()),
    }
}

async fn list(connection: Option<&str>) -> Result<Value, String> {
    let (profile, conn, cred) = store::current(connection)?;
    let device = device_identity();
    let (remote_store, (server_supported, server_stats)) = if cred.is_some() {
        tokio::join!(
            fetch_remote_store(&conn),
            fetch_remote_client_stats(&conn, &device.device_id)
        )
    } else {
        (Vec::new(), (true, sync::cached_stats_snapshot()))
    };
    sync::record_server_stats(server_supported, &server_stats);

    let device_clone = device.clone();
    let server_name = if profile.name.is_empty() {
        profile.base.clone()
    } else {
        profile.name.clone()
    };
    tokio::task::spawn_blocking(move || {
        let cfg = load_settings();
        let installed = manifest::list_installed();
        let agent_errors = sync::agent_errors_snapshot();
        let packs = build_installed_cards(&cfg, &server_stats, &agent_errors);
        let (store_items, updates) = store_remote::compute_collector_updates(&installed, &remote_store);
        Ok(json!({
            "scope": "client",
            "deviceId": device_clone.device_id,
            "deviceName": device_clone.device_name,
            "serverName": server_name,
            "serverSupported": server_supported,
            "enabled": cfg.enabled,
            "packs": packs,
            "store": store_items,
            "updates": updates,
            "updatableCount": updates.len(),
        }))
    })
    .await
    .map_err(|err| format!("读取当前电脑采集插件失败：{err}"))?
}

async fn install_store(connection: Option<&str>, pack_id: &str) -> Result<Value, String> {
    let (_, conn, _) = store::current(connection)?;
    let remote_store = fetch_remote_store(&conn).await;
    let entry = remote_store
        .into_iter()
        .find(|item| {
            item["id"].as_str() == Some(pack_id)
                && item["sourceKind"].as_str().unwrap_or("official") == "official"
        })
        .ok_or_else(|| format!("商店目录中未找到官方本机采集插件：{pack_id}"))?;

    let saved = store_remote::install_official_from_store_item(&entry, false).await?;
    ensure_settings_entry(&saved.collector_id, saved.enabled);
    if load_settings().enabled && saved.enabled {
        sync::wake();
    }
    Ok(json!({ "success": true, "pack": saved }))
}

async fn set_enabled(
    connection: Option<&str>,
    pack_id: &str,
    enabled: bool,
) -> Result<Value, String> {
    let _ = store::current(connection)?;
    let pack_id_owned = pack_id.to_string();
    let updated = tokio::task::spawn_blocking(move || {
        manifest::set_pack_enabled_with_db_sync(&pack_id_owned, enabled, false)
    })
    .await
    .map_err(|err| format!("切换本机采集插件状态失败：{err}"))??;

    set_settings_collector_enabled(&updated.collector_id, enabled);
    if enabled && load_settings().enabled {
        sync::wake();
    }
    Ok(json!({ "success": true, "pack": updated }))
}

async fn uninstall(pack_id: &str) -> Result<Value, String> {
    let pack_id_owned = pack_id.to_string();
    let removed = tokio::task::spawn_blocking(move || manifest::uninstall_pack(&pack_id_owned))
        .await
        .map_err(|err| format!("卸载本机采集插件失败：{err}"))??;
    Ok(json!({ "success": true, "removed": removed }))
}

async fn rename_device(connection: Option<&str>, payload: &Value) -> Result<Value, String> {
    let (_, conn, cred) = store::current(connection)?;
    let raw_name = payload
        .get("deviceName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let updated = tokio::task::spawn_blocking(move || update_device_name(&raw_name))
        .await
        .map_err(|err| format!("保存设备名称任务中断：{err}"))??;

    let mut remote_synced = false;
    let mut remote_updated: u64 = 0;
    if cred.is_some() {
        let req_body = json!({
            "deviceId": updated.device_id,
            "deviceName": updated.device_name,
        });
        match transport::request(
            &conn,
            "PUT",
            "/api/agents/local-direct/device-name",
            Some(&req_body),
            None,
            false,
        )
        .await
        {
            Ok(resp) => {
                remote_synced = true;
                remote_updated = resp.get("updated").and_then(Value::as_u64).unwrap_or(0);
            }
            Err(err) if is_server_unsupported_error(&err) => {
                // 旧版远端服务器尚未支持历史改名接口：本机别名已生效，后续上报会使用新名称。
                remote_synced = false;
            }
            Err(_) => {
                remote_synced = false;
            }
        }
    }

    let status = sync::status_json(connection).await?;
    Ok(json!({
        "success": true,
        "deviceId": updated.device_id,
        "deviceName": updated.device_name,
        "remoteSynced": remote_synced,
        "remoteUpdated": remote_updated,
        "status": status,
    }))
}

async fn install_local_zip(
    connection: Option<&str>,
    query_str: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let _ = store::current(connection)?;
    let mut preview_only = false;
    let mut expected_id: Option<String> = None;
    let mut expected_version: Option<String> = None;
    let mut expected_sha256: Option<String> = None;
    for (k, v) in url::form_urlencoded::parse(query_str.as_bytes()) {
        match k.as_ref() {
            "preview" => preview_only = matches!(v.as_ref(), "1" | "true" | "TRUE"),
            "expected_id" if !v.is_empty() => expected_id = Some(v.into_owned()),
            "expected_version" if !v.is_empty() => expected_version = Some(v.into_owned()),
            "expected_sha256" if !v.is_empty() => expected_sha256 = Some(v.into_owned()),
            _ => {}
        }
    }

    let b64 = body
        .and_then(|v| v.get("packB64").or_else(|| v.get("contentBase64")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺少插件包内容".to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| "插件包编码格式无效".to_string())?;
    if bytes.is_empty() || bytes.len() > manifest::MAX_COLLECTOR_ZIP_BYTES {
        return Err("当前电脑仅支持不超过 16 MiB 的本机采集插件 zip 包".to_string());
    }
    if !manifest::looks_like_collector_zip(&bytes) {
        return Err("当前安装位置为「当前电脑」，仅支持本机采集插件；如需安装提供商或定时任务插件，请将安装位置切到「远程服务器」".to_string());
    }

    let prepared = tokio::task::spawn_blocking(move || {
        manifest::prepare_zip_bytes(
            &bytes,
            expected_id.as_deref(),
            expected_version.as_deref(),
            false,
        )
    })
    .await
    .map_err(|err| format!("采集插件校验任务中断：{err}"))??;

    let preview = prepared.preview();
    if expected_sha256
        .as_deref()
        .is_some_and(|exp| preview["sha256"].as_str() != Some(exp))
    {
        return Err("插件包与预览时的内容不同，请重新选择文件".to_string());
    }
    if preview_only {
        return Ok(json!({ "preview": preview }));
    }
    let saved = tokio::task::spawn_blocking(move || prepared.install_with_db_sync(false))
        .await
        .map_err(|err| format!("采集插件安装任务中断：{err}"))??;
    ensure_settings_entry(&saved.collector_id, saved.enabled);
    if load_settings().enabled && saved.enabled {
        sync::wake();
    }
    Ok(json!({ "kind": "local_collector", "collectorPack": saved }))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn root_signature(spec: &AllowedRootSpec) -> String {
    format!(
        "{}:{}:{}:{}",
        spec.base,
        spec.env.as_deref().unwrap_or(""),
        spec.fallback_rel.as_deref().unwrap_or(""),
        spec.rel
    )
}

fn root_display_label(spec: &AllowedRootSpec) -> String {
    let base_prefix = match spec.base.as_str() {
        "home" => "~",
        "app_config" => "{app_config}",
        "app_data" => "{app_data}",
        "local_app_data" => "{local_app_data}",
        "env_or_home" => spec.env.as_deref().unwrap_or("~"),
        other => other,
    };
    let rel = if spec.rel.is_empty() {
        spec.fallback_rel.as_deref().unwrap_or("")
    } else {
        spec.rel.as_str()
    };
    let path = if rel.is_empty() {
        base_prefix.to_string()
    } else {
        format!("{base_prefix}/{rel}")
    };
    if spec.wsl {
        format!("{} ({path} · 含 WSL)", spec.label)
    } else {
        format!("{} ({path})", spec.label)
    }
}

fn prune_staged(map: &mut HashMap<String, StagedThirdParty>, now: i64) {
    map.retain(|_, item| now.saturating_sub(item.created_at) < STAGED_TTL_MS);
    while map.len() >= MAX_STAGED {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, item)| item.created_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        } else {
            break;
        }
    }
}

async fn third_party_prepare(connection: Option<&str>, payload: &Value) -> Result<Value, String> {
    let (_, conn, _) = store::current(connection)?;
    let source_kind = payload
        .get("sourceKind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let non_empty = |value: Option<&Value>| -> Option<String> {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let (
        bytes,
        expected_id,
        expected_version,
        expected_sha256,
        install_source,
        repository,
        source_label,
        release_notes,
        release_page,
        published_at,
        prerelease,
    ) =
        match source_kind {
            "community_wasm" | "custom_source" => {
                let id = payload
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "缺少插件包标识".to_string())?;
                let source_id = payload
                    .get("sourceId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let remote_store = fetch_remote_store(&conn).await;
                let entry = remote_store
                    .into_iter()
                    .find(|item| {
                        item["id"].as_str() == Some(id)
                            && item["sourceKind"].as_str() == Some(source_kind)
                            && (source_kind != "custom_source"
                                || item["sourceId"].as_str() == source_id)
                    })
                    .ok_or_else(|| format!("商店目录中找不到对应的采集插件：{id}"))?;
                let protocol = entry
                    .get("protocol")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|v| *v > 0);
                let abi = entry
                    .get("abi")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let requires: Vec<String> = entry
                    .get("requires")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .take(256)
                            .collect()
                    })
                    .unwrap_or_default();
                let min_app = entry
                    .get("minAppVersion")
                    .or_else(|| entry.get("min_app_version"))
                    .and_then(Value::as_str);
                let compat = manifest::check_collector_host_compatibility(protocol, abi, &requires, min_app);
                if !compat.compatible {
                    return Err(compat
                        .reason
                        .unwrap_or_else(|| "当前软件版本过低，请先升级主程序后再安装".to_string()));
                }
                let version = entry["version"]
                    .as_str()
                    .ok_or_else(|| "当前通道暂无可安装的版本".to_string())?
                    .to_string();
                let asset = entry
                    .get("asset")
                    .filter(|v| v.is_object())
                    .ok_or_else(|| "缺少合规的安装包".to_string())?;
                let url = asset["url"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "缺少下载地址".to_string())?;
                let sha256 = asset["sha256"].as_str().map(str::to_string);
                let repo = entry["repository"].as_str().map(str::to_string);
                let (source, label) = if source_kind == "community_wasm" {
                    (
                        PackInstallSource::CommunityWasm {
                            repository: repo.clone().unwrap_or_default(),
                        },
                        "Agent2API 社区".to_string(),
                    )
                } else {
                    let sname = entry["sourceName"]
                        .as_str()
                        .unwrap_or("自定义源")
                        .to_string();
                    (
                        PackInstallSource::CustomSource {
                            source_id: source_id.unwrap_or_default().to_string(),
                            source_name: sname.clone(),
                            catalog_url: String::new(),
                        },
                        format!("自定义源 · {sname}"),
                    )
                };
                manifest::check_source_conflict(id, None, &source, Some(&version))?;
                let bytes = if source_kind == "community_wasm" {
                    third_party::net::download_community_wasm_asset(
                        url,
                        manifest::MAX_COLLECTOR_ZIP_BYTES,
                    )
                    .await
                    .map_err(|err| err.message)?
                } else {
                    third_party::net::fetch_public_bytes(
                        url,
                        "application/octet-stream",
                        manifest::MAX_COLLECTOR_ZIP_BYTES,
                        90_000,
                    )
                    .await?
                    .0
                };
                (
                    bytes,
                    Some(id.to_string()),
                    Some(version),
                    sha256,
                    source,
                    repo,
                    label,
                    non_empty(entry.get("notes")),
                    non_empty(entry.get("page")),
                    non_empty(entry.get("publishedAt")),
                    entry.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
                )
            }
            "github_repo" => {
                let repo_input = payload
                    .get("repository")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "请输入 GitHub 仓库地址（如 owner/repo）".to_string())?;
                let inspected = third_party::catalog::inspect_github_repo(repo_input).await?;
                let repo = inspected["repository"].as_str().unwrap_or("").to_string();
                let url = inspected["downloadUrl"]
                    .as_str()
                    .ok_or_else(|| "缺少 Release 安装包下载地址".to_string())?;
                let sha256 = inspected["sha256"].as_str().map(str::to_string);
                let (bytes, _) = third_party::net::fetch_public_bytes(
                    url,
                    "application/octet-stream",
                    manifest::MAX_COLLECTOR_ZIP_BYTES,
                    90_000,
                )
                .await?;
                let source = PackInstallSource::GithubRepo {
                    repository: repo.clone(),
                };
                (
                    bytes,
                    None,
                    None,
                    sha256,
                    source,
                    Some(repo.clone()),
                    format!("GitHub 仓库 · {repo}"),
                    non_empty(inspected.get("notes")),
                    non_empty(inspected.get("page")),
                    non_empty(inspected.get("publishedAt")),
                    inspected.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
                )
            }
            _ => return Err("不支持的第三方插件来源类型".to_string()),
        };

    if let Some(expected) = expected_sha256.as_deref() {
        if !sha256_hex(&bytes).eq_ignore_ascii_case(expected) {
            return Err("下载到的插件包文件指纹（SHA-256）与目录记录不一致，已拒绝安装".to_string());
        }
    }
    if !manifest::looks_like_collector_zip(&bytes) {
        return Err("当前安装位置为「当前电脑」，该插件不是本机采集插件；如需安装到远程服务器，请切换安装位置".to_string());
    }

    let source_for_prepare = install_source.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        manifest::prepare_zip_bytes(
            &bytes,
            expected_id.as_deref(),
            expected_version.as_deref(),
            false,
        )
    })
    .await
    .map_err(|err| format!("采集插件校验任务中断：{err}"))??
    .with_source_info(source_for_prepare);

    let previous_version = manifest::check_source_conflict(
        prepared.id(),
        Some(prepared.collector_id()),
        &install_source,
        Some(prepared.version()),
    )?;
    let prev_pack = manifest::find_by_pack_id(prepared.id());
    let (added_requires, added_roots) = if let Some(prev) = prev_pack {
        let prev_reqs: HashSet<&str> = prev.requires.iter().map(String::as_str).collect();
        let prev_roots: HashSet<String> = prev.allowed_roots.iter().map(root_signature).collect();
        let added_r: Vec<String> = prepared
            .requires()
            .iter()
            .filter(|cap| !prev_reqs.contains(cap.as_str()))
            .cloned()
            .collect();
        let added_d: Vec<String> = prepared
            .allowed_roots()
            .iter()
            .filter(|spec| !prev_roots.contains(&root_signature(spec)))
            .map(root_display_label)
            .collect();
        (added_r, added_d)
    } else {
        (Vec::new(), Vec::new())
    };
    let permissions_expanded = !added_requires.is_empty() || !added_roots.is_empty();
    let root_labels: Vec<String> = prepared.allowed_roots().iter().map(root_display_label).collect();
    let preview_pack = json!({
        "kind": "local_collector",
        "id": prepared.id(),
        "collectorId": prepared.collector_id(),
        "name": prepared.name(),
        "version": prepared.version(),
        "description": prepared.description(),
        "signed": false,
        "sha256": prepared.sha256(),
        "previousVersion": previous_version,
        "providers": [],
        "origins": [],
        "requires": prepared.requires(),
        "allowedRoots": prepared.allowed_roots(),
        "allowedRootLabels": root_labels,
        "offlineOnly": true,
        "verified": false,
        "addedOrigins": [],
        "addedRequires": added_requires,
        "addedRoots": added_roots,
        "permissionsExpanded": permissions_expanded,
        "repository": repository,
        "homepage": prepared.homepage().map(str::to_string).or_else(|| repository.as_ref().map(|r| format!("https://github.com/{r}"))),
        "releaseNotes": release_notes,
        "releasePage": release_page,
        "publishedAt": published_at,
        "prerelease": prerelease,
    });

    let token = random_hex(16);
    let now = logging::now_ms();
    {
        let mut store = staged_store()
            .lock()
            .map_err(|_| "插件预览缓存不可用".to_string())?;
        prune_staged(&mut store, now);
        store.insert(
            token.clone(),
            StagedThirdParty {
                created_at: now,
                prepared,
                source: install_source.clone(),
            },
        );
    }

    Ok(json!({
        "token": token,
        "source": install_source,
        "sourceLabel": source_label,
        "pack": preview_pack,
    }))
}

async fn third_party_confirm(connection: Option<&str>, payload: &Value) -> Result<Value, String> {
    let _ = store::current(connection)?;
    let token = payload["token"].as_str().unwrap_or("").trim();
    let expected_sha256 = payload["sha256"].as_str().unwrap_or("").trim();
    if token.is_empty() {
        return Err("缺少确认凭证，请重新点击安装".to_string());
    }
    let staged = {
        let mut store = staged_store()
            .lock()
            .map_err(|_| "插件预览缓存不可用".to_string())?;
        prune_staged(&mut store, logging::now_ms());
        store.remove(token)
    }
    .ok_or_else(|| "安装预览已过期，请重新点击安装以再次确认".to_string())?;

    if !staged.prepared.sha256().eq_ignore_ascii_case(expected_sha256) {
        return Err("插件包校验指纹与预览不一致，已拒绝安装".to_string());
    }
    let id = staged.prepared.id().to_string();
    let version = staged.prepared.version().to_string();
    let cid = staged.prepared.collector_id().to_string();
    let source = staged.source;
    manifest::check_source_conflict(&id, Some(&cid), &source, Some(&version))?;

    let saved = tokio::task::spawn_blocking(move || {
        staged.prepared.with_source_info(source).install_with_db_sync(false)
    })
    .await
    .map_err(|err| format!("采集插件安装任务中断：{err}"))??;

    ensure_settings_entry(&saved.collector_id, saved.enabled);
    if load_settings().enabled && saved.enabled {
        sync::wake();
    }
    Ok(json!({ "kind": "local_collector", "collectorPack": saved }))
}

fn percent_decode_segment(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1).ok_or_else(|| "插件标识编码无效".to_string())?;
            let lo = bytes.get(i + 2).ok_or_else(|| "插件标识编码无效".to_string())?;
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            let decoded = hex(*hi).ok_or_else(|| "插件标识编码无效".to_string())? * 16
                + hex(*lo).ok_or_else(|| "插件标识编码无效".to_string())?;
            if decoded == 0 || decoded == b'/' || decoded == b'\\' {
                return Err("插件标识包含非法路径字符".to_string());
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "插件标识编码无效".to_string())
}
