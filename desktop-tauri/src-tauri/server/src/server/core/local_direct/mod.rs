//! 本机直连 Agent 采集插件子系统：
//! 通过独立断网的 WASM 沙箱采集插件，只读扫描未经过网关的本机客户端历史用量并汇总进
//! 「报表」与「请求日志」；对话原文不落库，查看详情时由对应采集插件按需实时读取。

pub mod manifest;
pub mod preview;
pub mod protocol;
pub mod registry;
pub mod roots;
pub mod sandbox;
pub mod settings;
pub mod sqlite_reader;
pub mod store_remote;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::server::core::account_store::AccountStore;
use crate::server::logging;
use crate::server::request_stats::{LocalDirectIngestReport, RequestStats};

#[derive(Clone, Debug, Default)]
struct RuntimeSyncState {
    syncing: bool,
    last_sync_at: Option<i64>,
    last_inserted: usize,
    last_deduped_existing: usize,
    last_deduped_gateway: usize,
    last_error: Option<String>,
    agent_errors: HashMap<String, String>,
}

static RUNTIME_STATE: OnceLock<Mutex<RuntimeSyncState>> = OnceLock::new();
static SYNC_MUTEX: OnceLock<AsyncMutex<()>> = OnceLock::new();
static WAKE_NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
static BACKFILL_DONE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn runtime_state() -> &'static Mutex<RuntimeSyncState> {
    RUNTIME_STATE.get_or_init(|| Mutex::new(RuntimeSyncState::default()))
}

fn sync_mutex() -> &'static AsyncMutex<()> {
    SYNC_MUTEX.get_or_init(|| AsyncMutex::new(()))
}

fn wake_notify() -> &'static Arc<Notify> {
    WAKE_NOTIFY.get_or_init(|| Arc::new(Notify::new()))
}

fn backfill_done() -> &'static Mutex<HashSet<String>> {
    BACKFILL_DONE.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn notify_settings_changed() {
    wake_notify().notify_one();
}

pub fn status_json(stats: &RequestStats) -> Value {
    let cfg = settings::load();
    let rt = runtime_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    let agents = registry::agent_cards_json(&cfg, stats, &rt.agent_errors);
    json!({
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

pub fn agent_errors_snapshot() -> HashMap<String, String> {
    runtime_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .agent_errors
        .clone()
}

fn maybe_backfill_reasoning(
    stats: &RequestStats,
    pack: &manifest::InstalledCollectorPack,
    wasm_path: &std::path::Path,
    wasm_manifest: &manifest::CollectorWasmManifest,
    guard: &roots::PathGuard,
    force_rescan: bool,
) {
    let should_run = if force_rescan {
        true
    } else {
        let mut done = backfill_done().lock().unwrap_or_else(|e| e.into_inner());
        done.insert(pack.collector_id.clone())
    };
    if !should_run {
        return;
    }

    let candidates = stats.list_missing_reasoning(&pack.collector_id);
    if candidates.is_empty() {
        return;
    }

    const BACKFILL_CHUNK_SIZE: usize = 200;
    const BACKFILL_MAX_CHUNKS: usize = 10;
    let mut backfilled_total = 0usize;

    for chunk in candidates
        .chunks(BACKFILL_CHUNK_SIZE)
        .take(BACKFILL_MAX_CHUNKS)
    {
        let payload_candidates: Vec<Value> = chunk
            .iter()
            .map(|c| {
                json!({
                    "rowId": c.row_id,
                    "dbPath": c.db_path,
                    "transcriptPath": c.transcript_path,
                    "stepIndex": c.step_index,
                    "responseId": c.response_id,
                    "model": c.model,
                })
            })
            .collect();

        let Ok(val) = sandbox::invoke_collector(
            wasm_path,
            wasm_manifest,
            guard,
            "collector.backfill_reasoning",
            json!({ "candidates": payload_candidates }),
            sandbox::PREVIEW_FUEL_BUDGET,
        ) else {
            break;
        };
        let Ok(parsed) = serde_json::from_value::<protocol::CollectorBackfillResult>(val) else {
            break;
        };
        let updates: Vec<(i64, String)> = parsed
            .updates
            .into_iter()
            .map(|u| (u.row_id, u.reasoning))
            .collect();
        if !updates.is_empty() {
            backfilled_total += stats.apply_local_direct_reasoning_updates(&updates);
        }
    }

    if backfilled_total > 0 {
        let msg = format!(
            "已为 {} 的 {backfilled_total} 条历史本机直连请求补全思考等级",
            pack.name
        );
        logging::console_line("[LocalDirect]", &msg);
        logging::log_event(
            "info",
            "server",
            &format!("[LocalDirect] {msg}"),
            Some(json!({
                "routine": true,
                "component": "LocalDirect",
                "collector": pack.collector_id,
                "backfilledReasoning": backfilled_total,
            })),
        );
    }
}

struct ActiveCollectorJob {
    pack: manifest::InstalledCollectorPack,
    resolved: roots::ResolvedRootSet,
    wasm_path: std::path::PathBuf,
    wasm_manifest: manifest::CollectorWasmManifest,
    done: bool,
}

pub fn scan_and_ingest_blocking(
    stats: &RequestStats,
    accounts: Option<&AccountStore>,
    force_rescan: bool,
    only_agent: Option<&str>,
) -> (LocalDirectIngestReport, HashMap<String, String>) {
    let cfg = settings::load();
    let mut total = LocalDirectIngestReport::default();
    let mut errors: HashMap<String, String> = HashMap::new();
    let installed = manifest::list_installed();
    let account_names = accounts
        .map(AccountStore::antigravity_email_names)
        .unwrap_or_default();

    let mut jobs: Vec<ActiveCollectorJob> = Vec::new();
    for pack in installed {
        let cid = pack.collector_id.as_str();
        if let Some(filter) = only_agent {
            if filter != cid {
                continue;
            }
        }
        let active = (pack.enabled && cfg.agent_enabled(cid, pack.default_enabled))
            || (force_rescan && only_agent == Some(cid));
        if !active {
            continue;
        }

        let custom_paths = cfg.custom_paths_for(cid);
        let resolved = roots::discover_for_manifest(&pack.allowed_roots, custom_paths);
        let wasm_path = manifest::pack_wasm_path(&pack);
        let wasm_manifest = manifest::pack_wasm_manifest(&pack);
        if force_rescan {
            stats.clear_local_direct_file_states(Some(cid));
        }
        jobs.push(ActiveCollectorJob {
            pack,
            resolved,
            wasm_path,
            wasm_manifest,
            done: false,
        });
    }

    // 多插件并行启用时采用轮转分批推进，避免单个大历史插件（如 Antigravity）在首次同步时把其它轻量插件长期堵在 0 条。
    const MAX_SCAN_ROUNDS: usize = 200;
    for _round in 0..MAX_SCAN_ROUNDS {
        let mut any_pending = false;
        for job in &mut jobs {
            if job.done {
                continue;
            }
            let cid = job.pack.collector_id.as_str();
            let file_states = stats.local_direct_file_states(cid);
            let now_ms = logging::now_ms();

            let params = json!({
                "roots": job.resolved.primary,
                "auxiliaryRoots": job.resolved.auxiliary,
                "fileStates": file_states,
                "forceRescan": false,
                "nowMs": now_ms,
            });

            match sandbox::invoke_collector(
                &job.wasm_path,
                &job.wasm_manifest,
                &job.resolved.guard,
                "collector.scan",
                params,
                sandbox::SCAN_FUEL_BUDGET,
            ) {
                Ok(raw_result) => {
                    match serde_json::from_value::<protocol::CollectorScanResult>(raw_result) {
                        Ok(parsed) => {
                            let has_more = parsed.has_more;
                            let ingest_items = parsed
                                .items
                                .into_iter()
                                .filter_map(|rec| {
                                    protocol::record_to_ingest_item(
                                        cid,
                                        &job.pack.name,
                                        &account_names,
                                        rec,
                                        now_ms,
                                    )
                                })
                                .collect();
                            let file_updates: Vec<_> = parsed
                                .file_updates
                                .into_iter()
                                .map(|u| protocol::file_update_to_state(cid, u))
                                .collect();
                            let progressed = !file_updates.is_empty();

                            if let Some(report) =
                                stats.ingest_local_direct(ingest_items, &file_updates)
                            {
                                total.inserted += report.inserted;
                                total.deduped_existing += report.deduped_existing;
                                total.deduped_gateway += report.deduped_gateway;
                            }
                            if !has_more || !progressed {
                                job.done = true;
                            } else {
                                any_pending = true;
                            }
                        }
                        Err(err) => {
                            let msg = format!("采集结果格式无效：{err}");
                            logging::log_with_level(
                                "[LocalDirect]",
                                &format!("{} {msg}", job.pack.name),
                                "warn",
                            );
                            errors.insert(job.pack.collector_id.clone(), msg);
                            job.done = true;
                        }
                    }
                }
                Err(err) => {
                    logging::log_with_level(
                        "[LocalDirect]",
                        &format!("{} 扫描失败：{err}", job.pack.name),
                        "warn",
                    );
                    errors.insert(job.pack.collector_id.clone(), err);
                    job.done = true;
                }
            }
        }
        if !any_pending {
            break;
        }
    }

    // 扫描完成后再按需补全历史缺失思考等级，不阻塞各采集插件首轮出数。
    for job in &jobs {
        if !errors.contains_key(&job.pack.collector_id) {
            maybe_backfill_reasoning(
                stats,
                &job.pack,
                &job.wasm_path,
                &job.wasm_manifest,
                &job.resolved.guard,
                force_rescan,
            );
        }
    }

    (total, errors)
}

pub async fn sync_now(
    stats: Arc<RequestStats>,
    accounts: Option<AccountStore>,
    force_rescan: bool,
    only_agent: Option<String>,
) -> Result<Value, String> {
    let _lock = sync_mutex().lock().await;
    {
        let mut rt = runtime_state().lock().unwrap_or_else(|err| err.into_inner());
        rt.syncing = true;
        rt.last_error = None;
    }

    let stats_for_task = stats.clone();
    let agent_filter = only_agent.clone();
    let join_res = tokio::task::spawn_blocking(move || {
        scan_and_ingest_blocking(
            &stats_for_task,
            accounts.as_ref(),
            force_rescan,
            agent_filter.as_deref(),
        )
    })
    .await;

    let now = logging::now_ms();
    match join_res {
        Ok((report, agent_errors)) => {
            {
                let mut rt = runtime_state().lock().unwrap_or_else(|err| err.into_inner());
                rt.syncing = false;
                rt.last_sync_at = Some(now);
                rt.last_inserted = report.inserted;
                rt.last_deduped_existing = report.deduped_existing;
                rt.last_deduped_gateway = report.deduped_gateway;
                rt.last_error = None;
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
            if report.inserted > 0 {
                let msg = format!(
                    "已导入 {} 条本机直连请求（去重网关同源 {} 条）",
                    report.inserted, report.deduped_gateway
                );
                logging::console_line("[LocalDirect]", &msg);
                logging::log_event(
                    "info",
                    "server",
                    &format!("[LocalDirect] {msg}"),
                    Some(json!({
                        "routine": true,
                        "component": "LocalDirect",
                        "inserted": report.inserted,
                        "dedupedGateway": report.deduped_gateway,
                    })),
                );
            }
            Ok(json!({
                "success": true,
                "report": report,
                "status": status_json(&stats),
            }))
        }
        Err(err) => {
            let msg = format!("本机直连扫描任务异常: {err}");
            logging::log_with_level("[LocalDirect]", &msg, "error");
            {
                let mut rt = runtime_state().lock().unwrap_or_else(|err| err.into_inner());
                rt.syncing = false;
                rt.last_sync_at = Some(now);
                rt.last_error = Some(msg.clone());
            }
            Err(msg)
        }
    }
}

#[derive(Default)]
struct BgSyncQueue {
    worker_active: bool,
    pending: bool,
    pending_force: bool,
    pending_all: bool,
    pending_agents: HashSet<String>,
}

fn bg_sync_queue() -> &'static Mutex<BgSyncQueue> {
    static QUEUE: OnceLock<Mutex<BgSyncQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(BgSyncQueue::default()))
}

pub fn trigger_background_sync(
    stats: Arc<RequestStats>,
    accounts: Option<AccountStore>,
    force_rescan: bool,
    only_agent: Option<String>,
) {
    let should_spawn = {
        let mut q = bg_sync_queue().lock().unwrap_or_else(|e| e.into_inner());
        q.pending = true;
        q.pending_force |= force_rescan;
        match only_agent {
            Some(id) if !id.trim().is_empty() => {
                q.pending_agents.insert(id.trim().to_string());
            }
            _ => {
                q.pending_all = true;
            }
        }
        if q.worker_active {
            false
        } else {
            q.worker_active = true;
            true
        }
    };
    if !should_spawn {
        return;
    }

    crate::spawn_task(async move {
        // 短暂聚合连续安装多个采集插件时密集触发的同步请求，避免排成多轮全量扫描。
        tokio::time::sleep(Duration::from_millis(180)).await;
        loop {
            let batch = {
                let mut q = bg_sync_queue().lock().unwrap_or_else(|e| e.into_inner());
                if !q.pending {
                    q.worker_active = false;
                    None
                } else {
                    let force = q.pending_force;
                    let all = q.pending_all || q.pending_agents.len() > 1;
                    let single = if all {
                        None
                    } else {
                        q.pending_agents.iter().next().cloned()
                    };
                    q.pending = false;
                    q.pending_force = false;
                    q.pending_all = false;
                    q.pending_agents.clear();
                    Some((force, single))
                }
            };
            let Some((force, single)) = batch else {
                break;
            };
            let _ = sync_now(stats.clone(), accounts.clone(), force, single).await;
        }
    });
}

pub fn spawn(stats: Arc<RequestStats>, accounts: Option<AccountStore>) {
    let notify = wake_notify().clone();
    crate::spawn_task(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        loop {
            let cfg = settings::load();
            if cfg.enabled {
                let _ = sync_now(stats.clone(), accounts.clone(), false, None).await;
            }
            let wait = Duration::from_secs(cfg.poll_interval_secs.clamp(
                settings::MIN_POLL_INTERVAL_SECS,
                settings::MAX_POLL_INTERVAL_SECS,
            ));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = notify.notified() => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
}
