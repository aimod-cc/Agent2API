//! Fake Provider acceptance suite for the generic video task lifecycle.
//!
//! These tests drive the *same* worker functions used in production with two
//! different fake `ProviderAdapter` implementations. No Muse code, browser or
//! real network is involved. The public HTTP gate stays closed regardless.

#![cfg(test)]

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde_json::{json, Value};

use super::provider_media_worker as worker;
use super::providers::adapter::{
    ChatRequestPlan, ModelRefreshOutcome, ProviderAdapter, UpstreamErrorClass,
};
use super::providers::ProviderKind;
use super::video_task_contract as contract;
use crate::server::core::account_store::AccountStore;
use crate::server::db::provider_media_tasks::{
    Create, Status as TaskStatus, Store as TaskStore,
};
use crate::server::db::test_temp::TempDb;
use crate::server::errors::GatewayError;

const FAKE_VIDEO: &[u8] = b"\0\0\0\x18ftypisom-fake-provider-video";

fn fake_error(status: i32, code: &str) -> GatewayError {
    let mut error = GatewayError::with_status(status, "fake provider error");
    error.code = Some(code.to_owned());
    error
}

#[derive(Clone)]
struct FakeBehavior {
    status: &'static str,
    error: Option<(i32, &'static str)>,
    submitted: Vec<String>,
    polls: usize,
    cancels: usize,
}

#[derive(Clone)]
struct FakeVideoAdapter {
    provider_id: &'static str,
    model: &'static str,
    capabilities: contract::VideoCapabilities,
    behavior: Arc<Mutex<FakeBehavior>>,
}

impl FakeVideoAdapter {
    fn new(
        provider_id: &'static str,
        model: &'static str,
        capabilities: contract::VideoCapabilities,
    ) -> Self {
        Self {
            provider_id,
            model,
            capabilities,
            behavior: Arc::new(Mutex::new(FakeBehavior {
                status: "processing",
                error: None,
                submitted: Vec::new(),
                polls: 0,
                cancels: 0,
            })),
        }
    }

    fn set_status(&self, status: &'static str) {
        self.behavior.lock().unwrap().status = status;
    }

    fn set_error(&self, status: i32, code: &'static str) {
        self.behavior.lock().unwrap().error = Some((status, code));
    }

    fn clear_error(&self) {
        self.behavior.lock().unwrap().error = None;
    }

    fn snapshot_counts(&self) -> (usize, usize, Vec<String>) {
        let behavior = self.behavior.lock().unwrap();
        (behavior.polls, behavior.cancels, behavior.submitted.clone())
    }

}

impl ProviderAdapter for FakeVideoAdapter {
    fn kind(&self) -> ProviderKind {
        // Placeholder only: fake providers are identified by provider_id().
        ProviderKind::ClaudeSubscription
    }

    fn provider_id(&self) -> &'static str {
        self.provider_id
    }

    fn list_models(&self) -> Vec<Value> {
        let capabilities = self.capabilities;
        vec![json!({
            "id": self.model,
            "supports_video_generation": capabilities.generation,
            "supports_video_task_submission": capabilities.submission,
            "supports_video_task_polling": capabilities.polling,
            "supports_video_task_cancel": capabilities.cancellation,
        })]
    }

    // Video acceptance never drives chat, token refresh or model-directory
    // refresh. These required trait methods fail loudly if that ever changes.
    fn build_chat_request(
        &self,
        _: &Value,
        _: &Value,
        _: &axum::http::HeaderMap,
    ) -> Result<ChatRequestPlan, GatewayError> {
        panic!("视频 fake 测试不应构造聊天请求")
    }

    fn ensure_access_token<'a>(
        &'a self,
        _: &'a AccountStore,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, GatewayError>> + Send + 'a>> {
        Box::pin(async { panic!("视频 fake 测试不应读取真实凭证") })
    }

    fn refresh_models<'a>(
        &'a self,
        _: &'a AccountStore,
        _: &'a str,
        _: bool,
    ) -> Pin<Box<dyn Future<Output = ModelRefreshOutcome> + Send + 'a>> {
        Box::pin(async { panic!("视频 fake 测试不应拉取远程模型目录") })
    }

    fn classify_error(&self, status: u16, _error_body: &Value) -> UpstreamErrorClass {
        UpstreamErrorClass::Fatal {
            status,
            message: "fake provider error".to_owned(),
            upstream_code: None,
        }
    }

    fn generate_video_async<'a>(
        &'a self,
        _store: &'a AccountStore,
        _account_id: &'a str,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            self.capabilities.require_submission().map_err(|error| {
                fake_error(error.class.http_status(), &error.code)
            })?;
            if let Some((status, code)) = self.behavior.lock().unwrap().error {
                return Err(fake_error(status, code));
            }
            let task_id = payload.get("task_id").and_then(Value::as_str).unwrap_or("");
            let idempotency = payload.get("idempotency_key").and_then(Value::as_str).unwrap_or("");
            if task_id.is_empty() || idempotency != task_id {
                return Err(GatewayError::with_status(400, "invalid_fake_idempotency"));
            }
            let mut behavior = self.behavior.lock().unwrap();
            // Durable fake binding: a repeated create key returns the same ID.
            let upstream = if let Some(existing) = behavior.submitted.iter().find(|id| id.ends_with(task_id)) {
                (*existing).clone()
            } else {
                let id = format!("{}-upstream-{}", self.provider_id, behavior.submitted.len() + 1);
                behavior.submitted.push(format!("{id}:{task_id}"));
                id
            };
            Ok(json!({"upstream_task_id": upstream}))
        })
    }

    fn poll_video_async<'a>(
        &'a self,
        _store: &'a AccountStore,
        _account_id: &'a str,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            self.capabilities.require_polling().map_err(|error| {
                fake_error(error.class.http_status(), &error.code)
            })?;
            let mut behavior = self.behavior.lock().unwrap();
            behavior.polls += 1;
            if let Some((status, code)) = behavior.error {
                return Err(fake_error(status, code));
            }
            let status = behavior.status;
            let upstream = payload.get("upstream_task_id").and_then(Value::as_str).unwrap_or("").to_owned();
            if status == "completed" {
                Ok(json!({
                    "status": status,
                    "upstream_task_id": upstream,
                    "mime_type": "video/mp4",
                    "total_size": FAKE_VIDEO.len(),
                }))
            } else {
                Ok(json!({"status": status, "upstream_task_id": upstream}))
            }
        })
    }

    fn cancel_video_async<'a>(
        &'a self,
        _store: &'a AccountStore,
        _account_id: &'a str,
        _payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            self.capabilities.require_cancellation().map_err(|error| {
                fake_error(error.class.http_status(), &error.code)
            })?;
            self.behavior.lock().unwrap().cancels += 1;
            Ok(json!({"cancel_recorded": true}))
        })
    }

    fn read_video_chunk_async<'a>(
        &'a self,
        _store: &'a AccountStore,
        _account_id: &'a str,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
        Box::pin(async move {
            let offset = payload.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let bytes = FAKE_VIDEO.get(offset..).unwrap_or(&[]);
            Ok(json!({
                "offset": offset,
                "total_size": FAKE_VIDEO.len(),
                "mime_type": "video/mp4",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            }))
        })
    }
}

fn all_capabilities() -> contract::VideoCapabilities {
    contract::VideoCapabilities {
        generation: true,
        submission: true,
        polling: true,
        cancellation: true,
    }
}

fn create_input(
    task_id: &str,
    provider_id: &str,
    model: &str,
    now: i64,
) -> Create {
    Create {
        task_id: task_id.to_owned(),
        provider_id: provider_id.to_owned(),
        account_id: "fake-account".to_owned(),
        media_kind: "video".to_owned(),
        request_json: json!({"model": model, "prompt": "deterministic"}).to_string(),
        request_digest: format!("digest-{task_id}"),
        idempotency_key: Some(format!("idem-{task_id}")),
        api_key_id: Some("key:fake".to_owned()),
        now,
        expires_at: None,
    }
}

fn create_task(
    tasks: &TaskStore,
    task_id: &str,
    provider_id: &str,
    model: &str,
    now: i64,
) -> crate::server::db::provider_media_tasks::Task {
    tasks.create(create_input(task_id, provider_id, model, now))
        .expect("fake task should be created")
}

#[tokio::test]
async fn two_fake_providers_submit_and_poll_through_the_generic_contract() {
    let (db, _guard) = TempDb::open("fake-video-two-providers");
    let tasks = TaskStore::new(db.clone());
    let accounts = AccountStore::with_db(None);
    let alpha = FakeVideoAdapter::new("fake-alpha", "alpha-video", all_capabilities());
    let beta = FakeVideoAdapter::new("fake-beta", "beta-video", all_capabilities());

    for (task_id, provider, adapter, model) in [
        ("task-alpha", "fake-alpha", &alpha, "alpha-video"),
        ("task-beta", "fake-beta", &beta, "beta-video"),
    ] {
        let task = create_task(&tasks, task_id, provider, model, 100);
        worker::submit_one(&tasks, &accounts, &task, adapter).await.unwrap();
        let submitted = tasks.get(provider, "fake-account", task_id).unwrap().unwrap();
        assert_eq!(submitted.status, TaskStatus::Processing);
        let upstream = submitted.upstream_task_id.clone().unwrap();
        assert!(upstream.starts_with(provider));

        worker::poll_one(&db, &accounts, &tasks, &submitted, adapter).await.unwrap();
        let polled = tasks.get(provider, "fake-account", task_id).unwrap().unwrap();
        assert_eq!(polled.status, TaskStatus::Processing);
        assert_eq!(polled.upstream_task_id.as_deref(), Some(upstream.as_str()));

        adapter.set_status("completed");
        worker::poll_one(&db, &accounts, &tasks, &polled, adapter).await.unwrap();
        let completed = tasks.get(provider, "fake-account", task_id).unwrap().unwrap();
        assert_eq!(completed.status, TaskStatus::Completed);
        let resource_id = completed.resource_id.unwrap();
        let asset = crate::server::db::provider_media_assets::Store::new(db.clone())
            .unwrap().get(provider, "fake-account", &resource_id).unwrap().unwrap();
        assert_eq!(asset.state, "sealed");
    }
    assert_eq!(alpha.snapshot_counts().0, 2);
    assert_eq!(beta.snapshot_counts().0, 2);
    assert!(alpha.snapshot_counts().2.iter().all(|id| id.contains("task-alpha")));
    assert!(beta.snapshot_counts().2.iter().all(|id| id.contains("task-beta")));
}

#[test]
fn provider_without_async_submission_capability_is_rejected_before_dispatch() {
    let adapter = FakeVideoAdapter::new(
        "fake-generation-only",
        "generation-only-video",
        contract::VideoCapabilities { generation: true, ..Default::default() },
    );
    assert!(adapter.supports_video_generation("generation-only-video"));
    assert!(!adapter.supports_video_task_submission("generation-only-video"));
    assert!(!adapter.supports_video_task_polling("generation-only-video"));
    assert!(!adapter.supports_video_task_cancel("generation-only-video"));
    let error = contract::VideoCapabilities::from_model_metadata(&adapter.list_models()[0])
        .require_submission().unwrap_err();
    assert_eq!(error.class, contract::VideoTaskErrorClass::Capability);
    assert_eq!(contract::test_support::provider_for_model("generation-only-video"), None);
}

#[tokio::test]
async fn upstream_id_is_bound_once_and_idempotent_replay_keeps_it() {
    let (db, _guard) = TempDb::open("fake-video-idempotency");
    let tasks = TaskStore::new(db.clone());
    let accounts = AccountStore::with_db(None);
    let adapter = FakeVideoAdapter::new("fake-alpha", "alpha-video", all_capabilities());
    let task = create_task(&tasks, "task-idem", "fake-alpha", "alpha-video", 100);
    worker::submit_one(&tasks, &accounts, &task, &adapter).await.unwrap();

    // The replay uses the same durable key/digest and returns the original task.
    let mut replay_input = create_input("task-idem-replay", "fake-alpha", "alpha-video", 101);
    replay_input.idempotency_key = task.idempotency_key.clone();
    replay_input.request_digest = task.request_digest.clone();
    let replay = tasks.create(replay_input).unwrap();
    assert_eq!(replay.task_id, task.task_id);
    let bound = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    let upstream = bound.upstream_task_id.unwrap();
    assert_eq!(
        tasks.record_submission("fake-alpha", "fake-account", &task.task_id,
            bound.revision, &upstream, 110).unwrap().upstream_task_id.as_deref(),
        Some(upstream.as_str()),
    );
    assert!(tasks.record_submission("fake-alpha", "fake-account", &task.task_id,
        bound.revision, "different-upstream", 111).is_err());
    worker::submit_one(&tasks, &accounts, &task, &adapter).await.unwrap_err();
    assert_eq!(adapter.snapshot_counts().2.len(), 1, "fake provider must see exactly one create");
}

#[tokio::test]
async fn retryable_submit_error_releases_claim_and_permanent_error_fails() {
    let (db, _guard) = TempDb::open("fake-video-submit-errors");
    let tasks = TaskStore::new(db.clone());
    let accounts = AccountStore::with_db(None);
    let adapter = FakeVideoAdapter::new("fake-alpha", "alpha-video", all_capabilities());
    let task = create_task(&tasks, "task-error", "fake-alpha", "alpha-video", 100);

    adapter.set_error(503, "upstream timeout!!");
    worker::submit_one(&tasks, &accounts, &task, &adapter).await.unwrap_err();
    let released = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    assert_eq!(released.status, TaskStatus::Queued);
    assert!(released.upstream_task_id.is_none());

    adapter.set_error(400, "bad prompt / secret=1");
    worker::submit_one(&tasks, &accounts, &released, &adapter).await.unwrap_err();
    let failed = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("badpromptsecret1"));
    assert!(!failed.error_message.unwrap().contains("secret"));
}

#[tokio::test]
async fn cancellation_wins_race_with_late_completed_poll() {
    let (db, _guard) = TempDb::open("fake-video-cancel-race");
    let tasks = TaskStore::new(db.clone());
    let accounts = AccountStore::with_db(None);
    let adapter = FakeVideoAdapter::new("fake-alpha", "alpha-video", all_capabilities());
    let task = create_task(&tasks, "task-cancel", "fake-alpha", "alpha-video", 100);
    worker::submit_one(&tasks, &accounts, &task, &adapter).await.unwrap();
    let submitted = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    let pending = tasks.request_cancel_by_api_key("key:fake", &task.task_id, 150).unwrap();
    assert_eq!(pending.status, TaskStatus::CancelPending);

    adapter.set_status("completed");
    worker::poll_one(&db, &accounts, &tasks, &submitted, &adapter).await.unwrap();
    let final_task = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    assert_eq!(final_task.status, TaskStatus::Canceled);
    assert!(final_task.resource_id.is_none());
}

#[tokio::test]
async fn restart_recovery_never_replays_an_unconfirmed_submission() {
    let (db, _guard) = TempDb::open("fake-video-restart");
    let tasks = TaskStore::new(db.clone());
    let accounts = AccountStore::with_db(None);
    let adapter = FakeVideoAdapter::new("fake-alpha", "alpha-video", all_capabilities());

    let unconfirmed = create_task(&tasks, "task-unconfirmed", "fake-alpha", "alpha-video", 100);
    tasks.mark_submitting("fake-alpha", "fake-account", &unconfirmed.task_id,
        unconfirmed.revision, 101).unwrap();
    assert_eq!(
        tasks.recover_interrupted("fake-alpha", 200, 100).unwrap(), (1, 0),
    );
    let failed = tasks.get("fake-alpha", "fake-account", &unconfirmed.task_id).unwrap().unwrap();
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("worker_interrupted"));
    assert_eq!(adapter.snapshot_counts().2.len(), 0, "no create replay after restart");

    let confirmed = create_task(&tasks, "task-confirmed", "fake-alpha", "alpha-video", 300);
    worker::submit_one(&tasks, &accounts, &confirmed, &adapter).await.unwrap();
    assert_eq!(tasks.recover_interrupted("fake-alpha", 400, 100).unwrap(), (0, 0));
    let recovered = tasks.list_recoverable("fake-alpha", 10).unwrap();
    assert_eq!(recovered.len(), 1);
    assert!(recovered[0].upstream_task_id.is_some());
}

#[tokio::test]
async fn poll_timeout_keeps_upstream_and_permanent_error_becomes_terminal() {
    let (db, _guard) = TempDb::open("fake-video-poll-errors");
    let tasks = TaskStore::new(db.clone());
    let accounts = AccountStore::with_db(None);
    let adapter = FakeVideoAdapter::new("fake-alpha", "alpha-video", all_capabilities());
    let task = create_task(&tasks, "task-poll-error", "fake-alpha", "alpha-video", 100);
    worker::submit_one(&tasks, &accounts, &task, &adapter).await.unwrap();
    let submitted = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();

    adapter.set_error(504, "gateway timeout");
    worker::poll_one(&db, &accounts, &tasks, &submitted, &adapter).await.unwrap_err();
    let retried = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    assert_eq!(retried.status, TaskStatus::Processing);
    assert_eq!(retried.error_code.as_deref(), Some("gatewaytimeout"));

    adapter.set_error(400, "invalid request");
    worker::poll_one(&db, &accounts, &tasks, &retried, &adapter).await.unwrap_err();
    let failed = tasks.get("fake-alpha", "fake-account", &task.task_id).unwrap().unwrap();
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(adapter.snapshot_counts().0, 2);
}
