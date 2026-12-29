use super::*;
use crate::server::core::debug_traffic::TrafficCapture;
use crate::server::core::upstream::connections::Connections;

fn event(kind: &str, mut body: Value) -> String {
    body["type"] = kind.into();
    format!("event: {kind}\ndata: {body}\n\n")
}

fn anthropic() -> String {
    [
        event("message_start", json!({"message":{"id":"msg_1","type":"message","role":"assistant","model":"wire","content":[],
            "usage":{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":30,"output_tokens":1},"future":{"keep":true}}})),
        event("content_block_start", json!({"index":0,"content_block":{"type":"thinking","thinking":"","signature":""}})),
        event("content_block_delta", json!({"index":0,"delta":{"type":"thinking_delta","thinking":"思考🦜"}})),
        event("content_block_delta", json!({"index":0,"delta":{"type":"signature_delta","signature":"sig+/=="}})),
        event("content_block_stop", json!({"index":0})),
        event("content_block_start", json!({"index":1,"content_block":{"type":"redacted_thinking","data":"opaque+/=="}})),
        event("content_block_stop", json!({"index":1})),
        event("content_block_start", json!({"index":2,"content_block":{"type":"tool_use","id":"tool_1","name":"read","input":{}}})),
        event("content_block_delta", json!({"index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}})),
        event("content_block_delta", json!({"index":2,"delta":{"type":"input_json_delta","partial_json":"\"文档.txt\"}"}})),
        event("content_block_stop", json!({"index":2})),
        event("message_delta", json!({"delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":8}})),
        event("message_stop", json!({})),
    ].concat()
}

fn source(chunks: Vec<Bytes>) -> futures::stream::BoxStream<'static, Result<Bytes, io::Error>> {
    futures::stream::iter(chunks.into_iter().map(Ok)).boxed()
}

fn stream_with(
    source: futures::stream::BoxStream<'static, Result<Bytes, io::Error>>,
    protocol: WireProtocol,
    requested: &str,
    telemetry: Arc<RequestTelemetry>,
) -> NativeStream {
    let capture = telemetry.capture();
    NativeStream::new(
        source,
        protocol,
        requested,
        telemetry,
        capture,
        None,
        ConnectionGuard::new(Connections::new()),
    )
}

async fn drain(mut stream: NativeStream) -> Vec<u8> {
    let mut output = Vec::new();
    while let Some(chunk) = stream.next().await {
        output.extend_from_slice(&chunk.unwrap());
    }
    output
}

fn chunks(text: &str, size: usize) -> Vec<Bytes> {
    text.as_bytes()
        .chunks(size)
        .map(Bytes::copy_from_slice)
        .collect()
}

#[tokio::test]
async fn signed_anthropic_stream_is_byte_exact_at_every_split() {
    let text = anthropic();
    for split in 0..=text.len() {
        let telemetry = Arc::new(RequestTelemetry::new());
        let pieces = vec![
            Bytes::copy_from_slice(&text.as_bytes()[..split]),
            Bytes::copy_from_slice(&text.as_bytes()[split..]),
        ];
        let output = drain(stream_with(
            source(pieces),
            WireProtocol::Anthropic,
            "wire",
            telemetry.clone(),
        ))
        .await;
        assert_eq!(output, text.as_bytes(), "split={split}");
        let usage = telemetry.snapshot();
        assert_eq!(
            (
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.total_tokens,
                usage.cache_read_tokens
            ),
            (60, 8, 68, 20)
        );
        assert!(usage.error.is_none(), "{:?}", usage.error);
    }
}

#[tokio::test]
async fn unicode_and_crlf_survive_one_byte_chunks_and_model_aliasing() {
    let text = anthropic().replace('\n', "\r\n");
    let telemetry = Arc::new(RequestTelemetry::new());
    let output = String::from_utf8(
        drain(stream_with(
            source(chunks(&text, 1)),
            WireProtocol::Anthropic,
            "alias",
            telemetry,
        ))
        .await,
    )
    .unwrap();
    assert!(output.contains("\"model\":\"alias\""));
    for line in text.lines().filter(|line| !line.contains("message_start")) {
        assert!(output.contains(line), "{line}");
    }
    assert!(output.contains("sig+/=="));
    assert!(output.contains("opaque+/=="));
    assert!(output.contains("思考🦜"));
}

#[tokio::test]
async fn anthropic_nonstream_aggregation_keeps_signatures_tools_and_usage() {
    let text = anthropic();
    let telemetry = RequestTelemetry::new();
    let body = collect_native(
        source(chunks(&text, 1)),
        WireProtocol::Anthropic,
        &telemetry,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        body["content"][0],
        json!({"type":"thinking","thinking":"思考🦜","signature":"sig+/=="})
    );
    assert_eq!(
        body["content"][1],
        json!({"type":"redacted_thinking","data":"opaque+/=="})
    );
    assert_eq!(body["content"][2]["input"], json!({"path":"文档.txt"}));
    assert_eq!(body["stop_reason"], "tool_use");
    assert_eq!(body["usage"]["output_tokens"], 8);
    assert_eq!(body["usage"]["cache_read_input_tokens"], 20);
    assert_eq!(body["future"], json!({"keep":true}));
    assert_eq!(telemetry.snapshot().total_tokens, 68);
}

#[tokio::test]
async fn responses_stream_keeps_encrypted_items_extensions_and_usage() {
    let text = [
        event("response.created", json!({"sequence_number":0,"response":{"id":"resp_1","model":"wire","status":"in_progress","output":[]}})),
        event("response.output_item.added", json!({"sequence_number":1,"item":{"type":"reasoning","id":"rs_1","encrypted_content":"opaque"}})),
        event("future.native.event", json!({"sequence_number":2,"future":{"signature":"keep"}})),
        event("response.completed", json!({"sequence_number":3,"response":{"id":"resp_1","model":"wire","status":"completed",
            "output":[{"type":"reasoning","id":"rs_1","encrypted_content":"opaque"}],
            "usage":{"input_tokens":42,"output_tokens":7,"total_tokens":49,"input_tokens_details":{"cached_tokens":30}},"future":true}})),
    ].concat();
    let telemetry = Arc::new(RequestTelemetry::new());
    assert_eq!(
        drain(stream_with(
            source(chunks(&text, 1)),
            WireProtocol::Responses,
            "wire",
            telemetry.clone()
        ))
        .await,
        text.as_bytes()
    );
    let usage = telemetry.snapshot();
    assert_eq!(
        (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
            usage.cache_read_tokens
        ),
        (42, 7, 49, 30)
    );
    let body = collect_native(
        source(chunks(&text, 3)),
        WireProtocol::Responses,
        &telemetry,
        None,
    )
    .await
    .unwrap();
    assert_eq!(body["output"][0]["encrypted_content"], "opaque");
    assert_eq!(body["future"], true);
}

#[tokio::test]
async fn response_error_then_failed_event_are_both_forwarded() {
    let error = event(
        "error",
        json!({"sequence_number":8,"code":"quota","message":"quota exceeded"}),
    );
    let failed = event(
        "response.failed",
        json!({"sequence_number":9,"response":{"id":"resp_1","status":"failed","error":{"message":"quota exceeded"}}}),
    );
    let text = error + &failed;
    let telemetry = Arc::new(RequestTelemetry::new());
    assert_eq!(
        drain(stream_with(
            source(chunks(&text, 1)),
            WireProtocol::Responses,
            "wire",
            telemetry.clone()
        ))
        .await,
        text.as_bytes()
    );
    assert_eq!(
        telemetry.snapshot().error.as_deref(),
        Some("quota exceeded")
    );
}

#[tokio::test]
async fn truncated_stream_reports_error_without_forwarding_partial_event() {
    let first = event(
        "message_start",
        json!({"message":{"id":"msg_1","model":"wire"}}),
    );
    let text = first.clone() + "event: content_block_delta\ndata: {\"type\":";
    let telemetry = Arc::new(RequestTelemetry::new());
    let output = String::from_utf8(
        drain(stream_with(
            source(chunks(&text, 5)),
            WireProtocol::Anthropic,
            "wire",
            telemetry.clone(),
        ))
        .await,
    )
    .unwrap();
    assert!(output.starts_with(&first));
    assert!(!output.contains("event: content_block_delta"));
    assert_eq!(output.matches("event: error\n").count(), 1);
    assert!(telemetry.snapshot().error.is_some());
    assert!(collect_native(
        source(chunks(&text, 3)),
        WireProtocol::Anthropic,
        &RequestTelemetry::new(),
        None
    )
    .await
    .is_err());
}

#[tokio::test]
async fn cancellation_wakes_an_idle_stream_and_releases_connection() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let token = Arc::new(cancellation::CancelToken::new());
    telemetry.set_cancel_token(token.clone());
    let source = cancellation::cancellable(futures::stream::pending().boxed(), Some(token.clone()));
    let connections = Connections::new();
    let mut guard = ConnectionGuard::new(connections.clone());
    guard.rebind(Some("account-1".into()));
    let mut stream = stream_with(source, WireProtocol::Anthropic, "wire", telemetry.clone());
    stream._connection = guard.handoff();
    assert_eq!(connections.snapshot(), vec![("account-1".into(), 1)]);
    token.cancel();
    let output = tokio::time::timeout(Duration::from_secs(1), drain(stream))
        .await
        .unwrap();
    assert!(String::from_utf8(output)
        .unwrap()
        .contains(cancellation::MANUAL_TERMINATED));
    assert_eq!(
        telemetry.snapshot().error.as_deref(),
        Some(cancellation::MANUAL_TERMINATED)
    );
    assert!(connections.snapshot().is_empty());
}

#[tokio::test]
async fn idle_timeout_emits_a_protocol_error() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let source = stall::idle_guard(
        futures::stream::pending().boxed(),
        Duration::from_millis(15),
    );
    let output = tokio::time::timeout(
        Duration::from_secs(1),
        drain(stream_with(
            source,
            WireProtocol::Responses,
            "wire",
            telemetry.clone(),
        )),
    )
    .await
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("event: error\n"));
    assert!(output.contains("\"sequence_number\":0"));
    assert!(telemetry.snapshot().error.is_some());
}

#[tokio::test]
async fn debug_capture_contains_only_upstream_bytes_once() {
    let text = anthropic();
    let capture = Arc::new(TrafficCapture::begin("native-capture"));
    let telemetry = Arc::new(RequestTelemetry::new());
    telemetry.set_capture(capture.clone());
    let output = drain(stream_with(
        source(chunks(&text, 7)),
        WireProtocol::Anthropic,
        "alias",
        telemetry,
    ))
    .await;
    assert!(String::from_utf8(output)
        .unwrap()
        .contains("\"model\":\"alias\""));
    assert_eq!(capture.captured_body(), text);
}

#[tokio::test]
async fn checked_responses_limit_is_attempt_local_and_preserves_retry_after() {
    let prelude = ": heartbeat\r\n\r\n".to_string()
        + &event("response.created", json!({"response":{"id":"discard","status":"in_progress","output":[]}}))
        + &event("response.output_item.added", json!({"item":{"type":"message","content":[]}}))
        + &event("response.output_text.delta", json!({"delta":""}));
    for failure in [
        event("error", json!({"code":"rate_limit_exceeded","message":"Too many tokens","error":{"type":"too_many_requests","headers":{"Retry-After":"31"}}})),
        event("response.failed", json!({"response":{"status":"failed","output":[],"error":{"code":"rate_limit_exceeded","headers":{"retry-after-ms":31000}}}})),
        event("error", json!({"error":{"status":429,"message":"slow down","retry_after_secs":31}})),
    ] {
        let wire = prelude.clone() + &failure;
        let response = axum::http::Response::builder().status(200)
            .header("content-type", "text/event-stream").header("retry-after-ms", "21000")
            .body(reqwest::Body::wrap_stream(source(chunks(&wire, 1)))).unwrap().into();
        let telemetry = Arc::new(RequestTelemetry::new());
        let capture = Arc::new(TrafficCapture::begin("responses-early-limit"));
        telemetry.set_capture(capture.clone());
        let error = receive(response, WireProtocol::Responses, "wire", true, StreamStart::CheckResponses,
            telemetry.clone(), &mut None, &mut ConnectionGuard::new(Connections::new())).await.err().unwrap();
        assert_eq!(error.status_code, 429);
        assert!(error.is_quota_limit() && error.message.contains("HTTP 200"));
        assert!(matches!(error.retry_after_secs, Some(30..=31)));
        assert!(!telemetry.response_started());
        assert!(telemetry.snapshot().error.is_none());
        assert_eq!(capture.captured_body(), wire);
    }
}

#[tokio::test]
async fn checked_responses_commits_once_without_waiting_for_completion() {
    let prelude = event("response.in_progress", json!({"response":{"output":[]}}));
    let later = event("error", json!({"code":"rate_limit_exceeded"}));
    for first in [
        event("response.output_text.delta", json!({"delta":"rate_limit_exceeded"})),
        event("response.reasoning_summary_text.delta", json!({"delta":"想"})),
        event("response.output_item.added", json!({"item":{"type":"function_call","arguments":""}})),
        event("response.output_item.added", json!({"item":{"type":"reasoning","encrypted_content":"opaque"}})),
        event("response.completed", json!({"response":{"status":"completed","output":[]}})),
        event("future.extension", json!({"opaque":true})),
        event("error", json!({"error":{"code":"insufficient_quota","type":"too_many_requests","status":429}})),
        event("error", json!({"code":429,"error":{"type":"insufficient_quota"}})),
        event("response.failed", json!({"response":{"output":[{"type":"web_search_call"}],"error":{"code":"rate_limit_exceeded"}}})),
    ] {
        let text = prelude.clone() + &first;
        // 在上游保持连接但不再发数据时也必须立刻放行。
        let src = source(chunks(&text, 2)).chain(futures::stream::pending()).boxed();
        let mut ready = responses_start::check(src, 200, None, Duration::from_secs(2)).await.unwrap();
        assert_eq!(ready.next().await.unwrap().unwrap().as_ref(), text.as_bytes());
        // 正文和后续报错即使粘在同一个网络包里，也只能转发，不能再重放。
        let wire = text + &later;
        let mut ready = responses_start::check(source(chunks(&wire, wire.len())), 200, None, Duration::from_secs(2)).await.unwrap();
        assert_eq!(ready.next().await.unwrap().unwrap().as_ref(), wire.as_bytes());
        assert!(ready.next().await.is_none());
    }
}

#[tokio::test]
async fn checked_responses_bounds_heartbeats_and_honors_cancel() {
    let token = Arc::new(cancellation::CancelToken::new());
    let upstream = cancellation::cancellable(futures::stream::pending().boxed(), Some(token.clone()));
    token.cancel();
    let e = responses_start::check(upstream, 200, None, Duration::from_secs(1)).await.err().unwrap();
    assert_eq!(e.message, cancellation::MANUAL_TERMINATED);
    assert!(e.code.is_none());
    let upstream = source(vec![Bytes::from_static(b":ping\n\n")]).chain(futures::stream::pending()).boxed();
    let e = responses_start::check(upstream, 200, None, Duration::from_millis(20)).await.err().unwrap();
    assert_eq!(e.status_code, 504);
    let many = Bytes::from(":ping\n\n".repeat(300));
    let e = responses_start::check(source(vec![many]), 200, None, Duration::from_secs(1)).await.err().unwrap();
    assert_eq!(e.status_code, 502);
    assert!(!e.is_quota_limit());
}

#[tokio::test]
async fn plain_json_keeps_native_fields_and_rewrites_only_model() {
    let input = json!({"id":"msg_1","type":"message","model":"wire","content":[{"type":"thinking","thinking":"","signature":"signed"}],
        "usage":{"input_tokens":10,"cache_read_input_tokens":20,"output_tokens":5},"future":true});
    let response: reqwest::Response = axum::http::Response::builder()
        .status(201)
        .header("content-type", "application/json")
        .header("request-id", "request-1")
        .header("set-cookie", "upstream-secret")
        .body(input.to_string())
        .unwrap()
        .into();
    let telemetry = Arc::new(RequestTelemetry::new());
    let output = receive(
        response,
        WireProtocol::Anthropic,
        "alias",
        false,
        StreamStart::Immediate,
        telemetry.clone(),
        &mut None,
        &mut ConnectionGuard::new(Connections::new()),
    )
    .await
    .unwrap();
    assert_eq!(output.status, 201);
    assert_eq!(output.headers["request-id"], "request-1");
    assert!(!output.headers.contains_key("set-cookie"));
    let NativeBody::Json(body) = output.body else {
        panic!("expected JSON")
    };
    assert_eq!(body["content"], input["content"]);
    assert_eq!(body["model"], "alias");
    assert_eq!(body["future"], true);
    assert_eq!(telemetry.snapshot().total_tokens, 35);
}

#[tokio::test]
async fn malformed_json_body_is_not_a_success() {
    let response: reqwest::Response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body("not json")
        .unwrap()
        .into();
    let result = receive(
        response,
        WireProtocol::Anthropic,
        "alias",
        false,
        StreamStart::Immediate,
        Arc::new(RequestTelemetry::new()),
        &mut None,
        &mut ConnectionGuard::new(Connections::new()),
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn bare_done_without_a_native_message_is_not_success() {
    for protocol in [WireProtocol::Anthropic, WireProtocol::Responses] {
        let telemetry = Arc::new(RequestTelemetry::new());
        let _ = drain(stream_with(
            source(chunks("data: [DONE]\n\n", 1)),
            protocol,
            "wire",
            telemetry.clone(),
        ))
        .await;
        assert!(
            telemetry.snapshot().error.is_some(),
            "a Chat marker is not a native completed response"
        );
    }
}

#[tokio::test]
async fn malformed_content_followed_by_stop_is_not_success() {
    let text = event(
        "message_start",
        json!({"message":{"id":"msg_1","model":"wire"}}),
    ) + "event: content_block_delta\ndata: {broken}\n\n"
        + &event("message_stop", json!({}));
    let telemetry = Arc::new(RequestTelemetry::new());
    let _ = drain(stream_with(
        source(chunks(&text, 4)),
        WireProtocol::Anthropic,
        "wire",
        telemetry.clone(),
    ))
    .await;
    assert!(telemetry.snapshot().error.is_some());
    assert!(collect_native(
        source(chunks(&text, 4)),
        WireProtocol::Anthropic,
        &RequestTelemetry::new(),
        None
    )
    .await
    .is_err());
}

#[tokio::test]
async fn unclosed_anthropic_block_is_not_silently_aggregated() {
    let text = event(
        "message_start",
        json!({"message":{"id":"msg_1","model":"wire","content":[]}}),
    ) + &event(
        "content_block_start",
        json!({"index":0,"content_block":{"type":"thinking","thinking":"partial","signature":""}}),
    ) + &event("message_stop", json!({}));
    assert!(collect_native(
        source(chunks(&text, 4)),
        WireProtocol::Anthropic,
        &RequestTelemetry::new(),
        None
    )
    .await
    .is_err());
}

#[tokio::test]
async fn oversized_complete_event_obeys_the_same_limit_as_a_fragment() {
    let text = event(
        "future.native.event",
        json!({"data":"x".repeat(8 * 1024 * 1024)}),
    ) + &event("message_stop", json!({}));
    let telemetry = Arc::new(RequestTelemetry::new());
    let _ = drain(stream_with(
        source(vec![Bytes::from(text)]),
        WireProtocol::Anthropic,
        "wire",
        telemetry.clone(),
    ))
    .await;
    assert!(telemetry.snapshot().error.is_some());
}

#[tokio::test]
async fn responses_sse_without_event_stream_header_works_for_stream_and_nonstream() {
    let wire = event(
        "response.created",
        json!({"sequence_number":0,"response":{"id":"resp_codex","model":"gpt-6.1-sol","status":"in_progress","output":[]}}),
    ) + &event(
        "response.output_text.delta",
        json!({"sequence_number":1,"delta":"Hi!"}),
    ) + &event(
        "response.completed",
        json!({"sequence_number":2,"response":{"id":"resp_codex","model":"gpt-6.1-sol","status":"completed",
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Hi!"}]}],
            "usage":{"input_tokens":5,"output_tokens":2,"total_tokens":7}}}),
    );

    for content_type in [None, Some("text/plain"), Some("application/octet-stream")] {
        for streaming in [true, false] {
            let mut builder = axum::http::Response::builder().status(200);
            if let Some(ct) = content_type {
                builder = builder.header("content-type", ct);
            }
            let response: reqwest::Response = builder
                .body(reqwest::Body::wrap_stream(source(chunks(&wire, 1))))
                .unwrap()
                .into();
            let telemetry = Arc::new(RequestTelemetry::new());
            let capture = Arc::new(TrafficCapture::begin("codex-missing-ct"));
            telemetry.set_capture(capture.clone());
            let output = receive(
                response,
                WireProtocol::Responses,
                "alias-model",
                streaming,
                StreamStart::Immediate,
                telemetry.clone(),
                &mut None,
                &mut ConnectionGuard::new(Connections::new()),
            )
            .await
            .unwrap();
            match output.body {
                NativeBody::Stream(mut stream) => {
                    assert!(streaming);
                    let mut collected = Vec::new();
                    while let Some(chunk) = stream.next().await {
                        collected.extend_from_slice(&chunk.unwrap());
                    }
                    let text = String::from_utf8(collected).unwrap();
                    assert!(text.contains("\"model\":\"alias-model\""));
                    assert!(text.contains("\"delta\":\"Hi!\""));
                }
                NativeBody::Json(body) => {
                    assert!(!streaming);
                    assert_eq!(body["id"], "resp_codex");
                    assert_eq!(body["model"], "alias-model");
                }
            }
            assert_eq!(capture.captured_body(), wire);
            assert_eq!(telemetry.snapshot().total_tokens, 7);
        }
    }

    // 流式模式下看到首个事件即刻交出流，不得等上游 EOF 才返回。
    let first = event(
        "response.created",
        json!({"sequence_number":0,"response":{"id":"resp_live","model":"gpt-6.1-sol","status":"in_progress","output":[]}}),
    );
    let response: reqwest::Response = axum::http::Response::builder()
        .status(200)
        .body(reqwest::Body::wrap_stream(
            source(vec![Bytes::from(first.clone())]).chain(futures::stream::pending()),
        ))
        .unwrap()
        .into();
    let output = tokio::time::timeout(
        Duration::from_secs(1),
        receive(
            response,
            WireProtocol::Responses,
            "gpt-6.1-sol",
            true,
            StreamStart::Immediate,
            Arc::new(RequestTelemetry::new()),
            &mut None,
            &mut ConnectionGuard::new(Connections::new()),
        ),
    )
    .await
    .expect("应立即交出流式响应")
    .unwrap();
    let NativeBody::Stream(mut stream) = output.body else {
        panic!("expected Stream");
    };
    let head = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(head.as_ref(), first.as_bytes());
}

#[tokio::test]
async fn data_only_sse_with_heartbeat_and_bom_without_header_is_detected() {
    let wire = "\u{feff}: keepalive\r\n\r\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_2\",\"model\":\"wire\",\"status\":\"in_progress\",\"output\":[]}}\r\n\r\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_2\",\"model\":\"wire\",\"status\":\"completed\",\"output\":[]}}\r\n\r\n";
    let response: reqwest::Response = axum::http::Response::builder()
        .status(200)
        .body(reqwest::Body::wrap_stream(source(chunks(wire, 3))))
        .unwrap()
        .into();
    let output = receive(
        response,
        WireProtocol::Responses,
        "wire",
        false,
        StreamStart::Immediate,
        Arc::new(RequestTelemetry::new()),
        &mut None,
        &mut ConnectionGuard::new(Connections::new()),
    )
    .await
    .unwrap();
    let NativeBody::Json(body) = output.body else {
        panic!("expected JSON");
    };
    assert_eq!(body["id"], "resp_2");
}

#[tokio::test]
async fn non_sse_html_and_empty_200_return_502_with_content_type_and_keep_capture() {
    let html = "<!DOCTYPE html><html><body>challenge</body></html>";
    for (ct, expected_ct) in [(Some("text/html; charset=utf-8"), "text/html; charset=utf-8"), (None, "(未返回)")] {
        let mut builder = axum::http::Response::builder().status(200);
        if let Some(ct) = ct {
            builder = builder.header("content-type", ct);
        }
        let response: reqwest::Response = builder.body(html).unwrap().into();
        let telemetry = Arc::new(RequestTelemetry::new());
        let capture = Arc::new(TrafficCapture::begin("html-200"));
        telemetry.set_capture(capture.clone());
        let error = receive(
            response,
            WireProtocol::Responses,
            "gpt-6.1-sol",
            true,
            StreamStart::Immediate,
            telemetry,
            &mut None,
            &mut ConnectionGuard::new(Connections::new()),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.status_code, 502);
        assert!(error.message.contains(expected_ct), "{}", error.message);
        assert_eq!(capture.captured_body(), if ct.is_some() { "[redacted]" } else { html });
    }

    let response: reqwest::Response = axum::http::Response::builder()
        .status(200)
        .body("")
        .unwrap()
        .into();
    let error = receive(
        response,
        WireProtocol::Responses,
        "gpt-6.1-sol",
        true,
        StreamStart::Immediate,
        Arc::new(RequestTelemetry::new()),
        &mut None,
        &mut ConnectionGuard::new(Connections::new()),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.status_code, 502);
    assert!(error.message.contains("上游原生响应为空"), "{}", error.message);
    assert!(error.message.contains("(未返回)"), "{}", error.message);
}

#[tokio::test]
async fn gemini_native_stream_preserves_trailing_usage_and_emits_no_event_line() {
    let text = concat!(
        ": keepalive\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hi\"}]},\"index\":0}],\"modelVersion\":\"gemini-2.5-pro-001\"}\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"!\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"modelVersion\":\"gemini-2.5-pro-001\"}\n\n",
        "data: {\"usageMetadata\":{\"promptTokenCount\":25,\"candidatesTokenCount\":10,\"thoughtsTokenCount\":5,\"totalTokenCount\":40,\"cachedContentTokenCount\":8}}\n\n"
    );
    let telemetry = Arc::new(RequestTelemetry::new());
    let output = String::from_utf8(
        drain(stream_with(
            source(chunks(text, 17)),
            WireProtocol::Gemini,
            "my-gemini-alias",
            telemetry.clone(),
        ))
        .await,
    )
    .unwrap();
    assert!(!output.contains("event:"), "Gemini 原生 SSE 不得补写 event: 行");
    assert!(!output.contains(": keepalive"), "Gemini 原生 SSE 不得透传保活注释行");
    assert!(output.contains("\"modelVersion\":\"my-gemini-alias\""));
    assert!(output.contains("\"totalTokenCount\":40"), "不得在 finishReason 后截断尾随 usageMetadata");
    let snap = telemetry.snapshot();
    assert_eq!(snap.prompt_tokens, 25);
    assert_eq!(snap.completion_tokens, 15);
    assert_eq!(snap.total_tokens, 40);
    assert_eq!(snap.cache_read_tokens, 8);
    assert!(snap.error.is_none(), "{:?}", snap.error);
}

#[tokio::test]
async fn gemini_native_stream_finishes_cleanly_after_terminal_grace_with_trailing_usage_and_keepalives() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let telemetry = Arc::new(RequestTelemetry::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, io::Error>>();
    struct DropWatch {
        rx: tokio::sync::mpsc::UnboundedReceiver<Result<Bytes, io::Error>>,
        dropped: Arc<AtomicBool>,
    }
    impl Stream for DropWatch {
        type Item = Result<Bytes, io::Error>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.rx.poll_recv(cx)
        }
    }
    impl Drop for DropWatch {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    let sender = tokio::spawn(async move {
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hi\"}]},\"index\":0}],\"modelVersion\":\"gemini-2.5-pro\"}\n\n",
        )));
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"!\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"modelVersion\":\"gemini-2.5-pro\"}\n\n",
        )));
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = tx.send(Ok(Bytes::from_static(
            b"data: {\"usageMetadata\":{\"promptTokenCount\":25,\"candidatesTokenCount\":10,\"thoughtsTokenCount\":5,\"totalTokenCount\":40,\"cachedContentTokenCount\":8}}\n\n",
        )));
        // 发完 finishReason + 晚到 usageMetadata 后持续心跳永不关流
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(12)).await;
            if tx.send(Ok(Bytes::from_static(b": keepalive\n\n"))).is_err() {
                break;
            }
        }
    });

    let guarded = stall::idle_guard(
        Box::pin(DropWatch { rx, dropped: dropped.clone() }),
        Duration::from_secs(60),
    );
    let stream = stream_with(guarded, WireProtocol::Gemini, "my-gemini-alias", telemetry.clone())
        .with_terminal_grace(Duration::from_millis(100));

    let output = String::from_utf8(
        tokio::time::timeout(Duration::from_millis(800), drain(stream))
            .await
            .expect("终态宽限期到期后应立即正常收口"),
    )
    .unwrap();
    sender.abort();

    assert!(output.contains("\"modelVersion\":\"my-gemini-alias\""), "模型别名应回写: {output}");
    assert!(output.contains("\"totalTokenCount\":40"), "应保留宽限期内晚到的 usageMetadata: {output}");
    assert!(!output.contains(": keepalive"), "不应透传心跳注释: {output}");
    assert!(!output.contains("\"error\""), "不应追加错误帧: {output}");
    assert!(dropped.load(Ordering::SeqCst), "宽限期到期后应立刻释放上游流");
    let snap = telemetry.snapshot();
    assert!(snap.error.is_none(), "不应写入 telemetry.error: {:?}", snap.error);
    assert_eq!(
        (snap.prompt_tokens, snap.completion_tokens, snap.total_tokens, snap.cache_read_tokens),
        (25, 15, 40, 8)
    );
}

#[tokio::test]
async fn gemini_native_stream_exempts_post_terminal_idle_timeout() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, io::Error>>();
    let _keep_open = tx.clone();
    let _ = tx.send(Ok(Bytes::from_static(
        b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":8,\"totalTokenCount\":20}}\n\n",
    )));
    let upstream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    // 空闲超时短于终态宽限期：收到 IDLE_TIMEOUT_PREFIX 时应豁免并按正常收口
    let guarded = stall::idle_guard(Box::pin(upstream), Duration::from_millis(30));
    let stream = stream_with(guarded, WireProtocol::Gemini, "gemini", telemetry.clone())
        .with_terminal_grace(Duration::from_secs(5));

    let output = String::from_utf8(
        tokio::time::timeout(Duration::from_millis(600), drain(stream))
            .await
            .expect("终态后触发空闲超时应立即按正常收口"),
    )
    .unwrap();
    assert!(output.contains("\"finishReason\":\"STOP\""), "正常内容应保留: {output}");
    assert!(!output.contains(stall::IDLE_TIMEOUT_PREFIX), "终态后的空闲超时不得追加错误帧: {output}");
    let snap = telemetry.snapshot();
    assert!(snap.error.is_none(), "不应写入错误: {:?}", snap.error);
    assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (12, 8, 20));
}

#[tokio::test]
async fn gemini_native_stream_still_fails_on_pre_terminal_idle_timeout() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, io::Error>>();
    let _keep_open = tx.clone();
    let _ = tx.send(Ok(Bytes::from_static(
        b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"half\"}]},\"index\":0}]}\n\n",
    )));
    let upstream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let guarded = stall::idle_guard(Box::pin(upstream), Duration::from_millis(30));
    let stream = stream_with(guarded, WireProtocol::Gemini, "gemini", telemetry.clone())
        .with_terminal_grace(Duration::from_millis(100));

    let output = String::from_utf8(
        tokio::time::timeout(Duration::from_millis(600), drain(stream))
            .await
            .expect("未到终态的静默超时应在设定窗口内结束"),
    )
    .unwrap();
    assert!(output.contains(stall::IDLE_TIMEOUT_PREFIX), "未到终态的静默超时必须正常报错: {output}");
    assert!(
        telemetry
            .snapshot()
            .error
            .as_deref()
            .is_some_and(|msg| msg.starts_with(stall::IDLE_TIMEOUT_PREFIX)),
        "未到终态的空闲超时应记入 telemetry.error"
    );
}
