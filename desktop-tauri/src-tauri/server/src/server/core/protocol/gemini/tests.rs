use serde_json::{json, Value};

use super::*;
use crate::server::core::protocol::antigravity_signature_cache;
use crate::server::core::protocol::native_tool;
use crate::server::core::protocol::usage::TokenUsage;

#[test]
fn base_url_normalization_and_endpoints() {
    assert_eq!(
        versioned_base_url("https://generativelanguage.googleapis.com"),
        "https://generativelanguage.googleapis.com/v1beta"
    );
    assert_eq!(
        versioned_base_url("https://generativelanguage.googleapis.com/"),
        "https://generativelanguage.googleapis.com/v1beta"
    );
    assert_eq!(
        versioned_base_url("https://generativelanguage.googleapis.com/v1beta/models/"),
        "https://generativelanguage.googleapis.com/v1beta"
    );
    assert_eq!(
        versioned_base_url("https://proxy.example.com/v1"),
        "https://proxy.example.com/v1"
    );
    assert_eq!(
        versioned_base_url("https://proxy.example.com/v1alpha/models"),
        "https://proxy.example.com/v1alpha"
    );
    assert_eq!(
        models_list_url("https://generativelanguage.googleapis.com"),
        "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000"
    );
    assert_eq!(
        endpoint_url(
            "https://generativelanguage.googleapis.com",
            "models/gemini-2.5-pro",
            true,
            "?key_extra=1"
        ),
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse&key_extra=1"
    );
    assert_eq!(
        endpoint_url(
            "https://generativelanguage.googleapis.com/v1",
            "gemini-2.5-pro",
            false,
            "?beta=true"
        ),
        "https://generativelanguage.googleapis.com/v1/models/gemini-2.5-pro:generateContent?beta=true"
    );
}

#[test]
fn parse_upstream_models_strips_prefix_and_filters_generate_content() {
    let payload = json!({
        "models": [
            {
                "name": "models/gemini-2.5-pro",
                "supportedGenerationMethods": ["generateContent", "countTokens"]
            },
            {
                "name": "models/text-embedding-004",
                "supportedGenerationMethods": ["embedContent"]
            },
            {
                "name": "models/gemini-2.5-flash"
            }
        ]
    });
    assert_eq!(
        parse_upstream_models(&payload),
        vec!["gemini-2.5-pro", "gemini-2.5-flash"]
    );
    let relay_payload = json!({
        "data": [{ "id": "gemini-3-pro" }, { "id": "models/gemini-2.5-pro" }]
    });
    assert_eq!(
        parse_upstream_models(&relay_payload),
        vec!["gemini-3-pro", "gemini-2.5-pro"]
    );
}

#[test]
fn inbound_accepts_camel_and_snake_case_and_synthesizes_tool_ids() {
    let body = json!({
        "system_instruction": { "parts": [{ "text": "Be concise." }] },
        "contents": [
            { "role": "user", "parts": [{ "text": "Check weather" }] },
            {
                "role": "model",
                "parts": [
                    { "text": "thinking...", "thought": true },
                    {
                        "function_call": { "name": "get_weather", "args": { "city": "Tokyo" } },
                        "thought_signature": "sig_abc_123"
                    }
                ]
            },
            {
                "role": "model",
                "parts": [{
                    "function_response": {
                        "name": "get_weather",
                        "response": { "temp": 22 },
                        "parts": [{
                            "inline_data": { "mime_type": "image/png", "data": "iVBORw0=" }
                        }]
                    }
                }]
            }
        ],
        "tools": [
            {
                "function_declarations": [{
                    "name": "get_weather",
                    "description": "Get city weather",
                    "parameters": {
                        "type": "OBJECT",
                        "properties": {
                            "city": { "type": "STRING", "nullable": true }
                        },
                        "required": ["city"]
                    }
                }]
            },
            { "googleSearch": {} }
        ],
        "tool_config": {
            "function_calling_config": { "mode": "ANY", "allowed_function_names": ["get_weather"] }
        },
        "generation_config": {
            "max_output_tokens": 1024,
            "temperature": 0.2,
            "thinking_config": { "thinking_level": "HIGH" }
        }
    });

    let chat = chat_from_gemini(&body, "gemini-3-pro").expect("chat_from_gemini");
    assert_eq!(chat["model"], "gemini-3-pro");
    assert_eq!(chat["max_tokens"], 1024);
    assert_eq!(chat["reasoning_effort"], "high");
    assert_eq!(chat["tool_choice"]["function"]["name"], "get_weather");

    let messages = chat["messages"].as_array().expect("messages");
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "Be concise.");
    assert_eq!(messages[1]["role"], "user");
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["reasoning_content"], "thinking...");
    let tc = &messages[2]["tool_calls"][0];
    assert_eq!(tc["id"], "call_gemini_1");
    assert_eq!(tc["extra_content"]["google"]["thought_signature"], "sig_abc_123");

    // 错标为 model 的 functionResponse 必须转为 role:"tool" 且按名称 FIFO 匹配 call_gemini_1
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_call_id"], "call_gemini_1");
    assert_eq!(messages[3]["name"], "get_weather");
    // functionResponse.parts 里的图片跟在紧随其后的 user 消息里
    assert_eq!(messages[4]["role"], "user");
    assert_eq!(
        messages[4]["content"][0]["image_url"]["url"],
        "data:image/png;base64,iVBORw0="
    );

    // Schema 大写 TYPE + nullable -> 标准 JSON Schema
    let tools = chat["tools"].as_array().expect("tools");
    assert_eq!(tools[0]["function"]["parameters"]["type"], "object");
    assert_eq!(
        tools[0]["function"]["parameters"]["properties"]["city"]["type"],
        json!(["string", "null"])
    );
    // Google 原生工具保真携带
    assert_eq!(native_tool::origin_of(&tools[1]), Some(native_tool::ORIGIN_GEMINI));
}

#[test]
fn outbound_strips_model_sanitizes_schema_and_replays_signature() {
    let session = "gem_test_session_1";
    antigravity_signature_cache::remember_call(session, "call_cached_1", "cached_sig_xyz");

    let chat = json!({
        "model": "gemini-3-pro",
        "messages": [
            { "role": "system", "content": "sys prompt" },
            { "role": "user", "content": "hi" },
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {
                        "id": "call_direct",
                        "type": "function",
                        "function": { "name": "f1", "arguments": "{\"a\":1}" },
                        "extra_content": { "google": { "thought_signature": "direct_sig" } }
                    },
                    {
                        "id": "call_cached_1",
                        "type": "function",
                        "function": { "name": "f2", "arguments": "{}" }
                    }
                ]
            },
            { "role": "tool", "tool_call_id": "call_direct", "content": "{\"ok\":true}" },
            { "role": "tool", "tool_call_id": "call_cached_1", "content": "plain text" }
        ],
        "tools": [
            {
                "type": "function",
                "function": {
                    "name": "f1",
                    "parameters": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "a": { "anyOf": [{ "type": "integer" }, { "type": "null" }] }
                        },
                        "required": ["a", "missing_field"]
                    }
                }
            },
            native_tool::carry(&json!({ "googleSearch": {} }), native_tool::ORIGIN_GEMINI),
            native_tool::carry(&json!({ "type": "web_search_20250305", "name": "web_search" }), native_tool::ORIGIN_ANTHROPIC)
        ],
        "reasoning_effort": "high"
    });

    let out = gemini_request_from_chat(&chat, "gemini-3-pro", session).expect("outbound");
    // 严禁输出顶层 model 字段
    assert!(out.get("model").is_none());
    assert_eq!(out["systemInstruction"]["parts"][0]["text"], "sys prompt");
    // Gemini 3 必须用 thinkingLevel 而不能用 thinkingBudget
    assert_eq!(out["generationConfig"]["thinkingConfig"]["thinkingLevel"], "HIGH");
    assert!(out["generationConfig"]["thinkingConfig"].get("thinkingBudget").is_none());

    // assistant 两个 tool_call 各自拿到显式签名与缓存签名
    let model_parts = out["contents"][1]["parts"].as_array().expect("model parts");
    assert_eq!(model_parts[0]["thoughtSignature"], "direct_sig");
    assert_eq!(model_parts[1]["thoughtSignature"], "cached_sig_xyz");

    // 连续两条 tool 消息合并进同一条 user content，且反查到了函数名
    let tool_parts = out["contents"][2]["parts"].as_array().expect("tool parts");
    assert_eq!(tool_parts.len(), 2);
    assert_eq!(tool_parts[0]["functionResponse"]["name"], "f1");
    assert_eq!(tool_parts[0]["functionResponse"]["response"], json!({ "ok": true }));
    assert_eq!(tool_parts[1]["functionResponse"]["name"], "f2");
    assert_eq!(tool_parts[1]["functionResponse"]["response"], json!({ "result": "plain text" }));

    // Schema 清洗：剥离 $schema/additionalProperties，折叠 anyOf null，过滤不存在的 required
    let params = &out["tools"][0]["functionDeclarations"][0]["parameters"];
    assert!(params.get("$schema").is_none());
    assert!(params.get("additionalProperties").is_none());
    assert_eq!(params["type"], "OBJECT");
    assert_eq!(params["properties"]["a"]["type"], "INTEGER");
    assert_eq!(params["properties"]["a"]["nullable"], true);
    assert_eq!(params["required"], json!(["a"]));

    // 仅保留 Gemini 原生工具，剔除 Anthropic 跨协议原生工具
    assert_eq!(out["tools"].as_array().map(Vec::len), Some(2));
    assert!(out["tools"][1].get("googleSearch").is_some());
}

#[test]
fn gemini_stream_and_native_collector_and_usage_roundtrip() {
    let usage = TokenUsage::from_gemini(&json!({
        "promptTokenCount": 100,
        "candidatesTokenCount": 30,
        "thoughtsTokenCount": 20,
        "totalTokenCount": 150,
        "cachedContentTokenCount": 40
    }))
    .expect("from_gemini");
    assert_eq!(usage.prompt, Some(100));
    assert_eq!(usage.completion, Some(50));
    assert_eq!(usage.reasoning, Some(20));
    assert_eq!(usage.cache_read, Some(40));
    assert_eq!(
        usage.gemini(),
        json!({
            "promptTokenCount": 100,
            "candidatesTokenCount": 30,
            "totalTokenCount": 150,
            "cachedContentTokenCount": 40,
            "thoughtsTokenCount": 20
        })
    );

    // Chat SSE -> Gemini SSE（不含 event: 行）
    let mut stream = GeminiStream::new("gemini-2.5-pro");
    let sse = concat!(
        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"fn\",\"arguments\":\"{\\\"x\\\":1}\"},\"extra_content\":{\"google\":{\"thought_signature\":\"sig1\"}}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"cmpl_1\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
        "data: [DONE]\n\n"
    );
    let frames = stream.push(sse.as_bytes());
    let combined = frames
        .iter()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect::<String>();
    assert!(!combined.contains("event:"), "Gemini SSE 不得包含 event: 行");
    assert!(combined.contains("\"thought\":true"));
    assert!(combined.contains("\"thoughtSignature\":\"sig1\""));
    assert!(combined.contains("\"finishReason\":\"STOP\""));
    assert!(combined.contains("\"promptTokenCount\":10"));

    // 原生 Gemini SSE 合并（含尾随 usageMetadata）
    let mut collector = GeminiNativeCollector::new();
    collector.push(&json!({
        "candidates": [{ "content": { "role": "model", "parts": [{ "text": "Hel" }] }, "index": 0 }],
        "modelVersion": "gemini-2.5-pro",
        "responseId": "r1"
    }));
    collector.push(&json!({
        "candidates": [{ "content": { "role": "model", "parts": [{ "text": "lo" }] }, "finishReason": "STOP", "index": 0 }]
    }));
    collector.push(&json!({
        "usageMetadata": { "promptTokenCount": 12, "candidatesTokenCount": 3, "totalTokenCount": 15 }
    }));
    let merged: Value = collector.finish().expect("merged");
    assert_eq!(merged["candidates"][0]["content"]["parts"][0]["text"], "Hello");
    assert_eq!(merged["candidates"][0]["finishReason"], "STOP");
    assert_eq!(merged["usageMetadata"]["totalTokenCount"], 15);
}

#[test]
fn error_status_mapping_covers_google_rpc_codes() {
    assert_eq!(error_status_for_http(400), "INVALID_ARGUMENT");
    assert_eq!(error_status_for_http(401), "UNAUTHENTICATED");
    assert_eq!(error_status_for_http(403), "PERMISSION_DENIED");
    assert_eq!(error_status_for_http(404), "NOT_FOUND");
    assert_eq!(error_status_for_http(413), "INVALID_ARGUMENT");
    assert_eq!(error_status_for_http(429), "RESOURCE_EXHAUSTED");
    assert_eq!(error_status_for_http(500), "INTERNAL");
    assert_eq!(error_status_for_http(502), "UNAVAILABLE");
    assert_eq!(error_status_for_http(503), "UNAVAILABLE");
    assert_eq!(error_status_for_http(504), "DEADLINE_EXCEEDED");
}

#[tokio::test]
async fn json_array_stream_wraps_sse_chunks_into_valid_json_array() {
    use futures::StreamExt;
    let source = futures::stream::iter(vec![
        Ok::<_, std::io::Error>(bytes::Bytes::from_static(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"A\"}]}}]}\n\n",
        )),
        Ok(bytes::Bytes::from_static(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"B\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        )),
    ]);
    let mut wrapped = json_array_stream(Box::new(source));
    let mut buf = Vec::new();
    while let Some(item) = wrapped.next().await {
        buf.extend_from_slice(&item.expect("chunk"));
    }
    let parsed: Value = serde_json::from_slice(&buf).expect("valid JSON array");
    let items = parsed.as_array().expect("array");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["candidates"][0]["content"]["parts"][0]["text"], "A");
    assert_eq!(items[1]["candidates"][0]["finishReason"], "STOP");
}

#[test]
fn gemini4_xhigh_thinking_level_respects_model_support() {
    // Gemini 4 Neon / Hydrogen 支持 XHIGH，且不接受 MINIMAL（最低落到 LOW）
    for model in ["gemini-4-neon", "models/gemini-4-neon", "gemini-4-hydrogen", "google/gemini-4-hydrogen"] {
        let mut body = json!({
            "generationConfig": {
                "thinkingConfig": { "thinkingLevel": "HIGH" }
            }
        });
        set_thinking_effort(&mut body, model, "xhigh");
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("XHIGH"),
            "{model} 应下发 XHIGH"
        );
        assert_eq!(read_thinking_effort(&body).as_deref(), Some("xhigh"));

        set_thinking_effort(&mut body, model, "minimal");
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("LOW"),
            "{model} 应将 minimal 折算为 LOW"
        );
    }

    // Gemini 4 Carbon / Argon 与 Gemini 3 仅支持到 HIGH，xhigh 安全折算回 HIGH
    for model in ["gemini-4-carbon", "gemini-4-argon", "gemini-3-pro", "gemini-3.5-flash"] {
        let mut body = json!({});
        set_thinking_effort(&mut body, model, "xhigh");
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("HIGH"),
            "{model} 不支持 XHIGH，应安全折算为 HIGH"
        );
    }

    // Gemini 3 Flash 仍保留 MINIMAL
    let mut g3 = json!({});
    set_thinking_effort(&mut g3, "gemini-3.5-flash", "minimal");
    assert_eq!(
        g3["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        json!("MINIMAL")
    );

    // 跨协议 Chat -> Gemini 出站同样生效
    let chat = json!({
        "model": "gemini-4-neon",
        "messages": [{ "role": "user", "content": "hi" }],
        "reasoning_effort": "xhigh"
    });
    let out = gemini_request_from_chat(&chat, "gemini-4-neon", "sess-g4").expect("outbound");
    assert_eq!(
        out["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        json!("XHIGH")
    );
}

#[test]
fn vertex_ai_express_mode_base_url_and_models_normalization() {
    assert_eq!(
        versioned_base_url("https://aiplatform.googleapis.com/v1/publishers/google"),
        "https://aiplatform.googleapis.com/v1/publishers/google"
    );
    assert_eq!(
        versioned_base_url("https://aiplatform.googleapis.com/v1/publishers/google/"),
        "https://aiplatform.googleapis.com/v1/publishers/google"
    );
    assert_eq!(
        versioned_base_url("https://aiplatform.googleapis.com/v1/publishers/google/models/"),
        "https://aiplatform.googleapis.com/v1/publishers/google"
    );
    assert_eq!(
        versioned_base_url("https://aiplatform.googleapis.com/v1beta1/projects/demo/locations/us-central1/publishers/google"),
        "https://aiplatform.googleapis.com/v1beta1/projects/demo/locations/us-central1/publishers/google"
    );
    assert_eq!(
        models_list_url("https://aiplatform.googleapis.com/v1/publishers/google"),
        "https://aiplatform.googleapis.com/v1/publishers/google/models?pageSize=1000"
    );
    assert_eq!(
        endpoint_url(
            "https://aiplatform.googleapis.com/v1/publishers/google",
            "publishers/google/models/gemini-2.5-flash",
            true,
            ""
        ),
        "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        endpoint_url(
            "https://aiplatform.googleapis.com/v1/publishers/google",
            "gemini-2.5-flash",
            false,
            ""
        ),
        "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash:generateContent"
    );
    let payload = json!({
        "models": [
            { "name": "publishers/google/models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"] },
            { "name": "publishers/google/models/gemini-2.5-pro" }
        ]
    });
    assert_eq!(
        parse_upstream_models(&payload),
        vec!["gemini-2.5-flash", "gemini-2.5-pro"]
    );
}
