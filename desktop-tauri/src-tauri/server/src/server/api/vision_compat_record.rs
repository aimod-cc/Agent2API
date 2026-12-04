use serde_json::json;

use crate::server::request_stats::NewRequestEntry;
use super::pipeline::{stored_attempt_details, stored_privacy_hits, stored_sensitive_hits, RecordContext};

pub(super) fn persist(context: &RecordContext) {
    for call in context.telemetry.take_vision_calls() {
        let snapshot = *call.snapshot;
        let mut entry = NewRequestEntry::new(snapshot.upstream_model.clone(), call.status);
        entry.id = snapshot.id.clone();
        entry.ts = Some(call.started_at);
        entry.duration_ms = call.finished_at.saturating_sub(call.started_at);
        entry.first_response_ms = snapshot
            .first_content_at
            .or(snapshot.first_response_at)
            .or(snapshot.first_frame_at)
            .map(|at| at.saturating_sub(call.started_at));
        entry.is_stream = Some(false);
        entry.decode_status = "non_stream".to_string();
        entry.reasoning_tokens = snapshot.reasoning_tokens;
        entry.account_id = snapshot.account_id.clone();
        entry.account_name = snapshot.account_name;
        entry.provider = snapshot.provider;
        entry.attempts = snapshot.attempts.max(1);
        entry.client_model = context.client_model.clone();
        entry.upstream_model = snapshot.upstream_model.clone();
        entry.upstream_reasoning = snapshot.upstream_reasoning;
        entry.client_protocol = "chat_completions".to_string();
        entry.upstream_protocol = snapshot.upstream_protocol;
        entry.error = call.error;
        entry.prompt_tokens = snapshot.prompt_tokens;
        entry.completion_tokens = snapshot.completion_tokens;
        entry.total_tokens = snapshot.total_tokens;
        entry.cache_read_tokens = snapshot.cache_read_tokens;
        entry.credit = snapshot.credit;
        entry.attempt_details = stored_attempt_details(&snapshot.attempts_detail);
        entry.sensitive_hits = stored_sensitive_hits(&snapshot.sensitive_hits);
        entry.privacy_hits = stored_privacy_hits(&snapshot.privacy_hits);
        entry.is_test = context.is_test;
        entry.source = context.source.clone();
        entry.route = snapshot.route.unwrap_or_else(|| json!({}));
        entry.route["visionCompatibility"] = json!({ "mode": "assist_call", "parentId": context.telemetry.id(),
            "status": if call.status == 200 { "completed" } else { "failed" }, "durationMs": entry.duration_ms });
        context.stats.record(entry);
    }
}
