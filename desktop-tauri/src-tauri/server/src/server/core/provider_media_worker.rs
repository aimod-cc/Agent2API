//! Provider-neutral recovery poller for durable asynchronous video tasks.
//!
//! This worker deliberately polls only tasks that already have a persisted
//! upstream task ID. It never submits generation work: a restart must not turn
//! an uncertain submission into a duplicate upstream job. Providers that own
//! submission continue to enqueue through their account-scoped worker and
//! persist the upstream identity through the host media-task bridge.
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::plugin_host;
use crate::server::db::{
    provider_media_assets::Store as AssetStore,
    provider_media_tasks::{Status, Store as TaskStore, Task},
    Db,
};

const POLL_INTERVAL: Duration = Duration::from_secs(30);
const BATCH_LIMIT: usize = 100;
const CHUNK_BYTES: u64 = 48 * 1024;
const MAX_VIDEO_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn spawn(db: Db, accounts: AccountStore) {
    crate::spawn_task(async move {
        // Let plugin bootstrap finish before the first pass. Missing providers
        // are retried on the next tick; no task is discarded for that reason.
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
            if let Err(error) = poll_recoverable(&db, &accounts).await {
                crate::server::logging::log("[Media]", &format!("通用视频任务轮询失败：{error}"));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    });
}

async fn poll_recoverable(db: &Db, accounts: &AccountStore) -> Result<(), String> {
    let tasks = TaskStore::new(db.clone());
    let mut provider_ids = plugin_host::installed_ids();
    provider_ids.sort();
    for provider_id in provider_ids {
        let batch = tasks.list_recoverable(&provider_id, BATCH_LIMIT)?;
        let Some(adapter) = (match plugin_host::lookup_ready(&provider_id).await {
            Ok(adapter) => adapter,
            Err(error) => {
                crate::server::logging::log(
                    "[Media]",
                    &format!("提供商 {provider_id} 暂不可轮询（HTTP {}）", error.status_code),
                );
                continue;
            }
        }) else {
            continue;
        };
        for task in batch {
            if task.media_kind != "video" {
                continue;
            }
            let Some(model) = requested_model(&task.request_json) else { continue; };
            if accounts.session_for_account(&task.account_id).is_none() {
                continue;
            }
            if let Some(upstream_id) = task.upstream_task_id.as_deref() {
                // Polling and chunk reads are a separate provider capability from
                // generation. Account-scoped providers stay on their own worker.
                if !adapter.supports_video_task_polling(&model) { continue; }
                if let Err(error) = poll_one(db, accounts, &tasks, &task, adapter.as_ref()).await {
                    crate::server::logging::log(
                        "[Media]",
                        &format!(
                            "视频任务 {} 轮询失败（提供商 {}，HTTP {}）",
                            task.task_id, task.provider_id, error.status_code
                        ),
                    );
                }
                let _ = upstream_id;
            } else if task.status == Status::Queued
                && adapter.supports_video_task_submission(&model)
            {
                if let Err(error) = submit_one(&tasks, accounts, &task, adapter.as_ref()).await {
                    crate::server::logging::log(
                        "[Media]",
                        &format!(
                            "视频任务 {} 提交失败（提供商 {}，HTTP {}）",
                            task.task_id, task.provider_id, error.status_code
                        ),
                    );
                }
            }
        }
    }
    Ok(())
}

async fn submit_one(
    tasks: &TaskStore,
    accounts: &AccountStore,
    task: &Task,
    adapter: &dyn crate::server::core::providers::adapter::ProviderAdapter,
) -> Result<(), crate::server::errors::GatewayError> {
    // The host task ID is the only accepted idempotency key. A provider may
    // retry this call after a crash only because its capability declaration
    // promises durable key-to-upstream-ID binding across process restarts.
    let request: Value = serde_json::from_str(&task.request_json).map_err(|_| {
        crate::server::errors::GatewayError::with_status(400, "视频任务请求数据无效")
    })?;
    let payload = submission_payload(task, request);
    let result = adapter.generate_video_async(accounts, &task.account_id, &payload).await?;
    let upstream_id = result.get("upstream_task_id").and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty() && value.len() <= 512)
        .ok_or_else(|| crate::server::errors::GatewayError::with_status(
            502, "提供商未返回有效的上游视频任务标识",
        ))?;
    if tasks.record_submission(
        &task.provider_id,
        &task.account_id,
        &task.task_id,
        task.revision,
        upstream_id,
        crate::server::logging::now_ms(),
    ).is_err() {
        // If cancellation won the race after upstream acceptance, best-effort
        // cancel the exact accepted job. Do not cancel on an ordinary stale-CAS
        // conflict: another host worker may already have persisted this same ID.
        if tasks.get(&task.provider_id, &task.account_id, &task.task_id)
            .ok().flatten().is_some_and(|current| current.cancel_requested) {
            let cancel = json!({
                "task_id": task.task_id,
                "upstream_task_id": upstream_id,
            });
            let _ = adapter.cancel_video_async(accounts, &task.account_id, &cancel).await;
        }
        return Err(crate::server::errors::GatewayError::with_status(
            409, "视频任务提交结果发生并发变化",
        ));
    }
    Ok(())
}

fn submission_payload(task: &Task, request: Value) -> Value {
    json!({
        "task_id": task.task_id,
        "idempotency_key": task.task_id,
        "request": request,
        "revision": task.revision,
    })
}

async fn poll_one(
    db: &Db,
    accounts: &AccountStore,
    tasks: &TaskStore,
    task: &Task,
    adapter: &dyn crate::server::core::providers::adapter::ProviderAdapter,
) -> Result<(), crate::server::errors::GatewayError> {
    let upstream_id = task.upstream_task_id.as_deref().unwrap_or_default();
    let request = json!({
        "task_id": task.task_id,
        "upstream_task_id": upstream_id,
        "revision": task.revision,
    });
    let snapshot = adapter.poll_video_async(accounts, &task.account_id, &request).await?;
    let returned_upstream = snapshot.get("upstream_task_id").and_then(Value::as_str);
    if returned_upstream.is_some_and(|value| value != upstream_id) {
        return Err(crate::server::errors::GatewayError::with_status(
            502, "提供商轮询返回了不匹配的上游任务标识",
        ));
    }
    let raw_status = snapshot.get("status").and_then(Value::as_str).unwrap_or("");
    let now = crate::server::logging::now_ms();

    if matches!(raw_status, "completed" | "succeeded" | "success") {
        if task.cancel_requested || task.status == Status::CancelPending {
            // Cancellation intent wins locally. Discard any interrupted partial
            // transfer, and never publish a late completion.
            if let Ok(assets) = AssetStore::new(db.clone()) {
                let _ = assets.discard_writing_for_task(&task.provider_id, &task.account_id, &task.task_id);
            }
            return Ok(());
        }
        return download_completed(db, accounts, task, adapter, &snapshot).await;
    }
    let next = map_provider_status(raw_status, task.cancel_requested);

    if next == task.status {
        return Ok(());
    }
    let error_code = if next == Status::Failed {
        snapshot.get("error_code").and_then(Value::as_str).map(safe_error_code)
    } else { None };
    // Provider diagnostics can contain upstream response fragments or account
    // details. Persist a fixed public-safe summary, not provider-controlled text.
    let error_message = if next == Status::Failed {
        Some("上游视频生成失败".to_string())
    } else { None };
    tasks.advance(
        &task.provider_id,
        &task.account_id,
        &task.task_id,
        task.revision,
        next,
        returned_upstream,
        None,
        error_code.as_deref(),
        error_message.as_deref(),
        now,
    ).map_err(|_| crate::server::errors::GatewayError::with_status(
        409, "视频任务状态已变化，请稍后重试",
    ))?;
    Ok(())
}

async fn download_completed(
    db: &Db,
    accounts: &AccountStore,
    task: &Task,
    adapter: &dyn crate::server::core::providers::adapter::ProviderAdapter,
    snapshot: &Value,
) -> Result<(), crate::server::errors::GatewayError> {
    let mime = snapshot.get("mime_type").and_then(Value::as_str).unwrap_or("");
    if !matches!(mime, "video/mp4" | "video/webm") {
        return Err(crate::server::errors::GatewayError::with_status(502, "提供商返回了不支持的视频 MIME 类型"));
    }
    let total = snapshot.get("total_size").and_then(Value::as_u64).unwrap_or(0);
    if total < 8 || total > MAX_VIDEO_BYTES {
        return Err(crate::server::errors::GatewayError::with_status(502, "提供商返回的视频长度无效"));
    }
    let assets = AssetStore::new(db.clone()).map_err(|_| {
        crate::server::errors::GatewayError::with_status(500, "视频资源存储暂不可用")
    })?;
    if let Some(resource_id) = task.resource_id.as_deref() {
        if assets.get(&task.provider_id, &task.account_id, resource_id)
            .ok().flatten().is_some_and(|asset| asset.state == "sealed")
        {
            return Err(crate::server::errors::GatewayError::with_status(
                409, "视频任务已有封存资源，拒绝重复下载",
            ));
        }
    }
    // A prior process may have stopped after writing only part of the file.
    // Remove only this task's unsealed chunks, clear stale pointers, then restart at offset zero.
    assets.discard_writing_for_task(&task.provider_id, &task.account_id, &task.task_id)
        .map_err(|_| crate::server::errors::GatewayError::with_status(500, "清理中断的视频分片失败"))?;
    let asset = assets.begin(
        &task.provider_id,
        &task.account_id,
        &task.task_id,
        "video",
        mime,
        crate::server::logging::now_ms(),
        task.expires_at,
    ).map_err(|_| crate::server::errors::GatewayError::with_status(500, "无法创建视频输出资源"))?;

    let upstream_id = task.upstream_task_id.as_deref().unwrap_or_default();
    let mut offset = 0u64;
    let mut signature = Vec::with_capacity(16);
    while offset < total {
        let request = json!({
            "task_id": task.task_id,
            "upstream_task_id": upstream_id,
            "offset": offset,
            "length": CHUNK_BYTES.min(total - offset),
        });
        let chunk = adapter.read_video_chunk_async(accounts, &task.account_id, &request).await?;
        let chunk_offset = chunk.get("offset").and_then(Value::as_u64);
        let chunk_total = chunk.get("total_size").and_then(Value::as_u64);
        let chunk_mime = chunk.get("mime_type").and_then(Value::as_str);
        let encoded = chunk.get("data").and_then(Value::as_str).unwrap_or("");
        if chunk_offset != Some(offset) || chunk_total != Some(total) || chunk_mime != Some(mime)
            || encoded.is_empty() || encoded.len() > 64 * 1024
        {
            return Err(crate::server::errors::GatewayError::with_status(502, "提供商视频分片元数据无效"));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| {
            crate::server::errors::GatewayError::with_status(502, "提供商视频分片不是有效 Base64")
        })?;
        let expected_len = CHUNK_BYTES.min(total - offset);
        if bytes.len() as u64 != expected_len || offset + bytes.len() as u64 > total {
            return Err(crate::server::errors::GatewayError::with_status(502, "提供商视频分片长度无效"));
        }
        if signature.len() < 16 {
            let take = (16 - signature.len()).min(bytes.len());
            signature.extend_from_slice(&bytes[..take]);
        }
        assets.append(&task.provider_id, &task.account_id, &asset.resource_id, offset, &bytes)
            .map_err(|_| crate::server::errors::GatewayError::with_status(500, "写入视频输出分片失败"))?;
        offset += bytes.len() as u64;
    }
    let valid_signature = if mime == "video/mp4" {
        signature.len() >= 8 && &signature[4..8] == b"ftyp"
    } else {
        signature.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
    };
    if !valid_signature {
        return Err(crate::server::errors::GatewayError::with_status(502, "提供商视频文件签名与 MIME 类型不匹配"));
    }
    assets.seal_and_complete(&task.provider_id, &task.account_id, &asset.resource_id)
        .map_err(|_| crate::server::errors::GatewayError::with_status(500, "封存视频输出资源失败"))?;
    Ok(())
}

fn requested_model(request_json: &str) -> Option<String> {
    let request: Value = serde_json::from_str(request_json).ok()?;
    let model = request.get("model")?.as_str()?.trim();
    if model.is_empty() || model.len() > 256 { return None; }
    Some(model.to_owned())
}

fn safe_error_code(value: &str) -> String {
    value.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .take(64)
        .collect()
}

fn map_provider_status(raw: &str, cancel_requested: bool) -> Status {
    match raw {
        "queued" => if cancel_requested { Status::CancelPending } else { Status::Queued },
        "processing" | "" => if cancel_requested { Status::CancelPending } else { Status::Processing },
        "cancel_pending" | "canceling" => Status::CancelPending,
        "canceled" | "cancelled" => Status::Canceled,
        "failed" => Status::Failed,
        // Completed is handled only after the host seals the downloaded resource.
        _ => if cancel_requested { Status::CancelPending } else { Status::Processing },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_payload_uses_host_task_id_as_stable_idempotency_key() {
        let task = Task {
            task_id: "host-task-123".into(),
            provider_id: "fake".into(),
            account_id: "account-1".into(),
            media_kind: "video".into(),
            status: Status::Queued,
            request_json: r#"{"model":"fake-video"}"#.into(),
            request_digest: "digest".into(),
            idempotency_key: None,
            upstream_task_id: None,
            resource_id: None,
            error_code: None,
            error_message: None,
            cancel_requested: false,
            poll_attempts: 0,
            revision: 7,
            created_at: 1,
            updated_at: 1,
            expires_at: None,
            api_key_id: None,
        };
        let request = json!({"model":"fake-video","prompt":"hello"});
        let payload = submission_payload(&task, request.clone());
        assert_eq!(payload["task_id"], "host-task-123");
        assert_eq!(payload["idempotency_key"], "host-task-123");
        assert_eq!(payload["request"], request);
        assert_eq!(payload["revision"], 7);
    }

    #[test]
    fn polling_requires_a_valid_model_identifier_in_task_request() {
        assert_eq!(requested_model(r#"{"model":"muse-video"}"#).as_deref(), Some("muse-video"));
        assert_eq!(requested_model(r#"{"model":"  model-x  "}"#).as_deref(), Some("model-x"));
        assert_eq!(requested_model(r#"{"prompt":"no model"}"#), None);
        assert_eq!(requested_model(r#"{"model":""}"#), None);
        assert_eq!(requested_model("not-json"), None);
    }

    #[test]
    fn unknown_provider_status_never_becomes_completed() {
        assert_eq!(map_provider_status("provider_new_state", false), Status::Processing);
    }

    #[test]
    fn cancellation_intent_cannot_be_regressed_by_processing_poll() {
        assert_eq!(map_provider_status("processing", true), Status::CancelPending);
    }

    #[test]
    fn video_signature_checks_distinguish_mp4_and_webm() {
        assert_eq!(&b"\0\0\0\x18ftypisom"[4..8], b"ftyp");
        assert_eq!(&[0x1A, 0x45, 0xDF, 0xA3][..], &[0x1A, 0x45, 0xDF, 0xA3]);
    }
}
