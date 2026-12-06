use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use serde_json::{json, Value};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::config::{self, QueryConfig};
use crate::server::core::account_store::AccountStore;
use crate::server::logging;

const RETAIN_SECONDS: u64 = 300;

pub(super) struct Job {
    pub id: String,
    pub request_id: String,
    pub account: Value,
    pub config: QueryConfig,
    pub cancel: CancellationToken,
    pub started_at: i64,
    pub timeout_seconds: u64,
    pub manual: bool,
    execution: Mutex<Option<i64>>,
    pub result: watch::Sender<Option<Value>>,
    _memory: crate::server::core::runtime_capacity::Allocation,
}

#[derive(Default)]
struct Registry {
    sequence: u64,
    jobs: HashMap<String, Arc<Job>>,
}

fn lock() -> MutexGuard<'static, Registry> {
    static STATE: OnceLock<Mutex<Registry>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Registry::default())).lock().unwrap_or_else(|error| error.into_inner())
}

impl Job {
    pub fn pending(&self) -> bool { self.result.borrow().is_none() }

    fn retained(&self, now: i64) -> bool {
        self.result.borrow().as_ref().is_none_or(|row|
            now.saturating_sub(row.get("finishedAt").and_then(Value::as_i64).unwrap_or(self.started_at)) < RETAIN_SECONDS as i64 * 1000)
    }

    pub fn state(&self) -> Value {
        let result = self.result.borrow();
        let execution = self.execution.lock().unwrap_or_else(|error| error.into_inner());
        let status = result.as_ref().and_then(|row| row.get("queryStatus")).and_then(Value::as_str)
            .unwrap_or(if execution.is_some() { "running" } else { "queued" });
        let deadline_at = execution.map(|started| started + self.timeout_seconds as i64 * 1000);
        json!({ "id": self.id, "requestId": self.request_id, "status": status,
            "manual": self.manual,
            "error": result.as_ref().and_then(|row| row.get("error")),
            "code": result.as_ref().and_then(|row| row.get("code")),
            "diagnostics": result.as_ref().and_then(|row| row.get("diagnostics")),
            "startedAt": self.started_at, "runningAt": *execution, "deadlineAt": deadline_at })
    }

    fn stop(&self, status: &str) {
        if !self.pending() { return; }
        self.cancel.cancel();
        self.result.send_replace(Some(json!({
            "id": self.id, "requestId": self.request_id, "queryStatus": status,
            "usage": Value::Null, "error": Value::Null, "at": logging::now_ms(), "finishedAt": logging::now_ms(),
        })));
        crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Usage);
    }
}

pub(super) fn begin(store: &AccountStore, id: &str, replace: bool, manual: bool) -> Option<(Arc<Job>, bool)> {
    let guard = store.guard();
    let _config_guard = config::lock();
    let record = store.record_by_id(&guard, id)?;
    let config = config::of(&record);
    let account = store.public_account(&record);
    if config.fingerprint.is_empty() || config.reading_key.is_empty() { return None; }
    let mut registry = lock();
    let now = logging::now_ms();
    registry.jobs.retain(|_, job| job.retained(now));
    if let Some(previous) = registry.jobs.get(id) {
        if previous.pending() && !replace && previous.config == config && (!manual || previous.manual) {
            return Some((previous.clone(), false));
        }
        previous.stop(if previous.config == config { "superseded" } else { "config_changed" });
    }
    let memory = crate::server::core::runtime_capacity::Allocation::new(
        crate::server::core::runtime_capacity::value_bytes(&account).saturating_add(4096)).ok()?;
    registry.sequence = registry.sequence.wrapping_add(1);
    let (result, _) = watch::channel(None);
    let timeout_seconds = crate::server::core::usage_records::query_timeout_of(record.get("usageQuery"));
    let job = Arc::new(Job { id: id.to_string(), request_id: format!("{now}-{}", registry.sequence),
        account, config, cancel: CancellationToken::new(), started_at: now, timeout_seconds, manual,
        execution: Mutex::new(None), result, _memory: memory });
    registry.jobs.insert(id.to_string(), job.clone());
    drop(registry);
    crate::server::core::usage_records::mark_attempt(id);
    crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Usage);
    Some((job, true))
}

pub(super) fn start_execution(job: &Arc<Job>) -> Option<tokio::time::Instant> {
    let registry = lock();
    if job.cancel.is_cancelled() || !registry.jobs.get(&job.id).is_some_and(|current| Arc::ptr_eq(current, job)) { return None; }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(job.timeout_seconds);
    *job.execution.lock().unwrap_or_else(|error| error.into_inner()) = Some(logging::now_ms());
    drop(registry);
    crate::server::core::usage_records::mark_attempt(&job.id);
    crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Usage);
    Some(deadline)
}

pub(super) fn finish(job: &Arc<Job>, action: impl FnOnce() -> Option<Value>) -> bool {
    let registry = lock();
    if job.cancel.is_cancelled() || !registry.jobs.get(&job.id).is_some_and(|current| Arc::ptr_eq(current, job)) { return false; }
    let Some(mut row) = action() else { job.stop("config_changed"); return false; };
    row["requestId"] = json!(job.request_id);
    row["queryStatus"] = json!(if row.get("code").and_then(Value::as_str)
        .is_some_and(|code| matches!(code, "usage_timeout" | "usage_queue_timeout")) {
        "timeout"
    } else if row.get("error").and_then(Value::as_str).is_some() { "failed" } else { "success" });
    row["finishedAt"] = json!(logging::now_ms());
    job.result.send_replace(Some(row));
    crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Usage);
    true
}

pub fn cancel(id: &str, request_id: &str) -> bool {
    let registry = lock();
    let Some(job) = registry.jobs.get(id).filter(|job| job.request_id == request_id) else { return false; };
    let pending = job.pending();
    job.stop("cancelled");
    pending
}

pub(crate) fn invalidate_changed(id: &str, fingerprint: &str) {
    if let Some(job) = lock().jobs.get(id) {
        if job.config.fingerprint != fingerprint { job.stop("config_changed"); }
    }
}

pub fn invalidate_account(id: &str) {
    if let Some(job) = lock().jobs.get(id) { job.stop("config_changed"); }
}

pub(super) fn reconcile_one(store: &AccountStore, job: &Arc<Job>) {
    let guard = store.guard();
    let _config_guard = config::lock();
    let current = store.record_by_id(&guard, &job.id).map(|record| config::of(&record));
    if current.as_ref() != Some(&job.config) {
        let registry = lock();
        if registry.jobs.get(&job.id).is_some_and(|current| Arc::ptr_eq(current, job)) { job.stop("config_changed"); }
    }
}

pub(super) fn reconcile(store: &AccountStore) {
    let jobs: Vec<_> = lock().jobs.values().filter(|job| job.pending()).cloned().collect();
    for job in jobs { reconcile_one(store, &job); }
}

pub fn states(store: &AccountStore) -> Vec<Value> {
    reconcile(store);
    let mut registry = lock();
    let now = logging::now_ms();
    registry.jobs.retain(|_, job| job.retained(now));
    registry.jobs.values().map(|job| job.state()).collect()
}

pub(super) async fn wait(job: Arc<Job>) -> Value {
    let mut result = job.result.subscribe();
    loop {
        if let Some(row) = result.borrow().clone() { return row; }
        if result.changed().await.is_err() {
            return json!({ "id": job.id, "requestId": job.request_id, "queryStatus": "cancelled" });
        }
    }
}
