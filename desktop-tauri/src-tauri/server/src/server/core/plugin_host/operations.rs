//! 插件下载任务在服务端执行，进度按包 id 隔离；下载后自动验签、安装并热加载。

use std::collections::{BTreeMap, HashMap};
use std::sync::{atomic::{AtomicU64, Ordering}, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};

use super::{catalog, packages, update};
use crate::server::core::task_state::{self, Claim, ManualBackoff};
use crate::server::logging;

mod activation;
mod management;
mod policy;
pub use management::{change, PackChange};
use policy::InstallPolicy;

static OPERATION_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchTimeout {
    pub running_version: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Operation {
    pub id: String,
    pub operation_id: String,
    pub action: String,
    pub stage: String,
    pub active: bool,
    pub done: bool,
    pub received: u64,
    pub total: u64,
    pub percent: Option<f64>,
    pub version: String,
    pub required: bool,
    pub required_version: Option<String>,
    pub error: Option<String>,
    pub host_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switch_timeout: Option<SwitchTimeout>,
    pub updated_at: i64,
    pub result: Option<Value>,
}

fn tasks() -> &'static Mutex<BTreeMap<String, Operation>> {
    static TASKS: OnceLock<Mutex<BTreeMap<String, Operation>>> = OnceLock::new();
    TASKS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn mutation_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

pub async fn mutation_guard() -> MutexGuard<'static, ()> {
    mutation_lock().lock().await
}

fn record_key(id: &str) -> String {
    format!("pluginOperation:{id}")
}

fn operation_id() -> String {
    format!("{}-{}-{}", std::process::id(), logging::now_ms(), OPERATION_SEQUENCE.fetch_add(1, Ordering::Relaxed))
}

struct OperationGuard {
    id: String,
    operation_id: String,
    guard: Option<task_state::RunGuard>,
    policy: InstallPolicy,
}

impl OperationGuard {
    fn finish(mut self, result: Result<&Value, &String>) {
        if let Some(guard) = self.guard.take() {
            finish_operation(&self.id, result, guard, self.policy);
        }
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        let current = tasks().lock().ok().is_some_and(|tasks| tasks.get(&self.id)
            .is_some_and(|operation| operation.active && operation.operation_id == self.operation_id));
        if current {
            if let Some(guard) = self.guard.take() {
                let error = "插件安装任务中断，请刷新后查看插件状态再重试".to_string();
                finish_operation(&self.id, Err(&error), guard, self.policy);
            }
        }
    }
}

fn mutate(id: &str, update: impl FnOnce(&mut Operation)) {
    if let Ok(mut tasks) = tasks().lock() {
        if let Some(task) = tasks.get_mut(id) {
            task.updated_at = logging::now_ms();
            update(task);
        }
    }
}

fn persist(id: &str) {
    let operation = tasks().lock().ok().and_then(|tasks| tasks.get(id).cloned());
    if let Some(operation) = operation {
        if let Ok(value) = serde_json::to_value(operation) {
            let _ = task_state::store_value(&record_key(id), value);
        }
    }
}

pub(super) fn set_stage(id: &str, stage: &str) {
    let changed = tasks().lock().map(|mut tasks| {
        let Some(task) = tasks.get_mut(id) else { return false };
        if task.stage == stage { return false; }
        task.stage = stage.to_string();
        task.percent = None;
        task.updated_at = logging::now_ms();
        true
    }).unwrap_or(false);
    if changed { persist(id); }
}

pub fn active(id: &str) -> bool {
    tasks()
        .lock()
        .ok()
        .and_then(|tasks| tasks.get(id).map(|task| task.active))
        .unwrap_or(false)
}

pub(crate) fn active_for_provider(provider: &str) -> bool {
    super::provider_pack(provider).is_some_and(|id| active(&id))
}

pub fn snapshot() -> Value {
    snapshot_with_states(&task_state::read_all().unwrap_or_default())
}

/// 精简操作结果中缓存的包摘要，剔除体积庞大的内联图标与清单冗余字段，
/// 仅保留界面提示与状态同步需要的核心元数据，避免把几十 KB 图标重复写进数据库和列表响应。
fn slim_operation_pack(pack: &Value) -> Value {
    let Some(obj) = pack.as_object() else {
        return pack.clone();
    };
    let mut slim = serde_json::Map::new();
    for key in ["id", "name", "version", "enabled", "signed", "providers"] {
        if let Some(val) = obj.get(key) {
            slim.insert(key.to_string(), val.clone());
        }
    }
    Value::Object(slim)
}

fn slim_operation_result(result: Option<&Value>) -> Option<Value> {
    let result = result?;
    let Some(obj) = result.as_object() else {
        return Some(result.clone());
    };
    let mut out = serde_json::Map::new();
    if let Some(notice) = obj.get("installNotice") {
        out.insert("installNotice".to_string(), notice.clone());
    }
    if let Some(pack) = obj.get("pack") {
        if !pack.is_null() {
            out.insert("pack".to_string(), slim_operation_pack(pack));
        }
    }
    Some(Value::Object(out))
}

pub fn snapshot_with_states(states: &HashMap<String, task_state::TaskState>) -> Value {
    let mut operations = tasks()
        .lock()
        .map(|tasks| tasks.clone())
        .unwrap_or_default();
    for operation in operations.values_mut() {
        operation.result = slim_operation_result(operation.result.as_ref());
    }
    for (key, state) in states {
        let Some(id) = key.strip_prefix("pluginOperation:") else {
            continue;
        };
        if operations.contains_key(id) {
            continue;
        }
        let Some(value) = &state.value else {
            continue;
        };
        let Ok(mut operation) = serde_json::from_value::<Operation>(value.clone()) else {
            continue;
        };
        if operation.active {
            operation.active = false;
            operation.stage = "failed".to_string();
            operation.error = Some("上次插件安装中断，请重试".to_string());
        } else {
            // 旧记录里的 updatedAt 是最后一次进度的时间，任务排期另存了真正的结束时间。
            operation.updated_at = operation.updated_at.max(state.last_run_at);
        }
        operation.result = None;
        operations.insert(id.to_string(), operation);
    }
    json!({ "operations": operations.into_values().collect::<Vec<_>>() })
}

pub async fn install_prepared(prepared: packages::PreparedPack) -> Result<Value, String> {
    let (_, task) = spawn_prepared(prepared)?;
    task.await.map_err(|error| format!("插件安装任务中断：{error}"))?
}

pub fn start_prepared(prepared: packages::PreparedPack) -> Result<Operation, String> {
    spawn_prepared(prepared).map(|(operation, _)| operation)
}

fn spawn_prepared(prepared: packages::PreparedPack) -> Result<(Operation, tokio::task::JoinHandle<Result<Value, String>>), String> {
    let id = prepared.id().to_string();
    let guard = claim_operation(&id, InstallPolicy::Manual)?;
    let operation = Operation {
        id: id.clone(), operation_id: operation_id(), action: "install".to_string(), stage: "waiting".to_string(), active: true,
        version: prepared.record(&super::PackRegistry::load()).version,
        updated_at: logging::now_ms(), ..Default::default()
    };
    tasks().lock().map_err(|_| "插件任务状态不可用".to_string())?.insert(id.clone(), operation.clone());
    persist(&id);
    let guard = OperationGuard { id, operation_id: operation.operation_id.clone(), guard: Some(guard), policy: InstallPolicy::Manual };
    let task = crate::spawn_task(async move {
        let result = activation::install(prepared, None).await;
        guard.finish(result.as_ref());
        result
    });
    Ok((operation, task))
}

pub fn start_cached(
    id: &str,
    action: &str,
    target: &str,
    version: &str,
    platform: &Value,
    automatic: bool,
) -> Result<Operation, String> {
    start_cached_with_wait(id, action, target, version, platform, automatic).map(|(operation, _)| operation)
}

pub(crate) fn start_cached_with_wait(
    id: &str,
    action: &str,
    target: &str,
    version: &str,
    platform: &Value,
    automatic: bool,
) -> Result<(Operation, tokio::task::JoinHandle<Result<Value, String>>), String> {
    if target != super::host_target() && target != super::wasm::manifest::TARGET {
        return Err("只能安装当前网关平台的插件包".to_string());
    }
    if platform["target"] != super::wasm::manifest::TARGET {
        return Err(super::support::LEGACY_REASON.to_string());
    }
    let asset = update::PackAsset {
        version: version.to_string(),
        name: update::asset_name(id, version, platform["target"].as_str().unwrap_or(target)),
        url: platform["url"].as_str().unwrap_or("").to_string(),
        size: platform["size"].as_u64().unwrap_or(0),
        page: String::new(),
        require_signed: true,
        sha256: platform["sha256"].as_str().map(str::to_string),
    };
    let policy = if automatic {
        InstallPolicy::Automatic(super::settings::current().channels())
    } else {
        InstallPolicy::Manual
    };
    start_asset_with_wait(id, action, asset, policy)
}

fn claim_operation(id: &str, policy: InstallPolicy) -> Result<task_state::RunGuard, String> {
    if active(id) { return Err("这个插件正在下载或安装".to_string()); }
    match task_state::claim(
        &record_key(id), 60_000, true,
        if policy.automatic() { ManualBackoff::Respect } else { ManualBackoff::Bypass },
        0,
    )? {
        Claim::Acquired(guard) => Ok(guard),
        Claim::Deferred(state) => Err(state.waiting_message()),
    }
}

fn finish_operation(
    id: &str,
    result: Result<&Value, &String>,
    guard: task_state::RunGuard,
    _policy: InstallPolicy,
) {
    let success = result.is_ok_and(|result| result["hostError"].is_null());
    let mut value = Value::Null;
    mutate(id, |operation| {
        operation.active = false;
        operation.done = success;
        operation.stage = if success { "done" } else { "failed" }.to_string();
        operation.percent = success.then_some(100.0);
        match result {
            Ok(result) => operation.host_error = result["hostError"].as_str().map(str::to_string),
            Err(error) => operation.error = Some(error.clone()),
        }
        operation.result = result.ok().map(|result| {
            let mut out = serde_json::Map::new();
            out.insert("installNotice".to_string(), result["installNotice"].clone());
            if !result["pack"].is_null() {
                out.insert("pack".to_string(), slim_operation_pack(&result["pack"]));
            }
            Value::Object(out)
        });
        value = serde_json::to_value(&*operation).unwrap_or(Value::Null);
    });
    let message = value["error"].as_str().or_else(|| value["hostError"].as_str())
        .unwrap_or("插件安装完成").to_string();
    if !success { logging::log("[Plugin]", &message); }
    let _ = guard.finish(success, message, Some(value), 0, 60_000);
}

fn start_asset(
    id: &str,
    action: &str,
    asset: update::PackAsset,
    policy: InstallPolicy,
) -> Result<Operation, String> {
    start_asset_with_wait(id, action, asset, policy).map(|(operation, _)| operation)
}

fn start_asset_with_wait(
    id: &str,
    action: &str,
    asset: update::PackAsset,
    policy: InstallPolicy,
) -> Result<(Operation, tokio::task::JoinHandle<Result<Value, String>>), String> {
    policy.validate(id, &asset)?;
    crate::server::core::update::assert_downloadable(&asset.url).map_err(|error| error.message)?;
    let guard = claim_operation(id, policy)?;
    let operation = Operation {
        id: id.to_string(),
        operation_id: operation_id(),
        action: action.to_string(),
        stage: "downloading".to_string(),
        active: true,
        version: asset.version.clone(),
        required: false,
        required_version: None,
        updated_at: logging::now_ms(),
        ..Default::default()
    };
    tasks()
        .lock()
        .map_err(|_| "插件任务状态不可用".to_string())?
        .insert(id.to_string(), operation.clone());
    persist(id);
    let id = id.to_string();
    let guard = OperationGuard { id: id.clone(), operation_id: operation.operation_id.clone(), guard: Some(guard), policy };
    let handle = crate::spawn_task(async move {
        let result = run(&id, &asset, policy).await;
        guard.finish(result.as_ref());
        result
    });
    Ok((operation, handle))
}

async fn run(
    id: &str,
    asset: &update::PackAsset,
    policy: InstallPolicy,
) -> Result<Value, String> {
    let bytes = update::download(asset, |received, total| {
        mutate(id, |task| {
            task.received = received;
            task.total = total;
            task.percent = if total > 0 {
                Some((received as f64 / total as f64 * 100.0).min(100.0))
            } else {
                None
            };
        });
    })
    .await?;
    mutate(id, |task| {
        task.stage = "verifying".to_string();
        task.percent = None;
    });
    persist(id);
    let expected_id = id.to_string();
    let version = asset.version.clone();
    let require_signed = policy.signed() || asset.require_signed;
    let prepared = tokio::task::spawn_blocking(move || {
        packages::prepare(&bytes, Some(&expected_id), Some(&version), require_signed)
    })
    .await
    .map_err(|error| format!("插件校验任务中断：{error}"))??;
    policy.validate(id, asset)?;
    set_stage(id, "waiting");
    activation::install(prepared, Some((policy, asset.clone()))).await
}

pub async fn start(id: &str, action: &str, target: &str) -> Result<Operation, String> {
    if target != super::host_target() && target != super::wasm::manifest::TARGET {
        return Err("只能安装当前网关平台的插件包".to_string());
    }
    let packs = super::list_packs();
    let pack = packs.iter().find(|pack| pack.id == id);
    if action == "update" && pack.is_none() {
        return Err("还没有安装这个插件包".to_string());
    }
    if action == "update" && pack.is_some_and(|pack| pack.support_state == super::PackSupportState::LegacyUnsupported) {
        return Err(super::support::LEGACY_REASON.to_string());
    }
    const INSTALL_CATALOG_TTL_MS: i64 = 5 * 60 * 1000;
    let cached = catalog::snapshot();
    let now = logging::now_ms();
    let checked_at = cached["checkedAt"].as_i64().unwrap_or(0);
    let fresh = cached["checked"] == true
        && cached["stale"] != true
        && checked_at > 0
        && now >= checked_at
        && now - checked_at < INSTALL_CATALOG_TTL_MS;
    let catalog = if fresh {
        cached
    } else {
        catalog::refresh(true).await?
    };
    let entry = catalog["plugins"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == id))
        .ok_or_else(|| format!("插件索引里没有这个包：{id}"))?;
    if entry["error"] == true {
        return Err(entry["reason"]
            .as_str()
            .unwrap_or("插件更新检查失败")
            .to_string());
    }
    if entry["hostCompatible"] == false || entry["upgradeAppRequired"] == true {
        return Err(entry["compatibilityReason"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("当前软件版本过低，请先升级主程序后再安装")
            .to_string());
    }
    let version = entry["version"]
        .as_str()
        .ok_or_else(|| "当前通道暂无可安装的版本".to_string())?;
    if action == "update"
        && pack.is_some_and(|pack| {
            crate::server::core::update::compare_versions(version, &pack.version) != Some(1)
        })
    {
        return Err("已经是最新版本".to_string());
    }
    let platform = entry["platforms"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["target"] == super::wasm::manifest::TARGET))
        .ok_or_else(|| "当前平台暂无安装包".to_string())?;
    start_cached(id, action, target, version, platform, false)
}
