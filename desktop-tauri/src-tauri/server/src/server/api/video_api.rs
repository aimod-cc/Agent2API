//! Provider-neutral public video task representation helpers.
//!
//! This module deliberately contains no HTTP routes yet. Public task endpoints
//! must not be enabled until API-key ownership is persisted independently from
//! provider/account ownership and the generic provider dispatch contract exists.
//! Keeping the status projection here gives the eventual handlers one canonical,
//! tested mapping without leaking host task internals.

use serde_json::{json, Value};

use crate::server::db::provider_media_tasks::{Status, Task};

/// Maps host lifecycle states to the stable public video-task vocabulary.
pub fn public_status(status: &Status) -> &'static str {
    match status {
        Status::Queued => "queued",
        Status::Processing => "in_progress",
        Status::CancelPending => "canceling",
        Status::Completed => "completed",
        Status::Failed => "failed",
        Status::Canceled => "canceled",
    }
}

/// Build the public, provider-neutral task view.
///
/// Host IDs are opaque. Provider/account IDs, upstream IDs, resource IDs,
/// revisions, request digests, idempotency keys and raw request JSON are never
/// included. Unix timestamps in the DB are milliseconds and are converted to
/// seconds for the OpenAI-compatible response shape.
pub fn public_task(task: &Task) -> Value {
    let request = serde_json::from_str::<Value>(&task.request_json).unwrap_or(Value::Null);
    let model = request.get("model").and_then(Value::as_str).unwrap_or("video-generation");
    let mut result = json!({
        "id": task.task_id,
        "object": "video",
        "model": model,
        "status": public_status(&task.status),
        "created_at": task.created_at.div_euclid(1000),
    });

    if task.status == Status::Completed {
        result["completed_at"] = json!(task.updated_at.div_euclid(1000));
    }
    if let Some(expires_at) = task.expires_at {
        result["expires_at"] = json!(expires_at.div_euclid(1000));
    }
    if task.status == Status::Failed {
        let code = task.error_code.as_deref().unwrap_or("video_generation_failed");
        let message = task.error_message.as_deref().unwrap_or("视频生成失败");
        result["error"] = json!({
            "code": safe_error_code(code),
            "message": crate::server::core::plugin_host::redact_diagnostic(message)
                .chars().take(512).collect::<String>(),
        });
    }
    result
}

fn safe_error_code(value: &str) -> &str {
    if value.len() <= 64
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        value
    } else {
        "video_generation_failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::provider_media_tasks::Task;

    fn task(status: Status) -> Task {
        Task {
            task_id: "vid_test_123".into(),
            provider_id: "muse".into(),
            account_id: "account-secret".into(),
            media_kind: "video".into(),
            status,
            request_json: r#"{"model":"muse-video","prompt":"private prompt"}"#.into(),
            request_digest: "digest-secret".into(),
            idempotency_key: Some("idem-secret".into()),
            upstream_task_id: Some("upstream-secret".into()),
            resource_id: Some("resource-secret".into()),
            error_code: Some("provider_failed".into()),
            error_message: Some("provider failed".into()),
            cancel_requested: false,
            poll_attempts: 2,
            revision: 7,
            created_at: 1_800_000_000_123,
            updated_at: 1_800_000_060_999,
            expires_at: Some(1_800_086_400_000),
            api_key_id: None,
        }
    }

    #[test]
    fn maps_all_public_lifecycle_states() {
        assert_eq!(public_status(&Status::Queued), "queued");
        assert_eq!(public_status(&Status::Processing), "in_progress");
        assert_eq!(public_status(&Status::CancelPending), "canceling");
        assert_eq!(public_status(&Status::Completed), "completed");
        assert_eq!(public_status(&Status::Failed), "failed");
        assert_eq!(public_status(&Status::Canceled), "canceled");
    }

    #[test]
    fn public_view_omits_internal_ownership_and_submission_secrets() {
        let view = public_task(&task(Status::Processing));
        let serialized = view.to_string();
        for forbidden in [
            "account-secret", "digest-secret", "idem-secret",
            "upstream-secret", "resource-secret", "private prompt",
            "provider_id", "account_id", "request_json", "revision",
        ] {
            assert!(!serialized.contains(forbidden), "leaked {forbidden}");
        }
        assert_eq!(view["id"], "vid_test_123");
        assert_eq!(view["object"], "video");
        assert_eq!(view["model"], "muse-video");
        assert_eq!(view["status"], "in_progress");
        assert_eq!(view["created_at"], 1_800_000_000i64);
        assert_eq!(view["expires_at"], 1_800_086_400i64);
        assert!(view.get("completed_at").is_none());
        assert!(view.get("error").is_none());
    }

    #[test]
    fn completed_view_has_completion_time_but_no_error() {
        let view = public_task(&task(Status::Completed));
        assert_eq!(view["status"], "completed");
        assert_eq!(view["completed_at"], 1_800_000_060i64);
        assert!(view.get("error").is_none());
    }

    #[test]
    fn failed_view_contains_sanitized_error_only() {
        let mut value = task(Status::Failed);
        value.error_code = Some("bad code with spaces".into());
        value.error_message = Some("failure".into());
        let view = public_task(&value);
        assert_eq!(view["error"]["code"], "video_generation_failed");
        assert_eq!(view["error"]["message"], "failure");
    }
}
