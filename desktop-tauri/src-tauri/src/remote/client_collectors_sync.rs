//! 远端模式下当前电脑的本机采集扫描、增量水位维护、批量上报与按需原文预览。
//!
//! ── 设计要点 ──────────────────────────────────────────────────
//! 1. **按远端服务器隔离扫描水位**：水位文件存放在 `{config_dir}/remote-collectors-state/{server_id}.json`，
//!    连多台远端服务器时各自独立记录增量进度，互不干扰。
//! 2. **先确认入库、再推进水位**：只有远端服务器返回 200 确认接收后才写入该轮 `file_updates`；
//!    若中途断网或服务器暂不可用，水位原地不动，恢复连接后自动补传不丢记录。
//! 3. **对话原文不上传**：上报只包含轻量用量与索引元数据；查看详情时由当前电脑本地调用对应
//!    采集插件的 `collector.preview` 实时读取原文。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, Notify};

use agent2api_server::server::core::agents::files::write_atomic;
use agent2api_server::server::core::local_direct::{
    manifest, preview, protocol, roots, sandbox, settings,
};
use agent2api_server::server::logging;
use agent2api_server::server::request_stats::{
    LocalDirectAgentStats, LocalDirectFileState, LocalDirectIngestReport, LocalDirectRef,
};

use super::client_collectors as cc;
use super::{store, transport};

const STATE_DIR: &str = "remote-collectors-state";
const MAX_SCAN_ROUNDS: usize = 200;
const INGEST_BATCH_SIZE: usize = 200;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerWatermarkFile {
    #[serde(default)]
    agents: HashMap<String, HashMap<String, LocalDirectFileState>>,
}

#[derive(Clone, Debug, Default)]
struct RuntimeSyncState {
    syncing: bool,
    last_sync_at: Option<i64>,
    last_inserted: usize,
    last_deduped_existing: usize,
    last_deduped_gateway: usize,
    last_error: Option<String>,
    agent_errors: HashMap<String, String>,
    server_supported: Option<bool>,
    cached_stats: HashMap<String, LocalDirectAgentStats>,
}

fn runtime_state() -> &'static Mutex<RuntimeSyncState> {
    static STATE: OnceLock<Mutex<RuntimeSyncState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RuntimeSyncState::default()))
}

fn sync_mutex() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

fn wake_notify() -> &'static Arc<Notify> {
    static NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
    NOTIFY.get_or_init(|| Arc::new(Notify::new()))
}

pub fn wake() {
    wake_notify().notify_one();
}

pub fn agent_errors_snapshot() -> HashMap<String, String> {
    runtime_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .agent_errors
        .clone()
}

pub fn cached_stats_snapshot() -> HashMap<String, LocalDirectAgentStats> {
    runtime_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cached_stats
        .clone()
}

pub fn record_server_stats(
    supported: bool,
    stats: &HashMap<String, LocalDirectAgentStats>,
) {
    let mut rt = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
    rt.server_supported = Some(supported);
    if supported {
        rt.cached_stats = stats.clone();
    }
}

fn watermark_path(server_id: &str) -> PathBuf {
    let safe: String = server_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let name = if safe.is_empty() { "default" } else { safe.as_str() };
    crate::gateway::config_dir()
        .join(STATE_DIR)
        .join(format!("{name}.json"))
}

fn load_watermarks(server_id: &str) -> ServerWatermarkFile {
    let path = watermark_path(server_id);
    fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ServerWatermarkFile>(&bytes).ok())
        .unwrap_or_default()
}

fn save_watermarks(server_id: &str, data: &ServerWatermarkFile) {
    let path = watermark_path(server_id);
    if let Ok(text) = serde_json::to_string_pretty(data) {
        let _ = write_atomic(&path, text.as_bytes());
    }
}

fn clear_watermarks(server_id: &str, only_agent: Option<&str>) {
    let mut data = load_watermarks(server_id);
    match only_agent.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cid) => {
            data.agents.remove(cid);
        }
        None => {
            data.agents.clear();
        }
    }
    save_watermarks(server_id, &data);
}

fn apply_file_updates(
    watermarks: &mut ServerWatermarkFile,
    collector_id: &str,
    updates: Vec<protocol::CollectorFileUpdate>,
) {
    if updates.is_empty() {
        return;
    }
    let entry = watermarks.agents.entry(collector_id.to_string()).or_default();
    for upd in updates {
        let state = protocol::file_update_to_state(collector_id, upd);
        let key = state.file_path.clone();
        match entry.get_mut(&key) {
            Some(existing) => {
                existing.mtime_ms = state.mtime_ms;
                existing.size_bytes = state.size_bytes;
                existing.last_step_idx = existing.last_step_idx.max(state.last_step_idx);
                existing.updated_at = state.updated_at;
            }
            None => {
                entry.insert(key, state);
            }
        }
    }
}

pub async fn status_json(connection: Option<&str>) -> Result<Value, String> {
    let (profile, conn, cred) = store::current(connection)?;
    let device = cc::device_identity();
    if cred.is_some() {
        let (supported, stats) = cc::fetch_remote_client_stats(&conn, &device.device_id).await;
        record_server_stats(supported, &stats);
    }
    let server_name = if profile.name.is_empty() {
        profile.base.clone()
    } else {
        profile.name.clone()
    };
    tokio::task::spawn_blocking(move || Ok(build_status_value(&device, &server_name)))
        .await
        .map_err(|err| format!("读取当前电脑采集状态失败：{err}"))?
}

fn build_status_value(device: &cc::DeviceIdentity, server_name: &str) -> Value {
    let cfg = cc::load_settings();
    let rt = runtime_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let agents = cc::build_installed_cards(&cfg, &rt.cached_stats, &rt.agent_errors);
    json!({
        "scope": "client",
        "deviceId": device.device_id,
        "deviceName": device.device_name,
        "serverName": server_name,
        "serverSupported": rt.server_supported.unwrap_or(true),
        "enabled": cfg.enabled,
        "pollIntervalSecs": cfg.poll_interval_secs,
        "syncing": rt.syncing,
        "lastSyncAt": rt.last_sync_at,
        "lastInserted": rt.last_inserted,
        "lastDedupedExisting": rt.last_deduped_existing,
        "lastDedupedGateway": rt.last_deduped_gateway,
        "lastError": rt.last_error,
        "agents": agents,
    })
}

pub async fn update_settings(connection: Option<&str>, payload: &Value) -> Result<Value, String> {
    let (profile, _, _) = store::current(connection)?;
    let body = payload.clone();
    let device = cc::device_identity();
    let server_name = if profile.name.is_empty() {
        profile.base.clone()
    } else {
        profile.name.clone()
    };
    let (enabled, mut status) = tokio::task::spawn_blocking(move || {
        let saved = cc::update_settings_from_json(&body)?;
        Ok::<(bool, Value), String>((saved.enabled, build_status_value(&device, &server_name)))
    })
    .await
    .map_err(|err| format!("保存当前电脑采集配置失败：{err}"))??;

    if enabled {
        wake();
    }
    if let Some(obj) = status.as_object_mut() {
        obj.insert("success".to_string(), Value::Bool(true));
    }
    Ok(status)
}

struct ActiveJob {
    pack: manifest::InstalledCollectorPack,
    resolved: roots::ResolvedRootSet,
    wasm_path: PathBuf,
    wasm_manifest: manifest::CollectorWasmManifest,
    done: bool,
}

pub async fn sync_now(
    connection: Option<&str>,
    force_rescan: bool,
    only_agent: Option<String>,
) -> Result<Value, String> {
    let (profile, conn, cred) = store::current(connection)?;
    if cred.is_none() {
        return Err("请先登录远端服务器后再同步当前电脑采集记录".to_string());
    }
    sync_for_target(&profile, &conn, force_rescan, only_agent, true).await
}

async fn sync_for_target(
    profile: &store::Profile,
    conn: &str,
    force_rescan: bool,
    only_agent: Option<String>,
    interactive: bool,
) -> Result<Value, String> {
    let _guard = sync_mutex().lock().await;
    let cfg = cc::load_settings();
    if !interactive && !cfg.enabled {
        return Ok(json!({ "success": true, "skipped": true }));
    }
    let device = cc::device_identity();
    let server_name = if profile.name.is_empty() {
        profile.base.clone()
    } else {
        profile.name.clone()
    };

    let installed = manifest::list_installed();
    let mut jobs: Vec<ActiveJob> = Vec::new();
    for pack in installed {
        let cid = pack.collector_id.as_str();
        if let Some(filter) = only_agent.as_deref() {
            if filter != cid {
                continue;
            }
        }
        let active = (pack.enabled && cfg.agent_enabled(cid, pack.default_enabled))
            || (force_rescan && only_agent.as_deref() == Some(cid));
        if !active {
            continue;
        }
        let custom_paths = cfg.custom_paths_for(cid);
        let resolved = roots::discover_for_manifest(&pack.allowed_roots, custom_paths);
        let wasm_path = manifest::pack_wasm_path(&pack);
        let wasm_manifest = manifest::pack_wasm_manifest(&pack);
        jobs.push(ActiveJob {
            pack,
            resolved,
            wasm_path,
            wasm_manifest,
            done: false,
        });
    }

    if jobs.is_empty() {
        let status = build_status_value(&device, &server_name);
        return Ok(json!({
            "success": true,
            "report": LocalDirectIngestReport::default(),
            "status": status,
        }));
    }

    {
        let mut rt = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
        rt.syncing = true;
        rt.last_error = None;
    }

    if force_rescan {
        clear_watermarks(&profile.id, only_agent.as_deref());
    }
    let mut watermarks = load_watermarks(&profile.id);
    let mut total = LocalDirectIngestReport::default();
    let mut agent_errors: HashMap<String, String> = HashMap::new();
    let mut fatal_error: Option<String> = None;
    let mut server_supported = true;

    'outer: for _round in 0..MAX_SCAN_ROUNDS {
        let mut any_pending = false;
        for job in &mut jobs {
            if job.done {
                continue;
            }
            if store::check(Some(conn)).is_err() {
                fatal_error = Some("远端服务器已切换，同步已中止".to_string());
                break 'outer;
            }
            let cid = job.pack.collector_id.clone();
            let file_states = watermarks.agents.get(&cid).cloned().unwrap_or_default();
            let now_ms = logging::now_ms();
            let params = json!({
                "roots": job.resolved.primary,
                "auxiliaryRoots": job.resolved.auxiliary,
                "fileStates": file_states,
                "forceRescan": false,
                "nowMs": now_ms,
            });
            let wasm_path = job.wasm_path.clone();
            let wasm_manifest = job.wasm_manifest.clone();
            let guard = job.resolved.guard.clone();

            let scan_res = tokio::task::spawn_blocking(move || {
                sandbox::invoke_collector(
                    &wasm_path,
                    &wasm_manifest,
                    &guard,
                    "collector.scan",
                    params,
                    sandbox::SCAN_FUEL_BUDGET,
                )
            })
            .await
            .map_err(|err| format!("本机扫描任务异常：{err}"))
            .and_then(|inner| inner);

            match scan_res {
                Ok(raw_result) => {
                    match serde_json::from_value::<protocol::CollectorScanResult>(raw_result) {
                        Ok(parsed) => {
                            let has_more = parsed.has_more;
                            let progressed = !parsed.file_updates.is_empty();
                            let mut upload_failed = false;

                            for batch in parsed.items.chunks(INGEST_BATCH_SIZE) {
                                let payload = json!({
                                    "deviceId": device.device_id,
                                    "deviceName": device.device_name,
                                    "collectorId": cid,
                                    "collectorName": job.pack.name,
                                    "records": batch,
                                });
                                match transport::request(
                                    conn,
                                    "POST",
                                    "/api/agents/local-direct/ingest",
                                    Some(&payload),
                                    None,
                                    false,
                                )
                                .await
                                {
                                    Ok(resp) => {
                                        if let Some(report) = resp
                                            .get("report")
                                            .cloned()
                                            .and_then(|v| {
                                                serde_json::from_value::<LocalDirectIngestReport>(v)
                                                    .ok()
                                            })
                                        {
                                            total.inserted += report.inserted;
                                            total.deduped_existing += report.deduped_existing;
                                            total.deduped_gateway += report.deduped_gateway;
                                        }
                                        if let Some(stats) = resp
                                            .get("stats")
                                            .cloned()
                                            .and_then(|v| {
                                                serde_json::from_value::<
                                                    HashMap<String, LocalDirectAgentStats>,
                                                >(v)
                                                .ok()
                                            })
                                        {
                                            record_server_stats(true, &stats);
                                        }
                                    }
                                    Err(err) => {
                                        if cc::is_server_unsupported_error(&err) {
                                            server_supported = false;
                                            fatal_error = Some(
                                                "当前远程服务器版本过低，请将服务端升级到最新版本后再上报本机采集用量"
                                                    .to_string(),
                                            );
                                            break 'outer;
                                        }
                                        agent_errors.insert(cid.clone(), format!("上报失败：{err}"));
                                        upload_failed = true;
                                        break;
                                    }
                                }
                            }

                            if upload_failed {
                                job.done = true;
                                continue;
                            }
                            apply_file_updates(&mut watermarks, &cid, parsed.file_updates);
                            save_watermarks(&profile.id, &watermarks);

                            if !has_more || !progressed {
                                job.done = true;
                            } else {
                                any_pending = true;
                            }
                        }
                        Err(err) => {
                            agent_errors.insert(cid.clone(), format!("采集结果格式无效：{err}"));
                            job.done = true;
                        }
                    }
                }
                Err(err) => {
                    agent_errors.insert(cid.clone(), err);
                    job.done = true;
                }
            }
        }
        if !any_pending {
            break;
        }
    }

    if server_supported && store::check(Some(conn)).is_ok() {
        let (sup, latest_stats) = cc::fetch_remote_client_stats(conn, &device.device_id).await;
        if sup {
            record_server_stats(true, &latest_stats);
        }
    }

    let now = logging::now_ms();
    {
        let mut rt = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
        rt.syncing = false;
        rt.last_sync_at = Some(now);
        rt.last_inserted = total.inserted;
        rt.last_deduped_existing = total.deduped_existing;
        rt.last_deduped_gateway = total.deduped_gateway;
        rt.server_supported = Some(server_supported);
        rt.last_error = fatal_error.clone();
        if let Some(ref only) = only_agent {
            if let Some(err) = agent_errors.get(only) {
                rt.agent_errors.insert(only.clone(), err.clone());
            } else {
                rt.agent_errors.remove(only);
            }
        } else {
            rt.agent_errors = agent_errors;
        }
    }

    if let Some(err) = fatal_error {
        if interactive {
            return Err(err);
        }
    }

    let status = build_status_value(&device, &server_name);
    Ok(json!({
        "success": true,
        "report": total,
        "status": status,
    }))
}

/// 远端模式下的后台定时采集循环：仅在已登录有效远端服务器且本机启用采集插件时静默运行。
pub fn spawn_background_loop() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let notify = wake_notify().clone();
    crate::desktop_runtime().spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        loop {
            let cfg = cc::load_settings();
            if cfg.enabled {
                if let Some((profile, conn)) = store::active_authenticated() {
                    let _ = sync_for_target(&profile, &conn, false, None, false).await;
                }
            }
            let wait = Duration::from_secs(cfg.poll_interval_secs.clamp(
                settings::MIN_POLL_INTERVAL_SECS,
                settings::MAX_POLL_INTERVAL_SECS,
            ));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = notify.notified() => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
        }
    });
}

/// 远端模式下，当远端 `/api/stats/requests/raw` 指示记录属于当前电脑时，在本机离线读取对话原文。
pub async fn preview_remote_raw(
    connection: Option<&str>,
    path: &str,
) -> Result<Value, String> {
    let device = cc::device_identity();
    let sep = if path.contains('?') { '&' } else { '?' };
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("clientDeviceId", &device.device_id)
        .finish();
    let full_path = format!("{path}{sep}{query}");

    let response = super::request(connection, "GET", &full_path, None, None, false).await?;
    if response.get("remoteClientPreview").and_then(Value::as_bool) != Some(true) {
        return Ok(response);
    }
    let ref_val = response
        .get("reference")
        .cloned()
        .ok_or_else(|| "远端返回的本机预览索引缺失".to_string())?;
    let reference: LocalDirectRef = serde_json::from_value(ref_val)
        .map_err(|err| format!("解析本机预览索引失败：{err}"))?;
    if !reference.device_id.is_empty() && reference.device_id != device.device_id {
        let host = if reference.device_name.trim().is_empty() {
            "采集端电脑"
        } else {
            reference.device_name.trim()
        };
        return Ok(json!({
            "id": reference.request_id,
            "remoteLocalOnly": true,
            "deviceId": reference.device_id,
            "deviceName": reference.device_name,
            "message": format!(
                "该记录由「{host}」本机采集，对话原文仅保存在该电脑本地，请在该电脑的桌面客户端中查看"
            ),
        }));
    }

    tokio::task::spawn_blocking(move || {
        let cfg = cc::load_settings();
        let custom_paths = cfg.custom_paths_for(&reference.agent_id).to_vec();
        preview::build_live_preview_with_custom_paths(&reference, &custom_paths)
            .map_err(|err| err.message)
    })
    .await
    .map_err(|err| format!("读取当前电脑对话原文失败：{err}"))?
}
