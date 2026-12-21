mod category;
mod cleanup;
mod execution;
mod settings;
mod travel;

pub(crate) use category::Category;
pub(crate) use cleanup::{prune_accounts, retain_accounts};
pub(crate) use travel::{
    configure as configure_travel,
    run as run_travel,
    state as travel_state,
    state_with as travel_state_with,
};

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use chrono::Timelike;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::server::core::{account_store::AccountStore, task_state};
use crate::server::logging;
use super::super::{Host, registry};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Definition {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub times: Vec<String>,
    #[serde(default)]
    pub interval_ms: Option<i64>,
    #[serde(default = "zone")]
    pub utc_offset_minutes: i32,
    #[serde(default)]
    pub checkin: bool,
    #[serde(default)]
    pub legacy_config: Option<String>,
    #[serde(skip)]
    pub category: Category,
}
fn zone() -> i32 { 480 }

fn definitions() -> &'static Mutex<HashMap<String, Vec<Definition>>> {
    static TABLE: OnceLock<Mutex<HashMap<String, Vec<Definition>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) async fn load(host: &Host, provider: &str) -> Result<(), String> {
    if host.options.wasm.as_ref().is_none_or(|options| !options.allows("tasks.v1")) {
        return Err("插件未声明任务能力".into());
    }
    let declared = host.call_coded("tasks.list", json!({ "provider": provider }), Duration::from_secs(10)).await
        .map_err(|error| error.message)?;
    let mut tasks: Vec<Definition> = serde_json::from_value(declared).map_err(|_| "插件任务声明格式无效")?;
    if tasks.len() > 32 { return Err("插件任务数量超过上限".into()); }
    let mut ids = std::collections::HashSet::new();
    let mut checkin = false;
    for task in &mut tasks {
        if task.checkin && (checkin || task.interval_ms.is_some() || task.times.len() != 1) {
            return Err("签到窗口只能声明一条每日时刻".into());
        }
        checkin |= task.checkin;
        if task.legacy_config.as_deref().is_some_and(|key| key != settings::LEGACY_TRAVEL
            || provider != "workbuddy" || task.id != "travel" || task.utc_offset_minutes != 480
            || task.interval_ms.is_some()) {
            return Err("任务不允许读取其他主程序配置".into());
        }
        if task.id.is_empty() || task.id.len() > 64 || !task.id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            || !ids.insert(task.id.clone()) || task.label.is_empty() || task.label.len() > 256
            || !(-720..=840).contains(&task.utc_offset_minutes) || task.times.len() > 24
            || task.interval_ms.is_some_and(|ms| !(60_000..=30 * 86_400_000).contains(&ms))
            || task.interval_ms.is_some() == !task.times.is_empty() {
            return Err("插件任务名称或排程无效".into());
        }
        for time in &mut task.times { *time = super::super::schedules::normalize_time(time).ok_or("插件任务时刻无效")?; }
        task.times.sort(); task.times.dedup();
    }
    let categories = category::load(host, provider, &tasks).await;
    for task in &mut tasks { task.category = categories.get(&task.id).copied().unwrap_or_default(); }
    definitions().lock().map_err(|_| "插件任务列表不可用")?.insert(provider.into(), tasks);
    Ok(())
}

pub(crate) fn forget(provider: &str) {
    if let Ok(mut table) = definitions().lock() { table.remove(provider); }
}

pub(crate) fn checkin_time(provider: &str) -> Option<String> {
    let table = definitions().lock().ok()?;
    let task = table.get(provider)?.iter().find(|task| task.checkin)?;
    let time = chrono::NaiveTime::parse_from_str(task.times.first()?, "%H:%M").ok()?;
    let minutes = (time.num_seconds_from_midnight() as i32 / 60 + 480 - task.utc_offset_minutes).rem_euclid(1440);
    Some(format!("{:02}:{:02}", minutes / 60, minutes % 60))
}

fn definition(provider: &str, id: &str) -> Option<Definition> {
    definitions().lock().ok()?.get(provider)?.iter().find(|task| task.id == id && !task.checkin).cloned()
}

pub(crate) fn has_task(provider: &str, id: &str) -> bool {
    definition(provider, id).is_some()
}

/// 插件级运行环境操作（不依赖任何账号即可执行，如 Antigravity 的 CLI 状态检测与下载）。
pub(super) fn is_provider_level(provider: &str, id: &str) -> bool {
    provider == "antigravity" && matches!(id, "check_cli" | "install_cli")
}

fn current(provider: &str, task: &Definition) -> Definition { settings::current(provider, task) }

fn filter_operation_snapshot(
    mut operation: Value,
    public_by_id: &HashMap<String, std::sync::Arc<Value>>,
    provider: &str,
    runs: &[Value],
    provider_level: bool,
) -> Value {
    let active = operation.get("active").and_then(Value::as_bool) == Some(true);
    let interrupted = operation.get("interrupted").and_then(Value::as_bool) == Some(true);
    if active || interrupted {
        return operation;
    }
    let Some(object) = operation.as_object_mut() else {
        return operation;
    };
    let mut had_rows = false;
    let mut removed_any = false;
    for key in ["results", "actions"] {
        if let Some(Value::Array(items)) = object.get_mut(key) {
            if !items.is_empty() {
                had_rows = true;
            }
            let before = items.len();
            items.retain(|row| {
                let id = row.get("account")
                    .and_then(Value::as_str)
                    .or_else(|| row.get("accountId").and_then(Value::as_str));
                if provider_level && id == Some("") {
                    return true;
                }
                id.and_then(|id| public_by_id.get(id))
                    .is_some_and(|account| account.get("provider").and_then(Value::as_str) == Some(provider))
            });
            if items.len() != before {
                removed_any = true;
            }
        }
    }
    let first_run_error = runs
        .iter()
        .find_map(|run| run.get("error").and_then(Value::as_str).map(str::to_string));
    let any_run_issue = first_run_error.is_some()
        || runs.iter().any(|run| run.get("interrupted") == Some(&Value::Bool(true)));
    if removed_any || (had_rows && !any_run_issue && object.get("error").is_some_and(|value| !value.is_null())) {
        if let Some(rows) = object
            .get("results")
            .and_then(Value::as_array)
            .or_else(|| object.get("actions").and_then(Value::as_array))
            .cloned()
        {
            let failed = rows.iter().filter(|row| row.get("success") == Some(&Value::Bool(false))).count();
            object.insert("accounts".into(), json!(rows.len()));
            object.insert("failed".into(), json!(failed));
            let success = (!rows.is_empty()).then_some(failed == 0);
            object.insert("success".into(), success.map(Value::from).unwrap_or(Value::Null));
            if !any_run_issue {
                object.remove("error");
            } else if let Some(message) = first_run_error {
                object.insert("error".into(), json!(message));
            }
        }
    }
    operation
}

fn build_snapshot(
    store: &AccountStore,
    checkin_only: bool,
    records: &Result<HashMap<String, task_state::TaskState>, String>,
) -> Value {
    let table = definitions().lock().map(|table| table.clone()).unwrap_or_default();
    let unavailable = if !settings::readable() {
        Some("任务配置暂不可读，请刷新状态；不会发送任务")
    } else if records.is_err() {
        Some("任务记录暂不可读，请刷新状态；不会发送任务")
    } else { None };
    let empty_states = HashMap::new();
    let states = records.as_ref().unwrap_or(&empty_states);
    let account_snapshot = store.routing_snapshot();
    let mut rows: Vec<_> = table.into_iter().filter(|(provider, _)| registry::serves(provider)).flat_map(|(provider, tasks)| {
        let mut provider_label: Option<String> = None;
        let account_snapshot = &account_snapshot;
        tasks.into_iter().filter(|task| !task.checkin && (!checkin_only || task.category.belongs_to_checkin())).map(move |task| {
            let label = provider_label
                .get_or_insert_with(|| crate::server::core::providers::label_of(&provider))
                .clone();
            let task = current(&provider, &task);
            let provider_level = is_provider_level(&provider, &task.id);
            let prefix = format!("pluginTask:{provider}:{}:", task.id);
            let mut runs: Vec<_> = states.iter().filter(|(key, _)| key.starts_with(&prefix))
                .filter_map(|(key, state)| {
                    let account_id = key.strip_prefix(&prefix)?;
                    let name = if provider_level && account_id.is_empty() {
                        Some(json!(label))
                    } else {
                        let account = account_snapshot.public_by_id.get(account_id)?;
                        if account.get("provider").and_then(Value::as_str) != Some(provider.as_str()) {
                            return None;
                        }
                        account.get("displayName").and_then(Value::as_str).filter(|s| !s.is_empty())
                            .or_else(|| account.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()))
                            .map(|s| json!(s))
                            .or_else(|| state.value.as_ref().and_then(|value| value.get("name")).cloned())
                    };
                    let running = state.running();
                    let interrupted = !running && state.last_attempt_at > state.last_run_at;
                    Some(json!({ "account": account_id,
                        "name": name, "running": running,
                        "interrupted": interrupted, "lastRunAt": state.last_run_at, "nextRunAt": state.next_run_at,
                        "retryAt": state.retry_at,
                        "error": if interrupted { Some("上次执行中断，结果未确认；不会自动重发任务") } else { state.last_error.as_deref() },
                        "result": if interrupted { None } else { state.last_result.as_deref() } }))
                }).collect();
            runs.sort_by(|left, right| left["account"].as_str().cmp(&right["account"].as_str()));
            let operation = filter_operation_snapshot(
                execution::snapshot(states.get(&execution::key(&provider, &task.id))),
                &account_snapshot.public_by_id,
                &provider,
                &runs,
                provider_level,
            );
            json!({ "provider": provider, "providerLabel": label,
                "category": task.category, "unavailable": unavailable,
                "operation": operation,
                "task": task, "runs": runs })
        }).collect::<Vec<_>>()
    }).collect();
    rows.sort_by(|left, right| left["provider"].as_str().cmp(&right["provider"].as_str()));
    json!(rows)
}

pub(crate) fn snapshot(store: &AccountStore) -> Value {
    let records = task_state::read_all();
    build_snapshot(store, false, &records)
}

pub(crate) fn checkin_snapshot_with(
    store: &AccountStore,
    records: &Result<HashMap<String, task_state::TaskState>, String>,
) -> Value {
    build_snapshot(store, true, records)
}

pub(crate) fn configure(provider: &str, id: &str, patch: &Value) -> Result<(), String> {
    if !super::has_capability(provider, "tasks.v1") || !registry::serves(provider) { return Err("插件任务当前不可用".into()); }
    let task = definition(provider, id).ok_or("任务不存在")?;
    settings::save(provider, &task, patch)
}

fn interval(task: &Definition, now: i64) -> (bool, i64, i64) {
    if let Some(interval) = task.interval_ms { return (true, interval, 0); }
    let offset = i64::from(task.utc_offset_minutes) * 60_000;
    let local = now + offset;
    let day = local.div_euclid(86_400_000) * 86_400_000 - offset;
    let times: Vec<i64> = task.times.iter().filter_map(|time| {
        let parsed = chrono::NaiveTime::parse_from_str(time, "%H:%M").ok()?;
        Some(day + i64::from(parsed.num_seconds_from_midnight()) * 1000)
    }).collect();
    let due = times.iter().copied().filter(|at| *at <= now).max().unwrap_or(0);
    let next = times.iter().copied().filter(|at| *at > now).min()
        .or_else(|| times.first().map(|at| at + 86_400_000)).unwrap_or(now + 86_400_000);
    (due > 0, (next - now).max(1000), due)
}

pub(crate) async fn run(store: &AccountStore, provider: &str, id: &str, manual: bool) -> Result<Value, String> {
    execution::run(store, provider, id, manual).await
}

pub(crate) async fn run_account(store: &AccountStore, provider: &str, id: &str, account_id: &str) -> Result<Value, String> {
    execution::run_account(store, provider, id, account_id).await
}

pub(crate) async fn launch(store: AccountStore, provider: &str, id: &str) -> Result<Value, String> {
    execution::launch(store, provider, id).await
}

pub(crate) async fn retry_account(store: &AccountStore, provider: &str, id: &str, account_id: &str) -> Result<Value, String> {
    execution::retry_account(store, provider, id, account_id).await
}

pub(crate) async fn launch_account(store: AccountStore, provider: &str, id: &str, account_id: &str) -> Result<Value, String> {
    execution::launch_account(store, provider, id, account_id).await
}

struct RunningProvider {
    provider: String,
    running: std::sync::Arc<Mutex<std::collections::HashSet<String>>>,
}
impl Drop for RunningProvider {
    fn drop(&mut self) { if let Ok(mut running) = self.running.lock() { running.remove(&self.provider); } }
}

pub(crate) fn spawn(store: AccountStore) {
    let running = std::sync::Arc::new(Mutex::new(std::collections::HashSet::new()));
    crate::spawn_task(async move {
        loop {
            let table = definitions().lock().map(|table| table.clone()).unwrap_or_default();
            for (provider, tasks) in table {
                if !registry::serves(&provider) || !super::has_capability(&provider, "tasks.v1") { continue; }
                if !running.lock().is_ok_and(|mut running| running.insert(provider.clone())) { continue; }
                let store = store.clone();
                let running = running.clone();
                crate::spawn_task(async move {
                    let _guard = RunningProvider { provider: provider.clone(), running };
                    for task in tasks.into_iter().filter(|task| !task.checkin) {
                        if let Err(error) = run(&store, &provider, &task.id, false).await {
                            logging::verbose("[PluginTask]", &error);
                        }
                    }
                });
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn filters_deleted_account_errors_out_of_operation_snapshot() {
        let mut public_by_id = HashMap::new();
        public_by_id.insert("acc-alive".to_string(), Arc::new(json!({ "id": "acc-alive", "provider": "workbuddy" })));
        let operation = json!({
            "active": false,
            "accounts": 2,
            "failed": 1,
            "success": false,
            "error": "WorkBuddy未返回合法JSON",
            "results": [
                { "account": "acc-deleted", "success": false, "message": "WorkBuddy未返回合法JSON" },
                { "account": "acc-alive", "success": true, "message": "ok" }
            ],
            "actions": [
                { "account": "acc-deleted", "success": false, "message": "WorkBuddy未返回合法JSON" },
                { "account": "acc-alive", "success": true, "message": "ok" }
            ]
        });
        let runs = vec![json!({ "account": "acc-alive", "running": false, "interrupted": false })];

        let filtered = filter_operation_snapshot(operation, &public_by_id, "workbuddy", &runs, false);
        assert_eq!(filtered["accounts"], json!(1));
        assert_eq!(filtered["failed"], json!(0));
        assert_eq!(filtered["success"], json!(true));
        assert!(filtered.get("error").is_none());
        assert_eq!(filtered["results"].as_array().unwrap().len(), 1);
        assert_eq!(filtered["results"][0]["account"], json!("acc-alive"));
    }

    #[test]
    fn provider_level_tasks_only_match_accountless_maintenance_actions() {
        assert!(is_provider_level("antigravity", "check_cli"));
        assert!(is_provider_level("antigravity", "install_cli"));
        assert!(!is_provider_level("officeace", "model-probe"));
        assert!(!is_provider_level("workbuddy", "travel"));
        assert!(!is_provider_level("antigravity", "other"));
    }

    #[test]
    fn preserves_provider_level_rows_in_operation_snapshot_without_accounts() {
        let public_by_id = HashMap::new();
        let operation = json!({
            "active": false,
            "accounts": 1,
            "failed": 0,
            "success": true,
            "results": [
                { "account": "", "accountId": "", "name": "Antigravity", "success": true, "message": "ok" }
            ],
            "actions": [
                { "account": "", "accountId": "", "name": "Antigravity", "success": true, "message": "ok" }
            ]
        });
        let runs = vec![json!({ "account": "", "running": false, "interrupted": false })];

        let filtered = filter_operation_snapshot(operation, &public_by_id, "antigravity", &runs, true);
        assert_eq!(filtered["accounts"], json!(1));
        assert_eq!(filtered["success"], json!(true));
        assert_eq!(filtered["results"].as_array().unwrap().len(), 1);
        assert_eq!(filtered["results"][0]["account"], json!(""));
        assert_eq!(filtered["actions"].as_array().unwrap().len(), 1);
    }
}
