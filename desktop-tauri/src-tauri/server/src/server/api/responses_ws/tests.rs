use serde_json::{json, Value};

use crate::server::core::protocol::responses::response_event;

use super::history::{
    append_input, observe_event, stream_id_of, CommitOutcome, StreamHistory, DEFAULT_STREAM_ID,
};
use super::turn::{
    error_event, error_type_for, frame_payload, is_warmup, prepare_http_payload, wrap_stream_error,
    PREVIOUS_RESPONSE_NOT_FOUND,
};

#[test]
fn input_string_becomes_user_message() {
    let mut items = Vec::new();
    append_input(&mut items, Some(&json!("你好")));
    assert_eq!(items, vec![json!({ "role": "user", "content": "你好" })]);
}

#[test]
fn input_array_is_flattened() {
    let mut items = Vec::new();
    append_input(
        &mut items,
        Some(&json!([
            { "role": "user", "content": "a" },
            { "type": "function_call_output", "call_id": "c1", "output": "ok" }
        ])),
    );
    assert_eq!(items.len(), 2);
}

#[test]
fn input_object_is_appended() {
    let mut items = Vec::new();
    append_input(&mut items, Some(&json!({ "role": "user", "content": "x" })));
    assert_eq!(items.len(), 1);
}

#[test]
fn missing_input_appends_nothing() {
    let mut items = Vec::new();
    append_input(&mut items, None);
    assert!(items.is_empty());
}

#[test]
fn prepare_http_payload_strips_ws_envelope_fields_including_type() {
    let mut payload = json!({
        "type": "response.create",
        "stream_id": "s1",
        "previous_response_id": "resp_1",
        "generate": true,
        "model": "gpt-5",
        "instructions": "be helpful",
        "input": "hi"
    });
    prepare_http_payload(
        &mut payload,
        vec![json!({ "role": "user", "content": "hi" })],
    );
    assert!(payload.get("type").is_none(), "WS 信封 type 必须剥离以兼容原生 Responses 直连");
    assert!(payload.get("stream_id").is_none());
    assert!(payload.get("previous_response_id").is_none());
    assert!(payload.get("generate").is_none());
    assert_eq!(payload["stream"], Value::Bool(true));
    assert_eq!(payload["model"], "gpt-5");
    assert_eq!(payload["instructions"], "be helpful");
    assert_eq!(payload["input"].as_array().map(Vec::len), Some(1));
}

#[test]
fn history_evicts_lru_stream_when_slot_cap_reached() {
    let mut history = StreamHistory::with_limits(2, 100, 64 * 1024);
    assert!(matches!(
        history.commit(
            "s1",
            Vec::new(),
            vec![json!({ "role": "user", "content": "1" })],
            None,
            Some("resp_1".to_string()),
        ),
        CommitOutcome::Stored { .. }
    ));
    assert!(matches!(
        history.commit(
            "s2",
            Vec::new(),
            vec![json!({ "role": "user", "content": "2" })],
            None,
            Some("resp_2".to_string()),
        ),
        CommitOutcome::Stored { .. }
    ));
    // 刷新 s1，使 s2 成为最久未用
    assert!(matches!(
        history.commit(
            "s1",
            history.snapshot("s1"),
            vec![json!({ "role": "user", "content": "1b" })],
            None,
            Some("resp_1b".to_string()),
        ),
        CommitOutcome::Stored { .. }
    ));
    // 写入第 3 个槽位 s3：应淘汰 s2、保留 s1
    assert!(matches!(
        history.commit(
            "s3",
            Vec::new(),
            vec![json!({ "role": "user", "content": "3" })],
            None,
            Some("resp_3".to_string()),
        ),
        CommitOutcome::Stored { .. }
    ));
    assert_eq!(history.stream_count(), 2);
    assert!(history.matches_previous("s1", "resp_1b"));
    assert!(!history.matches_previous("s2", "resp_2"));
    assert!(history.matches_previous("s3", "resp_3"));
}

#[test]
fn history_evicts_stream_when_exceeding_byte_budget() {
    let mut history = StreamHistory::with_limits(8, 100, 128);
    assert!(matches!(
        history.commit(
            "s1",
            Vec::new(),
            vec![json!({ "role": "user", "content": "short" })],
            None,
            Some("resp_ok".to_string()),
        ),
        CommitOutcome::Stored { .. }
    ));
    assert!(history.matches_previous("s1", "resp_ok"));

    let big = "x".repeat(256);
    assert_eq!(
        history.commit(
            "s1",
            history.snapshot("s1"),
            vec![json!({ "role": "user", "content": big })],
            None,
            Some("resp_big".to_string()),
        ),
        CommitOutcome::Evicted
    );
    assert!(!history.matches_previous("s1", "resp_big"));
    assert!(!history.matches_previous("s1", "resp_ok"));
    assert_eq!(history.total_bytes(), 0);
}

#[test]
fn observe_keeps_id_and_output_on_completion() {
    let (commit, id, output) = fold_events(&[
        json!({ "type": "response.created", "response": { "id": "resp_1" } }),
        json!({ "type": "response.completed", "response": { "id": "resp_1", "output": [{ "type": "message" }] } }),
    ]);
    assert!(commit);
    assert_eq!(id.as_deref(), Some("resp_1"));
    assert_eq!(output.as_ref().map(Vec::len), Some(1));
}

#[test]
fn observe_ignores_failed_turns() {
    let (commit, id, output) = fold_events(&[
        json!({ "type": "response.created", "response": { "id": "resp_bad" } }),
        json!({ "type": "response.failed", "response": { "id": "resp_bad", "output": [] } }),
    ]);
    assert!(!commit, "失败回合不能提交历史");
    assert!(id.is_none(), "失败回合的 id 不能成为续写起点");
    assert!(output.is_none());
}

#[test]
fn observe_ignores_interrupted_turns() {
    let (commit, id, output) = fold_events(&[json!({
        "type": "response.created",
        "response": { "id": "resp_cut" }
    })]);
    assert!(!commit);
    assert!(id.is_none());
    assert!(output.is_none());
}

#[test]
fn observe_accepts_incomplete_turn() {
    let (commit, id, _) = fold_events(&[
        json!({ "type": "response.created", "response": { "id": "resp_inc" } }),
        json!({ "type": "response.incomplete", "response": { "id": "resp_inc", "output": [] } }),
    ]);
    assert!(commit, "incomplete 是正常收尾，应提交");
    assert_eq!(id.as_deref(), Some("resp_inc"));
}

#[test]
fn wrap_stream_error_wraps_flat_event() {
    let wrapped = wrap_stream_error(json!({
        "type": "error",
        "code": "upstream_network_error",
        "message": "上游报错",
        "param": Value::Null,
        "sequence_number": 9,
    }));
    assert_eq!(wrapped["type"], "error");
    assert_eq!(wrapped["status"], 502);
    assert_eq!(wrapped["error"]["code"], "upstream_network_error");
    assert_eq!(wrapped["error"]["message"], "上游报错");
    assert_eq!(wrapped["error"]["type"], "server_error");
}

#[test]
fn wrap_stream_error_keeps_wrapped_event() {
    let original = error_event(
        429,
        "rate_limit_error",
        Some("rate_limit_exceeded"),
        "太频繁",
        None,
    );
    assert_eq!(wrap_stream_error(original.clone()), original);
}

#[test]
fn wrap_stream_error_ignores_other_events() {
    let event = json!({ "type": "response.completed", "response": { "id": "resp_1" } });
    assert_eq!(wrap_stream_error(event.clone()), event);
}

fn fold_events(events: &[Value]) -> (bool, Option<String>, Option<Vec<Value>>) {
    let mut commit = false;
    let mut id = None;
    let mut output = None;
    for event in events {
        observe_event(event, &mut id, &mut output, &mut commit);
    }
    (commit, id, output)
}

#[test]
fn stream_id_falls_back_to_default() {
    assert_eq!(stream_id_of(&json!({})), DEFAULT_STREAM_ID);
    assert_eq!(stream_id_of(&json!({ "stream_id": "" })), DEFAULT_STREAM_ID);
    assert_eq!(stream_id_of(&json!({ "stream_id": "s1" })), "s1");
}

#[test]
fn warmup_only_when_generate_is_explicit_false() {
    assert!(is_warmup(&json!({ "generate": false })));
    assert!(!is_warmup(&json!({ "generate": true })));
    assert!(!is_warmup(&json!({})));
    assert!(!is_warmup(&json!({ "generate": "false" })));
}

#[test]
fn error_event_matches_codex_wrapped_shape() {
    let event = error_event(
        400,
        "invalid_request_error",
        Some(PREVIOUS_RESPONSE_NOT_FOUND),
        "not found",
        Some("previous_response_id"),
    );
    assert_eq!(event["type"], "error");
    assert_eq!(event["status"], 400);
    assert_eq!(event["error"]["code"], PREVIOUS_RESPONSE_NOT_FOUND);
    assert_eq!(event["error"]["param"], "previous_response_id");
    assert_eq!(event["error"]["message"], "not found");
}

#[test]
fn error_type_follows_status() {
    assert_eq!(error_type_for(401), "authentication_error");
    assert_eq!(error_type_for(429), "rate_limit_error");
    assert_eq!(error_type_for(400), "invalid_request_error");
    assert_eq!(error_type_for(502), "server_error");
}

#[test]
fn frame_payload_extracts_data_json() {
    let mut sequence = 0;
    let frame = response_event(
        &mut sequence,
        "response.created",
        json!({ "response": { "id": "resp_x" } }),
    );
    let value = frame_payload(&frame).expect("payload");
    assert_eq!(value["type"], "response.created");
    assert_eq!(value["sequence_number"], 0);
    assert_eq!(value["response"]["id"], "resp_x");
}
