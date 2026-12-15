//! Provider-neutral recovery poller for durable asynchronous video tasks.
//!
//! This worker submits only models that explicitly promise durable idempotent
//! create keyed by the host task ID, and polls only models with the separate
//! polling capability. Providers that own account-scoped workers remain outside
//! both generic paths unless they opt in to the matching contract.
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::{plugin_host, video_task_contract as contract};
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
            if task.status == Status::Submitting && task.upstream_task_id.is_none() {
                // The submit response was never durably recorded. Replaying create
                // could produce a second upstream job; startup recovery owns this task.
                continue;
            }
            if task.upstream_task_id.is_some() {
                // Polling and chunk reads are a separate provider capability from
                // generation. Account-scoped providers stay on their own worker.
                if contract::capabilities_for_model(adapter.as_ref(), &model)
                    .require_polling().is_err()
                {
                    continue;
                }
                if let Err(error) = poll_one(db, accounts, &tasks, &task, adapter.as_ref()).await {
                    crate::server::logging::log(
                        "[Media]",
                        &format!(
                            "视频任务 {} 轮询失败（提供商 {}，HTTP {}）",
                            task.task_id, task.provider_id, error.status_code
                        ),
                    );
                }
            } else if task.status == Status::Queued
                && contract::capabilities_for_model(adapter.as_ref(), &model)
                    .require_submission().is_ok()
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

pub(crate) async fn submit_one(
    tasks: &TaskStore,
    accounts: &AccountStore,
    task: &Task,
    adapter: &dyn crate::server::core::providers::adapter::ProviderAdapter,
) -> Result<(), crate::server::errors::GatewayError> {
    use crate::server::errors::GatewayError;

    // The host task ID is the only accepted idempotency key. A provider may
    // retry this call after a crash only because its capability declaration
    // promises durable key-to-upstream-ID binding across process restarts.
    let request: Value = serde_json::from_str(&task.request_json).map_err(|_| {
        GatewayError::with_status(400, "视频任务请求数据无效")
    })?;
    let claimed = tasks.mark_submitting(
        &task.provider_id, &task.account_id, &task.task_id,
        task.revision, crate::server::logging::now_ms(),
    ).map_err(|_| GatewayError::with_status(409, "视频任务提交声明发生并发变化"))?;
    let payload = submission_payload(&claimed, request);
    let result = match adapter.generate_video_async(accounts, &task.account_id, &payload).await {
        Ok(result) => result,
        Err(error) => return handle_submit_error(tasks, &claimed, error),
    };
    let upstream_id = contract::validated_upstream_task_id(result.get("upstream_task_id"))
        .ok_or_else(|| GatewayError::with_status(
            502, "提供商未返回有效的上游视频任务标识",
        ))?.to_owned();
    if tasks.record_submission(
        &task.provider_id,
        &task.account_id,
        &task.task_id,
        claimed.revision,
        &upstream_id,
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
        return Err(GatewayError::with_status(409, "视频任务提交结果发生并发变化"));
    }
    Ok(())
}

/// Provider errors during submit must not blindly leave a task in `submitting`:
/// retryable errors release the claim for a later bounded pass, permanent and
/// protocol errors become a sanitized terminal failure.
fn handle_submit_error(
    tasks: &TaskStore,
    task: &Task,
    error: crate::server::errors::GatewayError,
) -> Result<(), crate::server::errors::GatewayError> {
    let classified = contract::VideoTaskError::from_gateway_error(&error);
    let now = crate::server::logging::now_ms();
    if classified.retryable() {
        let _ = tasks.release_submission(
            &task.provider_id, &task.account_id, &task.task_id, task.revision, now,
        );
    } else {
        let _ = tasks.advance(
            &task.provider_id, &task.account_id, &task.task_id, task.revision,
            Status::Failed, None, None, Some(&classified.code),
            Some("视频任务提交被提供商拒绝"), now,
        );
    }
    Err(error)
}

fn submission_payload(task: &Task, request: Value) -> Value {
    json!({
        "task_id": task.task_id,
        "idempotency_key": task.task_id,
        "request": request,
        "revision": task.revision,
    })
}

pub(crate) async fn poll_one(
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
    let snapshot = match adapter.poll_video_async(accounts, &task.account_id, &request).await {
        Ok(snapshot) => snapshot,
        Err(error) => return handle_poll_error(tasks, task, error),
    };
    if !poll_response_matches_upstream_task_id(&snapshot, upstream_id) {
        return Err(crate::server::errors::GatewayError::with_status(
            502, "提供商轮询返回了无效或不匹配的上游任务标识",
        ));
    }
    let returned_upstream = snapshot.get("upstream_task_id").and_then(Value::as_str);
    let raw_status = validated_provider_status(snapshot.get("status"))
        .ok_or_else(|| crate::server::errors::GatewayError::with_status(
            502, "提供商轮询未返回有效的任务状态",
        ))?;
    let now = crate::server::logging::now_ms();

    if matches!(raw_status, "completed" | "succeeded" | "success") {
        // Re-read the authoritative row: the caller's snapshot may predate a
        // cancellation that arrived while this poll was in flight. Without
        // this refresh a late provider completion can publish output for a
        // task the host has already committed to cancel.
        let current = tasks.get(&task.provider_id, &task.account_id, &task.task_id)
            .ok().flatten().unwrap_or_else(|| task.clone());
        if current.cancel_requested || current.status == Status::CancelPending {
            // Cancellation intent wins locally even if the provider completed
            // before observing it. Persist a terminal canceled state so this
            // task cannot remain in cancel_pending and be polled forever.
            if let Ok(assets) = AssetStore::new(db.clone()) {
                let _ = assets.discard_writing_for_task(&task.provider_id, &task.account_id, &task.task_id);
            }
            tasks.advance(
                &task.provider_id,
                &task.account_id,
                &task.task_id,
                current.revision,
                Status::Canceled,
                None,
                None,
                Some("canceled"),
                Some("任务已请求取消；上游完成结果已丢弃"),
                now,
            ).map_err(|_| crate::server::errors::GatewayError::with_status(
                409, "取消中的视频任务状态已变化，请稍后重试",
            ))?;
            return Ok(());
        }
        return download_completed(db, accounts, &current, adapter, &snapshot).await;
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

/// A poll timeout/5xx is not a generation failure: record the bounded attempt
/// and let a later pass poll the same upstream ID. Deterministic rejections
/// and malformed replies are terminal and carry only a sanitized error code.
fn handle_poll_error(
    tasks: &TaskStore,
    task: &Task,
    error: crate::server::errors::GatewayError,
) -> Result<(), crate::server::errors::GatewayError> {
    let classified = contract::VideoTaskError::from_gateway_error(&error);
    let now = crate::server::logging::now_ms();
    let (next, message) = if classified.retryable() {
        (task.status.clone(), "提供商暂时不可用；保留上游任务并稍后重试")
    } else {
        (Status::Failed, "视频任务轮询失败")
    };
    let _ = tasks.advance(
        &task.provider_id, &task.account_id, &task.task_id, task.revision,
        next, None, None, Some(&classified.code), Some(message), now,
    );
    Err(error)
}

pub(crate) async fn download_completed(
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
        let bytes = decode_video_chunk(&chunk, offset, total, mime)?;
        if signature.len() < 16 {
            let take = (16 - signature.len()).min(bytes.len());
            signature.extend_from_slice(&bytes[..take]);
        }
        assets.append(&task.provider_id, &task.account_id, &asset.resource_id, offset, &bytes)
            .map_err(|_| crate::server::errors::GatewayError::with_status(500, "写入视频输出分片失败"))?;
        offset += bytes.len() as u64;
    }
    validate_video_signature(mime, &signature)?;
    assets.seal_and_complete(&task.provider_id, &task.account_id, &asset.resource_id)
        .map_err(|_| crate::server::errors::GatewayError::with_status(500, "封存视频输出资源失败"))?;
    Ok(())
}


/// Validate provider chunk metadata and bytes before any asset write. Keeping
/// this boundary pure makes malformed/truncated/out-of-order provider responses
/// directly testable without starting a browser or provider runtime.
fn decode_video_chunk(
    chunk: &Value,
    expected_offset: u64,
    expected_total: u64,
    expected_mime: &str,
) -> Result<Vec<u8>, crate::server::errors::GatewayError> {
    let invalid = || crate::server::errors::GatewayError::with_status(
        502, "提供商视频分片元数据无效",
    );
    let offset = chunk.get("offset").and_then(Value::as_u64);
    let total = chunk.get("total_size").and_then(Value::as_u64);
    let mime = chunk.get("mime_type").and_then(Value::as_str);
    let encoded = chunk.get("data").and_then(Value::as_str).unwrap_or("");
    if offset != Some(expected_offset) || total != Some(expected_total)
        || mime != Some(expected_mime) || encoded.is_empty() || encoded.len() > 64 * 1024
        || expected_offset >= expected_total
    {
        return Err(invalid());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| {
        crate::server::errors::GatewayError::with_status(502, "提供商视频分片不是有效 Base64")
    })?;
    let expected_len = CHUNK_BYTES.min(expected_total - expected_offset);
    if bytes.len() as u64 != expected_len || expected_offset + bytes.len() as u64 > expected_total {
        return Err(crate::server::errors::GatewayError::with_status(
            502, "提供商视频分片长度无效",
        ));
    }
    Ok(bytes)
}

/// Check the container signature before sealing provider-controlled bytes.
fn validate_video_signature(
    mime: &str,
    signature: &[u8],
) -> Result<(), crate::server::errors::GatewayError> {
    let valid = match mime {
        "video/mp4" => signature.len() >= 8 && &signature[4..8] == b"ftyp",
        "video/webm" => signature.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(crate::server::errors::GatewayError::with_status(
            502,
            "提供商视频文件签名与 MIME 类型不匹配",
        ))
    }
}

fn validated_upstream_task_id(value: Option<&Value>) -> Option<&str> {
    let value = value?.as_str()?;
    (!value.is_empty()
        && value == value.trim()
        && value.len() <= 512
        && !value.chars().any(char::is_control))
        .then_some(value)
}

/// A missing or malformed status is a broken provider response, not an
/// implicit "still processing" state. Unknown but well-formed strings remain
/// forward-compatible and are handled conservatively by map_provider_status.
fn validated_provider_status(value: Option<&Value>) -> Option<&str> {
    let value = value?.as_str()?;
    (!value.is_empty()
        && value == value.trim()
        && value.len() <= 64
        && value.is_ascii())
        .then_some(value)
}

/// Providers may omit the echoed upstream ID, but if they include the field it
/// must be a valid opaque ID matching the host's persisted binding. In
/// particular, numbers, null, blank strings, and whitespace-padded IDs must
/// never be silently treated as an omitted field.
fn poll_response_matches_upstream_task_id(snapshot: &Value, expected: &str) -> bool {
    match snapshot.get("upstream_task_id") {
        None => true,
        Some(value) => validated_upstream_task_id(Some(value)) == Some(expected),
    }
}

fn requested_model(request_json: &str) -> Option<String> {
    let request: Value = serde_json::from_str(request_json).ok()?;
    let model = request.get("model")?.as_str()?.trim();
    if model.is_empty() || model.len() > 256 { return None; }
    Some(model.to_owned())
}

fn safe_error_code(value: &str) -> String {
    let sanitized: String = value.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .take(64)
        .collect();
    if sanitized.is_empty() {
        "provider_error".to_string()
    } else {
        sanitized
    }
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
    use base64::Engine as _;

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
    fn upstream_task_id_must_be_trimmed_nonempty_text_within_limit() {
        assert_eq!(validated_upstream_task_id(Some(&json!("remote-task-1"))), Some("remote-task-1"));
        assert_eq!(validated_upstream_task_id(None), None);
        assert_eq!(validated_upstream_task_id(Some(&json!(null))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!(123))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!(""))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!("   "))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!(" remote-task-1"))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!("remote-task-1 "))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!("remote\ntask"))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!("remote\u{0}task"))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!("x".repeat(513)))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!("x".repeat(512)))).map(str::len), Some(512));
    }

    #[test]
    fn provider_poll_status_must_be_nonempty_trimmed_ascii_text() {
        assert_eq!(validated_provider_status(Some(&json!("processing"))), Some("processing"));
        assert_eq!(validated_provider_status(Some(&json!("new-provider-state"))), Some("new-provider-state"));
        for invalid in [
            None,
            Some(&json!(null)),
            Some(&json!(123)),
            Some(&json!("")),
            Some(&json!("  ")),
            Some(&json!(" processing")),
            Some(&json!("processing ")),
            Some(&json!("处理中")),
            Some(&json!("x".repeat(65))),
        ] {
            assert_eq!(validated_provider_status(invalid), None);
        }
    }

    #[test]
    fn poll_response_rejects_malformed_or_changed_upstream_task_ids() {
        let expected = "remote-task-1";
        assert!(poll_response_matches_upstream_task_id(&json!({"status":"processing"}), expected));
        assert!(poll_response_matches_upstream_task_id(
            &json!({"upstream_task_id":"remote-task-1"}), expected
        ));
        for invalid in [
            json!({"upstream_task_id":null}),
            json!({"upstream_task_id":123}),
            json!({"upstream_task_id":""}),
            json!({"upstream_task_id":"  "}),
            json!({"upstream_task_id":" remote-task-1"}),
            json!({"upstream_task_id":"remote-task-1 "}),
            json!({"upstream_task_id":"different-task"}),
            json!({"upstream_task_id":"x".repeat(513)}),
        ] {
            assert!(!poll_response_matches_upstream_task_id(&invalid, expected));
        }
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
    fn provider_error_codes_are_sanitized_and_never_empty() {
        assert_eq!(safe_error_code("rate_limit-2.v1"), "rate_limit-2.v1");
        assert_eq!(safe_error_code("upstream error / token"), "upstreamerrortoken");
        assert_eq!(safe_error_code("🔥/"), "provider_error");
        assert_eq!(safe_error_code(&"a".repeat(100)).len(), 64);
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
    fn video_chunk_decoder_rejects_wrong_offset_total_mime_and_short_payloads() {
        let bytes = vec![7u8; 8];
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let valid = json!({
            "offset": 0, "total_size": 8, "mime_type": "video/mp4", "data": encoded
        });
        assert_eq!(decode_video_chunk(&valid, 0, 8, "video/mp4").unwrap(), bytes);

        let wrong_offset = json!({
            "offset": 1, "total_size": 8, "mime_type": "video/mp4",
            "data": base64::engine::general_purpose::STANDARD.encode(&bytes)
        });
        assert!(decode_video_chunk(&wrong_offset, 0, 8, "video/mp4").is_err());

        let wrong_total = json!({
            "offset": 0, "total_size": 9, "mime_type": "video/mp4",
            "data": base64::engine::general_purpose::STANDARD.encode(&bytes)
        });
        assert!(decode_video_chunk(&wrong_total, 0, 8, "video/mp4").is_err());

        let wrong_mime = json!({
            "offset": 0, "total_size": 8, "mime_type": "video/webm",
            "data": base64::engine::general_purpose::STANDARD.encode(&bytes)
        });
        assert!(decode_video_chunk(&wrong_mime, 0, 8, "video/mp4").is_err());

        let short = json!({
            "offset": 0, "total_size": 8, "mime_type": "video/mp4",
            "data": base64::engine::general_purpose::STANDARD.encode([7u8; 7])
        });
        assert!(decode_video_chunk(&short, 0, 8, "video/mp4").is_err());
    }

    #[test]
    fn video_chunk_decoder_enforces_exact_final_chunk_size() {
        let full_chunk = vec![3u8; CHUNK_BYTES as usize];
        let full = json!({
            "offset": 0, "total_size": CHUNK_BYTES + 3,
            "mime_type": "video/webm",
            "data": base64::engine::general_purpose::STANDARD.encode(&full_chunk)
        });
        assert_eq!(
            decode_video_chunk(&full, 0, CHUNK_BYTES + 3, "video/webm").unwrap().len(),
            CHUNK_BYTES as usize
        );
        let final_chunk = json!({
            "offset": CHUNK_BYTES, "total_size": CHUNK_BYTES + 3,
            "mime_type": "video/webm",
            "data": base64::engine::general_purpose::STANDARD.encode([1u8, 2, 3])
        });
        assert_eq!(
            decode_video_chunk(&final_chunk, CHUNK_BYTES, CHUNK_BYTES + 3, "video/webm").unwrap(),
            vec![1, 2, 3]
        );
        let oversized_final = json!({
            "offset": CHUNK_BYTES, "total_size": CHUNK_BYTES + 3,
            "mime_type": "video/webm",
            "data": base64::engine::general_purpose::STANDARD.encode([1u8, 2, 3, 4])
        });
        assert!(decode_video_chunk(&oversized_final, CHUNK_BYTES, CHUNK_BYTES + 3, "video/webm").is_err());
    }

    #[test]
    fn video_signature_validation_accepts_matching_containers_only() {
        assert!(validate_video_signature("video/mp4", b"\0\0\0\x18ftypisom").is_ok());
        assert!(validate_video_signature("video/webm", &[0x1A, 0x45, 0xDF, 0xA3, 0x00]).is_ok());
        assert!(validate_video_signature("video/mp4", b"not-a-video").is_err());
        assert!(validate_video_signature("video/webm", b"\0\0\0\x18ftypisom").is_err());
        assert!(validate_video_signature("video/unknown", b"\0\0\0\x18ftypisom").is_err());
        assert!(validate_video_signature("video/mp4", b"ftyp").is_err());
    }
}
