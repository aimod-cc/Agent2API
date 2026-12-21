use std::collections::HashSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::{current, definition, interval, registry, settings, AccountStore, Definition};
use crate::server::core::plugin_host::rpc::RpcAdapter;
use crate::server::core::task_state::{self, Claim, ManualBackoff};
use crate::server::logging;

pub(super) fn key(provider: &str, id: &str) -> String { format!("pluginTaskBatch:{provider}:{id}") }

fn account_key(provider: &str, id: &str, account_id: &str) -> String {
    format!("pluginTask:{provider}:{id}:{account_id}")
}

/// 同一 `(provider, task, account)` 的进程内串行锁，避免定时任务与签到后顺带执行同时争抢 WASM 账号锁。
fn account_lock(provider: &str, id: &str, account_id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    static LOCKS: OnceLock<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = map.lock().unwrap_or_else(|error| error.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    let key = account_key(provider, id, account_id);
    match locks.get(&key).and_then(Weak::upgrade) {
        Some(lock) => lock,
        None => {
            let lock = Arc::new(tokio::sync::Mutex::new(()));
            locks.insert(key, Arc::downgrade(&lock));
            lock
        }
    }
}

async fn acquire_task_adapter(provider: &str) -> Result<RpcAdapter, String> {
    if !super::super::has_capability(provider, "tasks.v1") || !registry::serves(provider) {
        return Err("插件任务当前不可用".into());
    }
    let Some(adapter) = registry::acquire(provider).await.map_err(|error| error.message)? else {
        return Err("提供商插件尚未就绪".into());
    };
    if adapter.host().options.wasm.as_ref().is_none_or(|options| !options.allows("tasks.v1")) {
        return Err("当前插件未声明任务能力".into());
    }
    Ok(adapter)
}

pub(super) fn snapshot(state: Option<&task_state::TaskState>) -> Value {
    let Some(state) = state else { return json!({ "active": false }) };
    let active = state.running();
    let mut value = state.value.as_ref().filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({}));
    if !active && (value["active"] == true || state.last_attempt_at > state.last_run_at) {
        return json!({ "active": false, "at": state.last_attempt_at, "success": null,
            "error": "上次执行中断，结果未确认；不会自动重发任务", "interrupted": true });
    }
    value["active"] = json!(active);
    if !active && value["error"].is_null() && value["skipped"] != true {
        if let Some(error) = &state.last_error { value["error"] = json!(error); }
    }
    value
}

struct Prepared {
    provider: String,
    task: Definition,
    adapter: RpcAdapter,
    guard: task_state::RunGuard,
    accounts: Vec<Value>,
    provider_level: bool,
    planned_at: i64,
    manual: bool,
}

async fn prepare(store: &AccountStore, provider: &str, id: &str, manual: bool) -> Result<Option<Prepared>, String> {
    let adapter = acquire_task_adapter(provider).await?;
    if !settings::readable() { return Err("任务配置暂不可读，请刷新状态；不会发送任务".into()); }
    let task = current(provider, &definition(provider, id).ok_or("任务不存在")?);
    let (due, _, planned_at) = interval(&task, logging::now_ms());
    if !manual && (!task.enabled || !due || planned_at > 0 && settings::legacy_fired(&task, planned_at)) {
        return Ok(None);
    }
    let provider_level = super::is_provider_level(provider, &task.id);
    let accounts = if provider_level {
        Vec::new()
    } else {
        let accounts = store.maintenance_accounts_for_provider(provider);
        if accounts.is_empty() {
            return if manual { Err("没有可执行账号".into()) } else { Ok(None) };
        }
        accounts
    };
    if !manual {
        let now = logging::now_ms();
        let mut pending = false;
        if provider_level {
            let state = task_state::read(&account_key(provider, id, ""))?;
            pending = (planned_at <= 0 || state.last_attempt_at < planned_at) && state.due_at() <= now;
        } else {
            for account in &accounts {
                let Some(account) = account["id"].as_str() else { continue };
                let state = task_state::read(&account_key(provider, id, account))?;
                if (planned_at <= 0 || state.last_attempt_at < planned_at) && state.due_at() <= now { pending = true; break; }
            }
        }
        if !pending { return Ok(None); }
    }
    let backoff = if manual { ManualBackoff::Bypass } else { ManualBackoff::Respect };
    let guard = match task_state::claim(&key(provider, id), 0, manual, backoff, 1000)? {
        Claim::Acquired(guard) => guard,
        Claim::Deferred(state) if manual => {
            return Err(if backoff == ManualBackoff::Bypass {
                state.waiting_message_bypassing()
            } else {
                state.waiting_message()
            });
        }
        Claim::Deferred(_) => return Ok(None),
    };
    Ok(Some(Prepared { provider: provider.into(), task, adapter, guard, accounts, provider_level, planned_at, manual }))
}

pub(super) async fn run(store: &AccountStore, provider: &str, id: &str, manual: bool) -> Result<Value, String> {
    let Some(prepared) = prepare(store, provider, id, manual).await? else {
        return Ok(json!({ "skipped": true, "results": [] }));
    };
    finish(store, prepared).await
}

pub(super) async fn launch(store: AccountStore, provider: &str, id: &str) -> Result<Value, String> {
    let prepared = prepare(&store, provider, id, true).await?.ok_or("任务当前不可用")?;
    let started = json!({ "active": true, "at": logging::now_ms(), "manual": true, "results": [] });
    task_state::store_value(&key(provider, id), started.clone())?;
    crate::spawn_task(async move {
        if let Err(error) = finish(&store, prepared).await {
            logging::log_with_level("[PluginTask]", &error, "warn");
        }
    });
    Ok(json!({ "accepted": true, "provider": provider, "task": id, "operation": started }))
}

async fn finish(store: &AccountStore, prepared: Prepared) -> Result<Value, String> {
    let result = execute(store, &prepared).await;
    let mut summary = match &result {
        Ok(value) => value.clone(),
        Err(error) => json!({ "active": false, "at": logging::now_ms(), "error": error, "success": false }),
    };
    summary["manual"] = json!(prepared.manual);
    summary["skipped"] = json!(result.is_ok() && summary["accounts"].as_u64() == Some(0));
    let success = summary["success"].as_bool() == Some(true);
    let message = summary["error"].as_str().map(str::to_string)
        .unwrap_or_else(|| if summary["accounts"].as_u64() == Some(0) {
            "本轮没有发送任务，原有排程保持不变".to_string()
        } else { "本轮任务已结束，逐账号结果已记录".to_string() });
    if !prepared.manual && summary["accounts"].as_u64().is_some_and(|count| count > 0) {
        settings::remember_legacy(&prepared.task, (prepared.planned_at > 0).then_some(prepared.planned_at), &summary);
    } else if prepared.manual {
        settings::remember_legacy(&prepared.task, None, &summary);
    }
    prepared.guard.finish(success, message, Some(summary.clone()), 0, 60_000)?;
    result.map(|_| summary)
}

async fn invoke_task_run(
    adapter: &RpcAdapter,
    provider: &str,
    id: &str,
    account: &Value,
    account_id: &str,
    manual: bool,
    planned_at: i64,
) -> (bool, String, Value) {
    let result = {
        let lock = account_lock(provider, id, account_id);
        let _account_guard = lock.lock().await;
        adapter.host().call_coded(
            "tasks.run",
            json!({
                "provider": provider,
                "account": account_id,
                "task": id,
                "manual": manual,
                "scheduled_at": planned_at,
            }),
            Duration::from_secs(600),
        ).await
    };
    let (success, message, credit) = match result {
        Ok(value) if value["success"].is_boolean() => (
            value["success"] == true,
            value["message"].as_str().unwrap_or("任务已结束").chars().take(1000).collect::<String>(),
            value["report"]["credit"].as_f64().or_else(|| value["credit"].as_f64()),
        ),
        Ok(_) => (false, "插件未返回有效的任务结果".into(), None),
        Err(error) => (false, super::super::super::process::redact(&error.message), None),
    };
    let provider_label = if account_id.is_empty() {
        Some(crate::server::core::providers::label_of(provider))
    } else {
        None
    };
    let name = provider_label
        .as_deref()
        .or_else(|| account["displayName"].as_str().filter(|name| !name.is_empty()))
        .or_else(|| account["name"].as_str())
        .unwrap_or(account_id);
    let row = json!({
        "account": account_id,
        "accountId": account_id,
        "name": name,
        "success": success,
        "message": message,
        "credit": credit,
        "at": logging::now_ms(),
    });
    (success, message, row)
}

fn finish_account_guard(
    guard: task_state::RunGuard,
    task: &Definition,
    now_before: i64,
    next: i64,
    success: bool,
    message: String,
    row: Value,
) -> Result<(), String> {
    if task.interval_ms.is_some() {
        guard.finish(success, message, Some(row), 0, next)?;
    } else {
        let planned_next = now_before.saturating_add(next);
        guard.finish_scheduled(success, message, Some(row), planned_next, 60_000)?;
    }
    Ok(())
}

async fn execute(store: &AccountStore, prepared: &Prepared) -> Result<Value, String> {
    let started_at = logging::now_ms();
    let provider = &prepared.provider;
    let id = &prepared.task.id;
    let mut results = Vec::new();
    let mut skipped = 0;
    let backoff = if prepared.manual { ManualBackoff::Bypass } else { ManualBackoff::Respect };
    if prepared.provider_level {
        if !settings::readable() { return Err("任务配置暂不可读，请刷新状态；不会继续发送任务".into()); }
        let task = current(provider, &prepared.task);
        let now = logging::now_ms();
        let (due, next, current_plan) = interval(&task, now);
        if prepared.manual || (task.enabled && current_plan == prepared.planned_at && due) {
            let planned_at = prepared.planned_at;
            let key = account_key(provider, id, "");
            let previous = task_state::read(&key)?;
            if prepared.manual || !(planned_at > 0 && (previous.last_attempt_at >= planned_at || settings::legacy_fired(&task, planned_at))) {
                match task_state::claim(&key, next, prepared.manual, backoff, 1000)? {
                    Claim::Acquired(guard) => {
                        let (success, message, row) = invoke_task_run(
                            &prepared.adapter,
                            provider,
                            id,
                            &json!({}),
                            "",
                            prepared.manual,
                            planned_at,
                        ).await;
                        finish_account_guard(guard, &task, now, next, success, message, row.clone())?;
                        results.push(row);
                    }
                    Claim::Deferred(_) => { skipped += 1; }
                }
            } else {
                skipped += 1;
            }
        } else {
            skipped += 1;
        }
    } else {
        for account in &prepared.accounts {
            let Some(account_id) = account["id"].as_str() else { continue };
            if store.public_account_by_id(account_id).is_none_or(|account| account["provider"].as_str() != Some(provider.as_str())) {
                skipped += 1;
                continue;
            }
            if !settings::readable() { return Err("任务配置暂不可读，请刷新状态；不会继续发送任务".into()); }
            let task = current(provider, &prepared.task);
            if !prepared.manual && (!task.enabled || task.times != prepared.task.times || task.interval_ms != prepared.task.interval_ms) { break; }
            let now = logging::now_ms();
            let (due, next, current_plan) = interval(&task, now);
            if !prepared.manual && current_plan != prepared.planned_at { break; }
            let planned_at = prepared.planned_at;
            let account_key = account_key(provider, id, account_id);
            let previous = task_state::read(&account_key)?;
            // 已尝试的每日时段不会因失败、重启或切换界面再发送一次。
            if !prepared.manual && (!due || planned_at > 0 && (previous.last_attempt_at >= planned_at || settings::legacy_fired(&task, planned_at))) {
                skipped += 1;
                continue;
            }
            let guard = match task_state::claim(&account_key, next, prepared.manual, backoff, 1000)? {
                Claim::Acquired(guard) => guard,
                Claim::Deferred(_) => { skipped += 1; continue; }
            };
            if !prepared.manual && current(provider, &prepared.task) != task { drop(guard); break; }
            let (success, message, row) = invoke_task_run(
                &prepared.adapter,
                provider,
                id,
                account,
                account_id,
                prepared.manual,
                planned_at,
            ).await;
            finish_account_guard(guard, &task, now, next, success, message, row.clone())?;
            results.push(row);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    let failed = results.iter().filter(|row| row["success"] == false).count();
    let credit = (!results.is_empty()).then(|| results.iter().try_fold(0.0_f64, |sum, row| Some(sum + row["credit"].as_f64()?))).flatten();
    let error = results.iter().find(|row| row["success"] == false).map(|row| row["message"].clone());
    Ok(json!({ "active": false, "startedAt": started_at, "at": logging::now_ms(),
        "accounts": results.len(), "failed": failed, "skipped": skipped, "credit": credit, "error": error,
        "success": (!results.is_empty()).then_some(failed == 0), "actions": results, "results": results }))
}

struct PreparedAccount {
    provider: String,
    task: Definition,
    account: Value,
    account_id: String,
    adapter: RpcAdapter,
    guard: task_state::RunGuard,
    planned_at: i64,
    now_before: i64,
    next: i64,
}

async fn prepare_account(store: &AccountStore, provider: &str, id: &str, account_id: &str) -> Result<PreparedAccount, String> {
    if account_id.is_empty() {
        return Err("缺少账号标识".into());
    }
    let adapter = acquire_task_adapter(provider).await?;
    if !settings::readable() {
        return Err("任务配置暂不可读，请刷新状态；不会发送任务".into());
    }
    let task = current(provider, &definition(provider, id).ok_or("任务不存在")?);
    let account = store.maintenance_accounts_for_provider(provider)
        .into_iter()
        .find(|item| item["id"].as_str() == Some(account_id))
        .ok_or_else(|| {
            if store.public_account_by_id(account_id).is_some_and(|item| item["provider"].as_str() == Some(provider)) {
                "账号缺少可用凭证，无法执行任务".to_string()
            } else {
                "账号不存在或不属于当前提供商".to_string()
            }
        })?;
    let now_before = logging::now_ms();
    let (_, next, planned_at) = interval(&task, now_before);
    let key = account_key(provider, id, account_id);
    let guard = match task_state::claim(&key, next, true, ManualBackoff::Bypass, 1000)? {
        Claim::Acquired(guard) => guard,
        Claim::Deferred(state) => return Err(state.waiting_message_bypassing()),
    };
    Ok(PreparedAccount {
        provider: provider.into(),
        task,
        account,
        account_id: account_id.into(),
        adapter,
        guard,
        planned_at,
        now_before,
        next,
    })
}

fn sync_batch_after_account(store: &AccountStore, provider: &str, id: &str, account_id: &str, row: &Value) {
    // 先取完当前仍属于本家的账号集合，避免在任务状态数据库锁内回调 AccountStore 造成锁嵌套。
    let valid_ids: HashSet<String> = store.maintenance_accounts_for_provider(provider)
        .into_iter()
        .filter_map(|item| item["id"].as_str().map(str::to_string))
        .collect();
    let batch_key = key(provider, id);
    let prefix = format!("pluginTask:{provider}:{id}:");
    let row_success = row["success"] == true;
    let _ = task_state::mutate_if_ready(|states| {
        let first_remaining_error = states.iter()
            .filter_map(|(k, state)| {
                let acc = k.strip_prefix(&prefix)?;
                valid_ids.contains(acc).then_some(state.last_error.as_deref()).flatten()
            })
            .map(str::to_string)
            .next();
        let Some(batch) = states.get_mut(&batch_key) else {
            return false;
        };
        if batch.running() {
            return false;
        }
        let mut changed = false;
        if let Some(object) = batch.value.as_mut().and_then(Value::as_object_mut) {
            for field in ["actions", "results"] {
                if let Some(Value::Array(items)) = object.get_mut(field) {
                    for item in items.iter_mut() {
                        if item["account"].as_str().or_else(|| item["accountId"].as_str()) == Some(account_id) {
                            *item = row.clone();
                            changed = true;
                        }
                    }
                }
            }
            if let Some(rows) = object.get("results").and_then(Value::as_array).cloned() {
                let failed = rows.iter().filter(|item| item["success"] == false).count();
                let credit = (!rows.is_empty())
                    .then(|| rows.iter().try_fold(0.0_f64, |sum, item| Some(sum + item["credit"].as_f64()?)))
                    .flatten();
                object.insert("accounts".into(), json!(rows.len()));
                object.insert("failed".into(), json!(failed));
                object.insert("credit".into(), credit.map(Value::from).unwrap_or(Value::Null));
                object.insert("success".into(), (!rows.is_empty()).then_some(failed == 0).map(Value::from).unwrap_or(Value::Null));
            }
            if row_success {
                match &first_remaining_error {
                    Some(err) => {
                        object.insert("error".into(), json!(err));
                    }
                    None => {
                        object.remove("error");
                    }
                }
                changed = true;
            } else if let Some(err) = row.get("message").and_then(Value::as_str) {
                object.insert("error".into(), json!(err));
                changed = true;
            }
        }
        if row_success {
            match first_remaining_error {
                Some(err) => {
                    batch.last_error = Some(err);
                    changed = true;
                }
                None => {
                    if batch.last_error.is_some() || batch.retry_at != 0 || batch.failures != 0 {
                        batch.last_error = None;
                        batch.retry_at = 0;
                        batch.failures = 0;
                        changed = true;
                    }
                }
            }
        } else if let Some(err) = row.get("message").and_then(Value::as_str) {
            batch.last_error = Some(err.to_string());
            changed = true;
        }
        changed
    });
}

async fn finish_account(store: &AccountStore, prepared: PreparedAccount) -> Result<Value, String> {
    let (success, message, row) = invoke_task_run(
        &prepared.adapter,
        &prepared.provider,
        &prepared.task.id,
        &prepared.account,
        &prepared.account_id,
        true,
        prepared.planned_at,
    ).await;
    finish_account_guard(
        prepared.guard,
        &prepared.task,
        prepared.now_before,
        prepared.next,
        success,
        message.clone(),
        row.clone(),
    )?;
    sync_batch_after_account(store, &prepared.provider, &prepared.task.id, &prepared.account_id, &row);
    Ok(json!({
        "provider": prepared.provider,
        "task": prepared.task.id,
        "account": prepared.account_id,
        "success": success,
        "message": message,
        "result": row,
    }))
}

pub(super) async fn retry_account(store: &AccountStore, provider: &str, id: &str, account_id: &str) -> Result<Value, String> {
    let prepared = prepare_account(store, provider, id, account_id).await?;
    finish_account(store, prepared).await
}

pub(super) async fn launch_account(store: AccountStore, provider: &str, id: &str, account_id: &str) -> Result<Value, String> {
    let prepared = prepare_account(&store, provider, id, account_id).await?;
    crate::spawn_task(async move {
        if let Err(error) = finish_account(&store, prepared).await {
            logging::log_with_level("[PluginTask]", &error, "warn");
        }
    });
    Ok(json!({ "accepted": true, "provider": provider, "task": id, "account": account_id }))
}

/// 按单个账号直接派发一次 `tasks.run`（用于批量签到末尾的跟进动作，不修改定时任务自己的排程与退避状态）。
pub(super) async fn run_account(store: &AccountStore, provider: &str, id: &str, account_id: &str) -> Result<Value, String> {
    if account_id.is_empty() || store.public_account_by_id(account_id).is_none_or(|account| account["provider"].as_str() != Some(provider)) {
        return Err("账号不存在或不属于当前提供商".into());
    }
    if definition(provider, id).is_none() {
        return Err("任务不存在".into());
    }
    let key = account_key(provider, id, account_id);
    if task_state::read(&key).is_ok_and(|state| state.running()) {
        return Ok(json!({ "skipped": true, "success": true, "message": "连登任务正在执行中，本次跳过" }));
    }
    let lock = account_lock(provider, id, account_id);
    let _account_guard = lock.lock().await;
    if task_state::read(&key).is_ok_and(|state| state.running()) {
        return Ok(json!({ "skipped": true, "success": true, "message": "连登任务正在执行中，本次跳过" }));
    }
    let adapter = acquire_task_adapter(provider).await?;
    adapter.host().call_coded(
        "tasks.run",
        json!({ "provider": provider, "account": account_id, "task": id, "manual": false, "scheduled_at": 0 }),
        Duration::from_secs(600),
    ).await.map_err(|error| super::super::super::process::redact(&error.message))
}
