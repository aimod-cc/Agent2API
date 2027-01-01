use serde_json::json;

use super::{parser, request, Profile, CLOSE, OPEN};

fn test_profile() -> Profile {
    Profile::from_model(&json!({
        "id": "glm-5.3-flash",
        "toolEmulation": {
            "protocol": "tagged_json_v1",
            "maxPromptChars": 190000
        }
    }))
    .unwrap()
}

fn sample_body() -> serde_json::Value {
    json!({
        "model": "glm-5.3-flash",
        "messages": [
            { "role": "user", "content": "看下 node 版本" }
        ],
        "tools": [
            {
                "type": "function",
                "function": {
                    "name": "Bash",
                    "description": "Execute a shell command",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "command": { "type": "string" },
                            "description": { "type": "string" }
                        },
                        "required": ["command"],
                        "additionalProperties": false
                    }
                }
            }
        ]
    })
}

#[test]
fn prompt_keeps_natural_key_order_nonce_calls_name_arguments() {
    let prepared = request::prepare(&sample_body(), &test_profile())
        .unwrap()
        .unwrap();
    let ctx = prepared.context.as_ref().unwrap();
    let prompt = prepared.body["messages"][0]["content"].as_str().unwrap();

    let expected_template = format!(
        r#"{OPEN}{{"nonce":"{}","calls":[{{"name":"<declared_name>","arguments":{{}}}}]}}{CLOSE}"#,
        ctx.nonce
    );
    assert!(
        prompt.contains(&expected_template),
        "template should place nonce before calls and name before arguments:\n{prompt}"
    );
    assert!(
        prompt.contains(r#"[{"name":"Bash","description":"Execute a shell command","parameters":"#),
        "tool schema list should place name before description and parameters"
    );
    assert!(
        prompt.contains(r#"[{"role":"user","content":"看下 node 版本"}]"#),
        "conversation transcript should place role before content"
    );
}

#[test]
fn parser_accepts_inner_code_fence_wrapper_fields_and_stringified_arguments() {
    let prepared = request::prepare(&sample_body(), &test_profile())
        .unwrap()
        .unwrap();
    let ctx = prepared.context.unwrap();

    // 1. Markdown fence inside tags + natural key order
    let fenced = format!(
        "{OPEN}\n```json\n{{\"nonce\":\"{}\",\"calls\":[{{\"name\":\"Bash\",\"arguments\":{{\"command\":\"node -v\",\"description\":\"Check node version\"}}}}]}}\n```\n{CLOSE}",
        ctx.nonce
    );
    let out = parser::parse(&fenced, &ctx).unwrap();
    match out {
        parser::Output::Calls { calls, .. } => {
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["function"]["name"], "Bash");
            let args: serde_json::Value =
                serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
            assert_eq!(args["command"], "node -v");
            assert_eq!(args["description"], "Check node version");
        }
        parser::Output::Text(_) => panic!("expected tool calls"),
    }

    // 2. OpenAI-style wrapper with id/type/function + stringified arguments
    let wrapped = format!(
        "{OPEN}{{\"nonce\":\"{}\",\"calls\":[{{\"id\":\"call_1\",\"type\":\"function\",\"function\":{{\"name\":\"Bash\",\"arguments\":\"{{\\\"command\\\":\\\"node -v\\\"}}\"}}}}]}}{CLOSE}",
        ctx.nonce
    );
    let out2 = parser::parse(&wrapped, &ctx).unwrap();
    match out2 {
        parser::Output::Calls { calls, .. } => {
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["function"]["name"], "Bash");
        }
        parser::Output::Text(_) => panic!("expected tool calls"),
    }
}

#[test]
fn parser_still_rejects_malformed_json_and_unknown_sibling_fields() {
    let prepared = request::prepare(&sample_body(), &test_profile())
        .unwrap()
        .unwrap();
    let ctx = prepared.context.unwrap();

    // Exact malformed brace pattern previously produced by glm-5.3-flash
    let broken_braces = format!(
        "{OPEN}{{\"calls\":[{{\"arguments\":{{\"command\":\"node --version\"}},\"description\":\"Check Node\"}},\"name\":\"Bash\"]],\"nonce\":\"{}\"}}{CLOSE}",
        ctx.nonce
    );
    assert!(parser::parse(&broken_braces, &ctx).is_err());

    // Valid JSON but parameter leaked as sibling field outside arguments must still fail
    let leaked_sibling = format!(
        "{OPEN}{{\"nonce\":\"{}\",\"calls\":[{{\"name\":\"Bash\",\"arguments\":{{\"command\":\"node -v\"}},\"description\":\"Check Node\"}}]}}{CLOSE}",
        ctx.nonce
    );
    assert!(parser::parse(&leaked_sibling, &ctx).is_err());

    // Wrong nonce must still fail
    let wrong_nonce = format!(
        "{OPEN}{{\"nonce\":\"0000\",\"calls\":[{{\"name\":\"Bash\",\"arguments\":{{\"command\":\"node -v\"}}}}]}}{CLOSE}"
    );
    assert!(parser::parse(&wrong_nonce, &ctx).is_err());
}

#[test]
fn prepare_falls_back_for_unlisted_model_but_respects_known_non_emulated_model() {
    let profile = test_profile();
    let catalog = vec![
        json!({
            "id": "glm-5.3",
            "toolEmulation": { "protocol": "tagged_json_v1", "maxPromptChars": 190000 }
        }),
        json!({
            "id": "cogview-4",
            "kind": "image",
            "output_modalities": ["image"]
        }),
    ];

    let mut unlisted = sample_body();
    unlisted["model"] = json!("glm5.4");
    assert!(super::prepare(&unlisted, &catalog, Some(&profile))
        .unwrap()
        .is_some());
    assert!(super::prepare(&unlisted, &[], Some(&profile))
        .unwrap()
        .is_some());

    let mut image_req = sample_body();
    image_req["model"] = json!("cogview-4");
    assert!(super::prepare(&image_req, &catalog, Some(&profile))
        .unwrap()
        .is_none());
}

#[test]
fn prepare_distinguishes_budget_exceeded_unsupported_and_invalid_request() {
    let small_profile = Profile::from_model(&json!({
        "id": "glm-5.3-flash",
        "toolEmulation": {
            "protocol": "tagged_json_v1",
            "maxPromptChars": 2048
        }
    }))
    .unwrap();
    assert_eq!(small_profile.max_prompt_chars(), 2048);

    let mut huge_tools = sample_body();
    huge_tools["tools"][0]["function"]["description"] = json!("x".repeat(2500));
    let err = request::prepare(&huge_tools, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_budget_exceeded"));

    let mut huge_prompt = sample_body();
    huge_prompt["messages"][0]["content"] = json!("y".repeat(2200));
    let err = request::prepare(&huge_prompt, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_budget_exceeded"));

    let mut multi_choice = sample_body();
    multi_choice["n"] = json!(2);
    let err = request::prepare(&multi_choice, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_unsupported"));

    let mut bad_role = sample_body();
    bad_role["messages"][0]["role"] = json!("observer");
    let err = request::prepare(&bad_role, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_unsupported"));

    let mut bad_tool_type = sample_body();
    bad_tool_type["tools"][0]["type"] = json!("computer_use");
    let err = request::prepare(&bad_tool_type, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_unsupported"));

    let mut bad_part = sample_body();
    bad_part["messages"][0]["content"] = json!([{ "type": "input_audio", "data": "abc" }]);
    let err = request::prepare(&bad_part, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_unsupported"));

    let mut bad_args = sample_body();
    bad_args["messages"] = json!([
        { "role": "user", "content": "hi" },
        {
            "role": "assistant",
            "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": { "name": "Bash", "arguments": "{broken" }
            }]
        }
    ]);
    let err = request::prepare(&bad_args, &small_profile).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("web_tools_invalid_request"));
}

#[test]
fn estimate_request_chars_matches_prepared_prompt_and_skips_tool_choice_none() {
    let body = sample_body();
    let est = super::estimate_request_chars(&body).unwrap();
    let prepared = request::prepare(&body, &test_profile()).unwrap().unwrap();
    let actual_prompt_chars = prepared.body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .chars()
        .count();
    assert_eq!(est.prompt_chars, Some(actual_prompt_chars));
    assert!(est.tool_chars > 0);

    let mut disabled = sample_body();
    disabled["tool_choice"] = json!("none");
    assert_eq!(super::estimate_request_chars(&disabled), None);

    let no_tools = json!({
        "model": "glm-5.3-flash",
        "messages": [{ "role": "user", "content": "hello" }]
    });
    assert_eq!(super::estimate_request_chars(&no_tools), None);
}
