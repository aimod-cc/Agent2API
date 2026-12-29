use std::sync::Arc;

use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE};
use serde_json::json;

use crate::server::config::error_policy::ErrorKind;
use crate::server::config::DebugMode;
use crate::server::db::schema;

use super::*;

fn sse_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers
}

fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers
}

#[test]
fn errors_only_skips_clean_success_and_noise_errors() {
    // 1. 正常成功请求：不产生任何调试原文
    let capture = TrafficCapture::begin_with_mode("req-ok", DebugMode::ErrorsOnly);
    capture.reset_request(
        "https://api.example.com/v1/chat/completions",
        "workbuddy",
        &[("Authorization".into(), "Bearer secret-token".into())],
        &json!({ "model": "gpt-5", "messages": [] }),
    );
    capture.attach_response(200, &sse_headers());
    capture.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\ndata: [DONE]\n\n");
    assert!(capture.snapshot_for_test().is_none());

    // 2. 429 / 408 / 超时 / 499 / 临时 5xx 抖动：均不记录
    for (status, kind, retryable, cancelled, reason) in [
        (Some(429), Some(ErrorKind::RateLimit), false, false, "rate limit exceeded"),
        (Some(408), Some(ErrorKind::Transient), true, false, "request timeout"),
        (None, Some(ErrorKind::Transient), true, false, "connection reset by peer"),
        (Some(499), None, false, true, "请求已被手动终止"),
        (Some(503), Some(ErrorKind::Transient), true, false, "service temporarily unavailable"),
    ] {
        let cap = TrafficCapture::begin_with_mode("req-noise", DebugMode::ErrorsOnly);
        cap.reset_request("https://api.example.com/v1/chat", "codex", &[], &json!({}));
        if let Some(code) = status {
            cap.attach_response(code, &json_headers());
            cap.push(b"{\"error\":{\"message\":\"noise\"}}");
        }
        cap.record_attempt_error(AttemptErrorInput {
            gateway_status: status,
            error_kind: kind,
            retryable,
            cancelled,
            reason,
            ..Default::default()
        });
        assert!(
            cap.snapshot_for_test().is_none(),
            "不应记录噪声错误: status={status:?}, reason={reason}"
        );
    }
}

#[test]
fn errors_only_preserves_failed_attempt_when_later_retry_succeeds_and_deduplicates() {
    let capture = TrafficCapture::begin_with_mode("req-recover", DebugMode::ErrorsOnly);
    let headers = vec![("Authorization".into(), "Bearer top-secret".into())];

    // 尝试 1：400 参数/schema 错误（应捕获）
    capture.set_current_account("acc-a");
    capture.reset_request(
        "https://api.example.com/v1/chat",
        "codex",
        &headers,
        &json!({ "model": "gpt-5", "tools": [{"bad": true}] }),
    );
    capture.attach_response(400, &json_headers());
    capture.push(b"{\"error\":{\"message\":\"invalid tool schema\"}}");
    capture.record_attempt_error(AttemptErrorInput {
        gateway_status: Some(400),
        error_kind: Some(ErrorKind::BadRequest),
        retryable: false,
        reason: "invalid tool schema",
        ..Default::default()
    });

    // 尝试 2：相同错误再次触发 -> 应去重且 occurrences 累加为 2
    capture.set_current_account("acc-b");
    capture.reset_request(
        "https://api.example.com/v1/chat",
        "codex",
        &headers,
        &json!({ "model": "gpt-5", "tools": [{"bad": true}] }),
    );
    capture.attach_response(400, &json_headers());
    capture.push(b"{\"error\":{\"message\":\"invalid tool schema\"}}");
    capture.record_attempt_error(AttemptErrorInput {
        gateway_status: Some(400),
        error_kind: Some(ErrorKind::BadRequest),
        retryable: false,
        reason: "invalid tool schema",
        ..Default::default()
    });

    // 尝试 3：切到另一个提供商并成功 200 -> 成功原文不得覆盖前面捕获的真实错误
    capture.set_current_account("acc-c");
    capture.reset_request(
        "https://api.backup.example.com/v1/chat",
        "workbuddy",
        &headers,
        &json!({ "model": "gpt-5" }),
    );
    capture.attach_response(200, &sse_headers());
    capture.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n");

    let mut entry = capture.snapshot_for_test().expect("应保留前面真实错误尝试");
    redact::entry(&mut entry);
    assert_eq!(entry.capture_mode, "errors_only");
    assert_eq!(entry.status, Some(400));
    assert_eq!(entry.provider, "codex");
    assert_eq!(entry.error_attempts.len(), 1);
    assert_eq!(entry.error_attempts[0].occurrences, 2);
    assert_eq!(entry.error_attempts[0].category, "upstream_4xx");
    assert_eq!(entry.error_attempts[0].account, "acc-a");
    assert_eq!(
        entry.error_attempts[0].request_headers["authorization"],
        REDACTED
    );
}

#[test]
fn errors_only_captures_200_stream_error_empty_stream_sse_parse_and_unclassified_retries() {
    // 1. HTTP 200 流内 error 帧
    let stream_err = TrafficCapture::begin_with_mode("req-stream-err", DebugMode::ErrorsOnly);
    stream_err.reset_request("https://api.example.com/v1/chat", "catpaw", &[], &json!({}));
    stream_err.attach_response(200, &sse_headers());
    stream_err.push(b"data: {\"error\":{\"message\":\"upstream stream failure\"}}\n\n");
    let entry = stream_err.snapshot_for_test().expect("应捕获 200 流内 error 帧");
    assert_eq!(entry.error_attempts.len(), 1);
    assert_eq!(entry.error_attempts[0].category, "stream_error");
    assert!(entry.error_attempts[0].reason.contains("upstream stream failure"));

    // 2. 空流 / 无有效输出
    let empty = TrafficCapture::begin_with_mode("req-empty", DebugMode::ErrorsOnly);
    empty.reset_request("https://api.example.com/v1/chat", "qoder", &[], &json!({}));
    empty.attach_response(200, &sse_headers());
    empty.push(b"data: [DONE]\n\n");
    let entry = empty.snapshot_for_test().expect("应捕获空流");
    assert_eq!(entry.error_attempts[0].category, "empty_stream");

    // 3. SSE 解析失败
    let parse_err = TrafficCapture::begin_with_mode("req-parse", DebugMode::ErrorsOnly);
    parse_err.reset_request("https://api.example.com/v1/chat", "cline", &[], &json!({}));
    parse_err.attach_response(200, &sse_headers());
    parse_err.push(b"data: {broken json\n\n");
    let entry = parse_err.snapshot_for_test().expect("应捕获 SSE 解析失败");
    assert_eq!(entry.error_attempts[0].category, "sse_parse_error");

    // 4. 多次重试后仍无法归类的错误
    let unclassified = TrafficCapture::begin_with_mode("req-unclassified", DebugMode::ErrorsOnly);
    unclassified.reset_request("https://api.example.com/v1/chat", "workbuddy", &[], &json!({}));
    unclassified.attach_response(500, &json_headers());
    unclassified.push(b"{\"mystery\":\"boom\"}");
    unclassified.record_attempt_error(AttemptErrorInput {
        gateway_status: Some(500),
        error_kind: Some(ErrorKind::Unknown),
        retryable: true,
        retries_used: 2,
        exhausted_retries: true,
        reason: "unknown upstream error",
        ..Default::default()
    });
    let entry = unclassified.snapshot_for_test().expect("应捕获重试后仍无法归类的错误");
    assert_eq!(entry.error_attempts[0].category, "unclassified_after_retries");
}

#[test]
fn parallel_branch_merges_real_error_into_parent_and_persists_through_sqlite() {
    let parent = Arc::new(TrafficCapture::begin_with_mode("req-parallel", DebugMode::ErrorsOnly));
    let loser = TrafficCapture::begin_branch(Arc::clone(&parent));
    loser.set_current_account("bad-acc");
    loser.reset_request(
        "https://api.example.com/v1/chat?api_key=secret123",
        "antigravity",
        &[("x-api-key".into(), "secret-xyz".into())],
        &json!({ "model": "gemini-3" }),
    );
    loser.attach_response(422, &json_headers());
    loser.push(b"{\"error\":{\"message\":\"invalid schema\"}}");
    loser.record_attempt_error(AttemptErrorInput {
        gateway_status: Some(422),
        error_kind: Some(ErrorKind::BadRequest),
        retryable: false,
        reason: "invalid schema",
        ..Default::default()
    });

    let winner = TrafficCapture::begin_branch(Arc::clone(&parent));
    winner.reset_request("https://api.ok.example.com/v1/chat", "codex", &[], &json!({}));
    winner.attach_response(200, &sse_headers());
    winner.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: [DONE]\n\n");
    winner.promote_parallel_winner();

    let mut entry = winner.snapshot_for_test().expect("并发胜出后应继承另一分支的真实错误");
    redact::entry(&mut entry);

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    schema::migrate(&conn).unwrap();
    sql::upsert_entry(&conn, &entry).unwrap();
    let loaded = sql::select_one(&conn, "req-parallel").unwrap().expect("应可从数据库读回");
    assert_eq!(loaded.capture_mode, "errors_only");
    assert_eq!(loaded.error_attempts.len(), 1);
    assert_eq!(loaded.error_attempts[0].status, Some(422));
    assert!(!loaded.error_attempts[0].url.contains("secret123"));
    assert_eq!(loaded.error_attempts[0].request_headers["x-api-key"], REDACTED);
}
