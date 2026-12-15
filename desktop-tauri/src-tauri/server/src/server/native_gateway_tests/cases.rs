use super::*;

fn native_request(model: &str, stream: bool) -> Value {
    json!({"model":model,"stream":stream,"max_tokens":512,"thinking":{"type":"adaptive","display":"omitted"},
        "output_config":{"effort":"max","format":{"type":"json_schema","schema":{"type":"object"}}},
        "system":[{"type":"text","text":"You are Claude Code, Anthropic's official CLI for Claude","cache_control":{"type":"ephemeral"}}],
        "tools":[{"name":"read","input_schema":{"type":"object"},"cache_control":{"type":"ephemeral"}}],
        "messages":[
            {"role":"user","content":"hi"},
            {"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"history-signed+/=="},
                {"type":"redacted_thinking","data":"history-opaque"},{"type":"text","text":"previous"}]},
            {"role":"user","content":[{"type":"text","text":"继续"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}}]}
        ],"future_parameter":{"keep":true}})
}

fn message(model: &str) -> Value {
    json!({"type":"message","id":"msg_upstream","model":model,"role":"assistant","content":[
        {"type":"thinking","thinking":"","signature":"response-signed+/=="},
        {"type":"text","text":"ok"}],"stop_reason":"end_turn","stop_sequence":null,
        "usage":{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":30,"output_tokens":8},
        "future_response":{"keep":true}})
}

fn sse(kind: &str, mut value: Value) -> String {
    value["type"] = kind.into();
    format!("event: {kind}\ndata: {value}\n\n")
}

fn message_stream(model: &str) -> String {
    let mut start = message(model);
    start["content"] = json!([]);
    start["usage"]["output_tokens"] = 0.into();
    [sse("message_start", json!({"message":start})),
        sse("content_block_start", json!({"index":0,"content_block":{"type":"thinking","thinking":"","signature":""}})),
        sse("content_block_delta", json!({"index":0,"delta":{"type":"signature_delta","signature":"response-signed+/=="}})),
        sse("content_block_stop", json!({"index":0})),
        sse("content_block_start", json!({"index":1,"content_block":{"type":"text","text":""}})),
        sse("content_block_delta", json!({"index":1,"delta":{"type":"text_delta","text":"ok"}})),
        sse("content_block_stop", json!({"index":1})),
        sse("message_delta", json!({"delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":8}})),
        sse("message_stop", json!({}))].concat()
}

fn chat_stream(model: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"id":"chat_1","object":"chat.completion.chunk","model":model,"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":null}]}),
        json!({"id":"chat_1","object":"chat.completion.chunk","model":model,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}})
    )
}

#[test]
fn local_agent_snapshots_and_validation_use_the_listener_scheme() {
    crate::test_support::isolated(
        concat!(module_path!(), "::local_agent_snapshots_and_validation_use_the_listener_scheme"),
        || {
            std::env::set_var("AGENT2API_TLS_CERT", "local-cert.pem");
            std::env::set_var("AGENT2API_TLS_KEY", "local-key.pem");
            let mut h = Harness::new();
            h.state.port = 8443;
            h.state.panel_port = Some(8444);
            core::agents::with_local_gateway(&h.state, || {
                let gateway = core::agents::local_gateway_context(h.state.port);
                assert_eq!(gateway.base_url, "https://127.0.0.1:8443");
                assert!(core::agents::is_gateway("https://localhost:8443/v1", &gateway.base_url));
                assert!(!core::agents::is_gateway("http://localhost:8443/v1", &gateway.base_url));
            });
            h.state.local_panel = true;
            core::agents::with_local_gateway(&h.state, || {
                assert_eq!(core::agents::local_gateway_context(8443).base_url, "http://127.0.0.1:8443");
            });
        },
    );
}

#[test]
fn vision_uses_local_gateway_and_configured_key_without_a_listener() {
    crate::test_support::isolated(
        concat!(module_path!(), "::vision_uses_local_gateway_and_configured_key_without_a_listener"),
        || {
            crate::test_support::runtime().block_on(async {
                let h = Harness::new();
                let upstream = Mock::new().await;
                let provider = "custom-vision";
                let model = "vision-local";
                h.provider(provider, "chat_completions", &upstream, json!([{"id":model}]), json!([]));
                h.key("vision-admin", &[], &[]);
                h.key("vision-internal", &[provider], &[model]);
                h.key("vision-restricted", &[provider], &["different-model"]);
                let configure = |key: &str| {
                    core::tool_services::save_vision_config(core::tool_services::VisionConfig {
                        provider: provider.into(),
                        upstream_model: model.into(),
                        downstream_model: model.into(),
                        api_key_id: key.into(),
                        ..Default::default()
                    }).unwrap();
                };
                let panel = http::panel_router(h.state.clone());
                let test_path = "/api/tools/vision/config/test";
                configure("vision-restricted");
                let (_, result) = request_json(&panel, "POST", test_path, "vision-admin", None).await;
                assert_eq!(result["data"]["success"], false, "{result}");
                assert_eq!(upstream.count(), 0);

                configure("vision-internal");
                upstream.push(Reply::sse(chat_stream(model)));
                let (_, result) = request_json(&panel, "POST", test_path, "vision-admin", None).await;
                assert_eq!(result["data"]["reply"], "ok", "{result}");

                core::tool_services::set_enabled("vision", "mcp", true).unwrap();
                upstream.push(Reply::sse(chat_stream(model)));
                let call = json!({
                    "jsonrpc":"2.0", "id":1, "method":"tools/call",
                    "params":{"name":"image_analyze","arguments":{
                        "prompt":"read", "images":["data:image/png;base64,AA=="]
                    }}
                });
                let (status, _, bytes) = h.call_headers("/mcp/vision", "vision-admin", call,
                    &[("host", "unreachable.invalid"), ("x-forwarded-proto", "https")]).await;
                let result: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(status, StatusCode::OK, "{result}");
                assert_eq!(result["result"]["structuredContent"]["reply"], "ok", "{result}");
                assert_eq!(upstream.count(), 2);
                assert_eq!(upstream.last().body["model"], model);
            });
        },
    );
}

#[test]
fn routing_aliases_preserve_specialized_endpoints_and_key_scopes() {
    crate::test_support::isolated(
        concat!(module_path!(), "::routing_aliases_preserve_specialized_endpoints_and_key_scopes"),
        || {
            crate::test_support::runtime().block_on(async {
                let h = Harness::new();
                let chat = Mock::new().await;
                let specialized = Mock::new().await;
                let provider = "custom-alias-chat";
                let account = h.provider(
                    provider, "chat_completions", &chat,
                    json!([{"id":"suite-chat"}]), json!([]),
                );
                h.state.store().plugin_upsert_account_with_source(
                    "alias-image-fixture", "codex-subscription", "Image fixture",
                    &json!({"accessToken":"fixture-token","accountId":"alias-image-fixture"}),
                    &json!({}), false, "builtin",
                ).unwrap();
                h.provider("custom-alias-embed", "embeddings", &specialized, json!([{"id":"suite-embed"}]), json!([]));
                h.provider("custom-alias-rank", "rerank", &specialized, json!([{"id":"suite-rank"}]), json!([]));
                h.provider("custom-alias-decision", "decisions", &specialized, json!([{"id":"suite-decision"}]), json!([]));
                assert!(config::update_raw_field("routingProfiles", json!({
                    "models": { "suite-chat": {"strategy":"order"} },
                    "groups": { "pool": {
                        "id":"pool", "name":"Pool", "model":"chat-pool", "strategy":"rotate", "sticky":"off",
                        "matchers":[{"mode":"prefix","pattern":"suite-"}, {"mode":"prefix","pattern":"gpt-image"}, {"mode":"exact","pattern":"chat-alias"}],
                        "members":[{"id":"chat","provider":provider,"model":"suite-chat","included":true,"accounts":[account]}]
                    }}
                })));

                let admin = "alias-regression-admin";
                let scoped = "alias-regression-scoped";
                h.key(admin, &[], &[]);
                h.key(scoped, &[provider], &["chat-alias", "chat-pool"]);
                h.key("alias-only", &[provider], &["chat-alias"]);
                h.key("group-only", &[provider], &["chat-pool"]);
                h.key("wrong-provider", &["custom-alias-embed"], &["chat-alias", "chat-pool"]);
                h.key("image-no-provider", &[provider], &["gpt-image-2"]);
                h.key("bound-group", &[provider], &[]);
                h.key("wrong-bound-group", &[provider], &[]);
                let mut keys = config::current().raw()["apiKeys"].as_array().unwrap().clone();
                for key in &mut keys {
                    match key["id"].as_str() {
                        Some("bound-group") => key["allowedRoutingGroups"] = json!(["pool"]),
                        Some("wrong-bound-group") => key["allowedRoutingGroups"] = json!(["other-pool"]),
                        _ => {},
                    }
                }
                config::replace_api_keys(json!(keys));

                let management = http::router(h.state.clone());
                let (status, keys) = request_json(&management, "GET", "/api/keys", admin, None).await;
                assert_eq!(status, StatusCode::OK, "{keys}");
                let choices = keys["data"]["modelsByProvider"][provider].as_array().unwrap();
                assert!(choices.contains(&json!("chat-alias")));
                assert!(choices.contains(&json!("chat-pool")));
                assert!(!choices.contains(&json!("suite-")));

                let (status, parallel) = request_json(&management, "GET", "/api/routing/parallel", admin, None).await;
                assert_eq!(status, StatusCode::OK, "{parallel}");
                let targets = parallel["data"]["targets"].as_array().unwrap();
                assert!(targets.iter().any(|target| target["id"] == "group:pool"));
                assert!(!targets.iter().any(|target| target["id"] == "model:suite-chat"));

                let (status, models) = request_json(&h.router, "GET", "/v1/models", admin, None).await;
                assert_eq!(status, StatusCode::OK, "{models}");
                let models = models["data"].as_array().unwrap();
                for (id, kind) in [("gpt-image-2", "image"), ("suite-embed", "embedding"), ("suite-rank", "rerank"), ("suite-decision", "decision")] {
                    assert!(models.iter().any(|model| model["id"] == id && model["kind"] == kind), "{id}: {models:?}");
                }
                let (status, models) = request_json(&h.router, "GET", "/v1/models", "alias-only", None).await;
                assert_eq!(status, StatusCode::OK, "{models}");
                assert!(models["data"].as_array().unwrap().is_empty());
                let (status, models) = request_json(&h.router, "GET", "/v1/models", "bound-group", None).await;
                assert_eq!(status, StatusCode::OK, "{models}");
                for model in ["chat-pool", "chat-alias"] {
                    assert!(models["data"].as_array().unwrap().iter().any(|item| item["id"] == model), "{models}");
                }

                let chat_request = json!({"model":"chat-alias","messages":[{"role":"user","content":"hello"}]});
                for key in ["alias-only", "group-only", "wrong-provider", "wrong-bound-group"] {
                    let (status, _, body) = h.call("/v1/chat/completions", key, chat_request.clone()).await;
                    assert!(status.is_client_error(), "{key}: {status}, {}", String::from_utf8_lossy(&body));
                }
                assert_eq!(chat.count(), 0, "denied requests must not reach the upstream");
                for key in [scoped, "bound-group"] {
                    chat.push(Reply::sse(chat_stream("suite-chat")));
                    let (status, _, body) = h.call("/v1/chat/completions", key, chat_request.clone()).await;
                    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
                    assert_eq!(chat.last().body["model"], "suite-chat");
                }

                let mut decision_request = json!({"model":"suite-decision"});
                assert_eq!(crate::server::api::pipeline::resolve_decision_model(&h.state, &mut decision_request, None).unwrap(), "suite-decision");

                for model in ["chat-pool", "chat-alias"] {
                    let (status, body) = request_json(&h.router, "POST", "/v1/images/generations", admin,
                        Some(json!({"model":model,"prompt":"fixture"}))).await;
                    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                    assert!(body["error"]["message"].as_str().unwrap().contains("对话路由组不能用于图片生成"), "{body}");
                }
                // Key 明确没有生图提供商权限，验证请求走到生图能力筛选且不会访问外部服务。
                let (status, body) = request_json(&h.router, "POST", "/v1/images/generations", "image-no-provider",
                    Some(json!({"model":"gpt-image-2","prompt":"fixture"}))).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(body["error"]["code"], "image_generation_not_supported", "{body}");

                specialized.push(Reply::json(json!({
                    "object":"list","model":"suite-embed",
                    "data":[{"object":"embedding","index":0,"embedding":[0.1]}],
                    "usage":{"prompt_tokens":1,"total_tokens":1}
                })));
                let (status, body) = request_json(&h.router, "POST", "/v1/embeddings", admin,
                    Some(json!({"model":"suite-embed","input":"hello"}))).await;
                assert_eq!(status, StatusCode::OK, "{body}");
                assert_eq!(specialized.last().path, "/v1/embeddings");
                assert_eq!(specialized.last().body["model"], "suite-embed");

                specialized.push(Reply::json(json!({"results":[{"index":0,"relevance_score":0.9}]})));
                let (status, body) = request_json(&h.router, "POST", "/v1/rerank", admin,
                    Some(json!({"model":"suite-rank","query":"hello","documents":["hello"]}))).await;
                assert_eq!(status, StatusCode::OK, "{body}");
                assert_eq!(specialized.last().path, "/v1/rerank");
                assert_eq!(specialized.last().body["model"], "suite-rank");
            });
        },
    );
}

pub(super) async fn run(h: &Harness) {
    config::set_retry(config::RetryPatch {
        count: Some(0),
        account_switch_count: Some(1),
        ..Default::default()
    });
    let anthropic = Mock::new().await;
    h.provider(
        "custom-native-anthropic",
        "anthropic",
        &anthropic,
        json!([
        {"id":"claude-opus-5-5","enabled":true}, {"id":"claude-opus-4-6","enabled":true},
        {"id":"claude-sonnet-4-5","enabled":true}]),
        json!([
        {"alias":"native-alias","target":"claude-opus-5-5","enabled":true},
        {"alias":"bound-alias","target":"claude-opus-5-5","enabled":true,"reasoning":"medium"}]),
    );
    h.key("key-anthropic-tests", &["custom-native-anthropic"], &[]);
    let key = "key-anthropic-tests";
    let request = native_request("native-alias", false);
    config::set_sanitize_fingerprints(true);
    anthropic.push(Reply::json(message("claude-opus-5-5")));
    let (status, headers, bytes) = h
        .call_headers(
            "/v1/messages",
            key,
            request.clone(),
            &[
                ("anthropic-version", "2023-06-01"),
                ("anthropic-beta", "test-feature-1,test-feature-2"),
                ("authorization", "Bearer must-not-leak"),
                ("cookie", "must-not-leak=1"),
            ],
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let received = anthropic.last();
    assert_eq!(received.path, "/anthropic/v1/messages");
    assert_eq!(received.body["model"], "claude-opus-5-5");
    for key in [
        "thinking",
        "output_config",
        "system",
        "tools",
        "messages",
        "future_parameter",
    ] {
        assert_eq!(received.body[key], request[key], "{key}");
    }
    assert_eq!(received.body["stream"], false);
    assert_eq!(
        received.headers["x-api-key"],
        "upstream-custom-native-anthropic"
    );
    assert_eq!(
        received.headers["anthropic-beta"],
        "test-feature-1,test-feature-2"
    );
    assert!(!received.headers.contains_key("authorization"));
    assert!(!received.headers.contains_key("cookie"));
    assert_eq!(headers["request-id"], "native-upstream-1");
    assert!(!headers.contains_key("set-cookie"));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["model"], "native-alias");
    assert_eq!(body["content"], message("claude-opus-5-5")["content"]);
    assert_eq!(body["future_response"], json!({"keep":true}));
    let row = h
        .rows()
        .into_iter()
        .find(|row| row["model"] == "native-alias")
        .unwrap();
    assert_eq!(row["promptTokens"], 60, "{row}");
    assert_eq!(row["totalTokens"], 68);
    assert!(row["error"].is_null(), "{row}");
    assert!(h.state.upstream().connections().snapshot().is_empty());

    for stream in [true, false] {
        anthropic.push(Reply::sse(message_stream("claude-opus-5-5")));
        let (status, _, bytes) = h
            .call("/v1/messages", key, native_request("native-alias", stream))
            .await;
        assert_eq!(status, StatusCode::OK);
        if stream {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.contains("response-signed+/=="));
            assert!(text.contains("event: message_stop\n"));
            assert!(!text.contains("[DONE]"));
        } else {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["content"], message("claude-opus-5-5")["content"]);
        }
        assert!(h.state.upstream().connections().snapshot().is_empty());
    }

    let mut legacy = native_request("claude-opus-5-5", false);
    legacy["thinking"] = json!({"type":"enabled","budget_tokens":1024});
    legacy.as_object_mut().unwrap().remove("output_config");
    legacy["reasoning_effort"] = "medium".into();
    legacy["max_tokens"] = 16.into();
    anthropic.push(Reply::json(message("claude-opus-5-5")));
    assert_eq!(
        h.call("/v1/messages", key, legacy.clone()).await.0,
        StatusCode::OK
    );
    let received = anthropic.last();
    assert_eq!(received.body["thinking"]["type"], "adaptive");
    assert!(received.body["thinking"].get("budget_tokens").is_none());
    assert!(received.body.get("reasoning_effort").is_none());
    assert_eq!(received.body["output_config"]["effort"], "medium");
    assert_eq!(received.body["messages"], legacy["messages"]);
    assert_eq!(received.body["max_tokens"], 16);

    anthropic.push(Reply::json(message("claude-opus-5-5")));
    assert_eq!(
        h.call("/v1/messages", key, native_request("bound-alias", false))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(anthropic.last().body["output_config"]["effort"], "medium");
    assert_eq!(anthropic.last().body["thinking"]["type"], "adaptive");

    for model in ["claude-opus-4-6", "claude-sonnet-4-5"] {
        let mut old = native_request(model, false);
        old["thinking"] = json!({"type":"enabled","budget_tokens":1024});
        old.as_object_mut().unwrap().remove("output_config");
        anthropic.push(Reply::json(message(model)));
        assert_eq!(
            h.call("/v1/messages", key, old.clone()).await.0,
            StatusCode::OK
        );
        assert_eq!(anthropic.last().body["thinking"], old["thinking"]);
    }

    let before = anthropic.count();
    assert_eq!(
        h.call(
            "/v1/messages",
            "invalid-key",
            native_request("native-alias", false)
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    h.key(
        "key-restricted-tests",
        &["custom-native-anthropic"],
        &["different-model"],
    );
    assert_eq!(
        h.call(
            "/v1/messages",
            "key-restricted-tests",
            native_request("native-alias", false)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(anthropic.count(), before);

    let raw_error = json!({"type":"error","error":{"type":"invalid_request_error","message":"original detail","parameter":"thinking"},"request_id":"upstream-error"});
    anthropic.push(Reply::failure(400, raw_error.clone()));
    let (status, headers, bytes) = h
        .call("/v1/messages", key, native_request("native-alias", false))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), raw_error);
    assert_eq!(headers["retry-after"], "2");

    config::set_sanitize_fingerprints(false);
    let chat = Mock::new().await;
    h.provider(
        "custom-native-chat",
        "chat_completions",
        &chat,
        json!([
        {"id":"test-chat","enabled":true},{"id":"fallback-model","enabled":true}]),
        json!([]),
    );
    h.key("key-chat-tests", &["custom-native-chat"], &[]);
    chat.push(Reply::sse(chat_stream("test-chat")));
    let (status, _, bytes) = h
        .call(
            "/v1/messages",
            "key-chat-tests",
            native_request("test-chat", true),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(chat.last().path, "/v1/chat/completions");
    assert_eq!(chat.last().body["reasoning_effort"], "max");
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("event: message_stop"));
    chat.push(Reply::sse(chat_stream("test-chat")));
    let (status, _, bytes) = h
        .call(
            "/v1/chat/completions",
            "key-chat-tests",
            json!({"model":"test-chat","stream":true,"messages":[{"role":"user","content":"hi"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8(bytes).unwrap().contains("[DONE]"));

    anthropic.push(Reply::sse(message_stream("claude-opus-5-5")));
    let (status,_,bytes) = h.call("/v1/chat/completions",key,json!({"model":"native-alias","stream":true,"reasoning_effort":"max","messages":[{"role":"user","content":"hi"}]})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(anthropic.last().body["thinking"]["type"], "adaptive");
    assert_eq!(anthropic.last().body["output_config"]["effort"], "max");
    assert!(String::from_utf8(bytes).unwrap().contains("[DONE]"));

    responses(h).await;
    failover(h).await;
    assert!(h.state.upstream().connections().snapshot().is_empty());
    assert!(h.rows().iter().all(|row| row["status"] != 0));
}

async fn responses(h: &Harness) {
    let mock = Mock::new().await;
    h.provider(
        "custom-native-responses",
        "responses",
        &mock,
        json!([{"id":"test-responses","enabled":true}]),
        json!([]),
    );
    h.key("key-responses-tests", &["custom-native-responses"], &[]);
    let request = json!({"model":"test-responses","stream":false,"input":[{"role":"user","content":"hi"}],
        "previous_response_id":"resp_previous","store":true,"reasoning":{"effort":"high","summary":"auto"},
        "tools":[{"type":"custom","name":"apply_patch","format":{"type":"text"}}],"future":{"keep":true}});
    let answer = json!({"id":"resp_next","object":"response","status":"completed","model":"test-responses","output":[{"type":"reasoning","encrypted_content":"opaque"}],
        "usage":{"input_tokens":25,"output_tokens":4,"total_tokens":29},"future":{"keep":true}});
    mock.push(Reply::json(answer.clone()));
    let (status, _, bytes) = h
        .call_headers(
            "/v1/responses",
            "key-responses-tests",
            request.clone(),
            &[("openai-beta", "responses-test")],
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(mock.last().body, request);
    assert_eq!(
        mock.last().headers["authorization"],
        "Bearer upstream-custom-native-responses"
    );
    assert!(!mock.last().headers.contains_key("x-api-key"));
    assert_eq!(mock.last().headers["openai-beta"], "responses-test");
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), answer);
    let text = sse(
        "response.created",
        json!({"sequence_number":0,"response":{"id":"resp_next","model":"test-responses","status":"in_progress"}}),
    ) + &sse(
        "response.completed",
        json!({"sequence_number":1,"response":answer}),
    );
    mock.push(Reply::sse(text.clone()));
    let mut stream = request.clone();
    stream["stream"] = true.into();
    let (status, _, bytes) = h.call("/v1/responses", "key-responses-tests", stream).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, text.as_bytes());
    mock.push(Reply::sse(text));
    assert_eq!(
        h.call("/v1/responses", "key-responses-tests", request)
            .await
            .0,
        StatusCode::OK
    );
    let before = mock.count();
    let (status, _, _) = h
        .call(
            "/v1/responses",
            "key-chat-tests",
            json!({"model":"test-chat","input":"hi","previous_response_id":"resp_previous"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(mock.count(), before);
}

async fn failover(h: &Harness) {
    let first = Mock::new().await;
    let second = Mock::new().await;
    let account = h.provider(
        "custom-native-fail-first",
        "anthropic",
        &first,
        json!([{ "id":"fallback-model","enabled":true }]),
        json!([]),
    );
    h.provider(
        "custom-native-fail-second",
        "chat_completions",
        &second,
        json!([{ "id":"fallback-model","enabled":true }]),
        json!([]),
    );
    h.key(
        "key-failover-tests",
        &["custom-native-fail-first", "custom-native-fail-second"],
        &[],
    );
    first.push(Reply::failure(
        429,
        json!({"type":"error","error":{"type":"rate_limit_error","message":"rate limited"}}),
    ));
    second.push(Reply::sse(chat_stream("fallback-model")));
    let (status, _, bytes) = h
        .call(
            "/v1/messages",
            "key-failover-tests",
            native_request("fallback-model", true),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(first.count(), 1);
    assert_eq!(second.count(), 1);
    assert_eq!(first.last().body["thinking"]["type"], "adaptive");
    assert_eq!(second.last().body["reasoning_effort"], "max");
    let rows = h.rows();
    let row = rows
        .iter()
        .find(|row| row["model"] == "fallback-model")
        .unwrap();
    assert_eq!(row["attempts"], 2, "{row}");
    assert!(row["error"].is_null(), "{row}");
    let stored = h
        .state
        .store()
        .with_lock(|guard| h.state.store().load_locked(guard));
    let record = stored
        .accounts
        .iter()
        .find(|record| record.id() == account)
        .unwrap();
    let limits = record.get("rateLimits").cloned().unwrap_or(Value::Null);
    assert!(
        limits.get("fallback-model").is_some(),
        "stored rate limits: {limits}"
    );
    let accounts = h.state.store().list_accounts();
    let limited = accounts["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == account)
        .unwrap();
    assert_eq!(
        limited["rateLimits"], limits,
        "public account must include stored rate limits"
    );
    assert_eq!(
        h.state.store().route_account(&account).unwrap()["rateLimits"],
        limits
    );

    second.push(Reply::sse(chat_stream("fallback-model")));
    assert_eq!(
        h.call(
            "/v1/messages",
            "key-failover-tests",
            native_request("fallback-model", true)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        first.count(),
        1,
        "a cooling account must not receive another request"
    );
    assert_eq!(second.count(), 2);

    assert!(h.state.store().clear_rate_limit(&account, "fallback-model"));
    assert!(
        h.state.store().route_account(&account).unwrap()["rateLimits"]
            .get("fallback-model")
            .is_none()
    );
    first.push(Reply::sse(message_stream("fallback-model")));
    assert_eq!(
        h.call(
            "/v1/messages",
            "key-failover-tests",
            native_request("fallback-model", true)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        first.count(),
        2,
        "clearing the limit must make the account eligible again"
    );
    assert_eq!(second.count(), 2);
}

pub(super) async fn run_gemini(h: &Harness) {
    config::set_retry(config::RetryPatch {
        count: Some(0),
        account_switch_count: Some(0),
        ..Default::default()
    });
    let gemini_mock = Mock::new().await;
    let chat_mock = Mock::new().await;
    h.provider(
        "custom-native-gemini",
        "gemini",
        &gemini_mock,
        json!([{"id": "gemini-2.5-pro", "enabled": true}]),
        json!([]),
    );
    h.provider(
        "custom-chat-bridge",
        "chat_completions",
        &chat_mock,
        json!([{"id": "gpt-chat", "enabled": true}]),
        json!([]),
    );
    let key = "key-gemini-e2e";
    h.key(key, &["custom-native-gemini", "custom-chat-bridge"], &[]);

    // 1. GET /v1beta/models & GET /v1beta/models/{*spec}（含 models/ 前缀剥离）
    let (status, _, bytes) = h.call_raw("GET", "/v1beta/models", None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_slice(&bytes).unwrap();
    let models = list["models"].as_array().unwrap();
    assert!(models.iter().any(|m| m["name"] == "models/gemini-2.5-pro" && m["baseModelId"] == "gemini-2.5-pro"));

    for path in ["/v1beta/models/gemini-2.5-pro", "/v1beta/models/models/gemini-2.5-pro"] {
        let (status, _, bytes) = h.call_raw("GET", path, None, &[("x-goog-api-key", key)]).await;
        assert_eq!(status, StatusCode::OK, "path={path}");
        let item: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(item["name"], "models/gemini-2.5-pro");
        assert_eq!(item["baseModelId"], "gemini-2.5-pro");
    }

    // 2. 原生非流式 :generateContent（校验无顶层 model、x-goog-api-key 头、无出站 ?key=、签名保留）
    gemini_mock.push(Reply::json(json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [
                    { "text": "thinking", "thought": true },
                    { "functionCall": { "name": "ping", "args": { "x": 1 } }, "thoughtSignature": "sig_resp_1" }
                ]
            },
            "finishReason": "STOP",
            "index": 0
        }],
        "usageMetadata": { "promptTokenCount": 11, "candidatesTokenCount": 7, "thoughtsTokenCount": 3, "totalTokenCount": 21 },
        "modelVersion": "gemini-2.5-pro-001"
    })));
    let req_body = json!({
        "systemInstruction": { "parts": [{ "text": "Be helpful" }] },
        "contents": [{ "role": "user", "parts": [{ "text": "call ping" }] }]
    });
    let (status, _, bytes) = h
        .call_raw(
            "POST",
            "/v1beta/models/gemini-2.5-pro:generateContent",
            Some(req_body.clone()),
            &[("x-goog-api-key", key)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let resp: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp["candidates"][0]["content"]["parts"][1]["thoughtSignature"], "sig_resp_1");
    assert_eq!(resp["modelVersion"], "gemini-2.5-pro");
    let captured = gemini_mock.last();
    assert_eq!(captured.path, "/v1beta/models/gemini-2.5-pro:generateContent");
    assert!(!captured.query.contains("key="), "出站 URL 严禁携带 ?key=");
    assert_eq!(captured.headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()), Some("upstream-custom-native-gemini"));
    assert!(captured.body.get("model").is_none(), "出站 Gemini 请求体不得包含顶层 model");

    // 3. 原生 SSE 流 :streamGenerateContent?alt=sse（通过 ?key= 鉴权；丢弃保活注释；保留尾随 usageMetadata；无 event: 行）
    let sse_reply = concat!(
        ": keepalive\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello\"}]},\"index\":0}],\"modelVersion\":\"gemini-2.5-pro-001\"}\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\" world\"}]},\"finishReason\":\"STOP\",\"index\":0}]}\n\n",
        "data: {\"usageMetadata\":{\"promptTokenCount\":20,\"candidatesTokenCount\":8,\"totalTokenCount\":28}}\n\n"
    ).to_string();
    gemini_mock.push(Reply::sse(sse_reply.clone()));
    let (status, headers, bytes) = h
        .call_raw(
            "POST",
            &format!("/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse&key={key}"),
            Some(req_body.clone()),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").contains("text/event-stream"));
    let sse_text = String::from_utf8(bytes).unwrap();
    assert!(!sse_text.contains("event:"), "Gemini SSE 不得含 event: 行");
    assert!(!sse_text.contains(": keepalive"), "Gemini SSE 不得含保活注释行");
    assert!(sse_text.contains("\"totalTokenCount\":28"), "不得截断尾随 usageMetadata");
    let captured = gemini_mock.last();
    assert_eq!(captured.path, "/v1beta/models/gemini-2.5-pro:streamGenerateContent");
    assert_eq!(captured.query, "alt=sse");
    assert!(captured.body.get("model").is_none());

    // 4. 原生非 SSE 流式 JSON 数组 :streamGenerateContent（无 alt=sse）
    gemini_mock.push(Reply::sse(sse_reply.clone()));
    let (status, headers, bytes) = h
        .call_raw(
            "POST",
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
            Some(req_body.clone()),
            &[("x-goog-api-key", key)],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").contains("application/json"));
    let arr: Value = serde_json::from_slice(&bytes).expect("valid JSON array stream");
    assert_eq!(arr.as_array().map(Vec::len), Some(3));
    assert_eq!(arr[2]["usageMetadata"]["totalTokenCount"], 28);

    // 5. 跨协议：Chat 入站 -> Gemini 出站
    gemini_mock.push(Reply::sse(sse_reply));
    let (status, _, bytes) = h
        .call(
            "/v1/chat/completions",
            key,
            json!({
                "model": "gemini-2.5-pro",
                "stream": false,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let chat_resp: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(chat_resp["choices"][0]["message"]["content"], "Hello world");
    assert!(gemini_mock.last().body.get("model").is_none(), "跨协议出站 Gemini 体也不得含顶层 model");

    // 6. 跨协议：Gemini 入站 -> Chat 上游
    chat_mock.push(Reply::sse(chat_stream("gpt-chat")));
    let (status, _, bytes) = h
        .call_raw(
            "POST",
            "/v1beta/models/gpt-chat:generateContent",
            Some(req_body),
            &[("x-goog-api-key", key)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let bridged: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(bridged["candidates"][0]["content"]["parts"][0]["text"], "ok");
    assert_eq!(bridged["candidates"][0]["finishReason"], "STOP");
    assert_eq!(bridged["usageMetadata"]["totalTokenCount"], 4);
}
