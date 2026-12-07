use super::*;
use crate::server::core::agents::{clients, files, preview, registry, ConfigFormat};

fn sample_model(id: &str) -> Model {
    Model {
        id: id.into(),
        name: format!("Display {id}"),
        context_window: Some(200_000),
        max_output_tokens: Some(64_000),
        supports_tools: Some(true),
        supports_images: Some(true),
        supports_video: None,
        supports_reasoning: Some(true),
        reasoning_levels: vec!["low".into(), "medium".into(), "high".into()],
        effort: "high".into(),
    }
}

#[test]
fn write_and_read_roundtrip_all_three_protocols_and_preserve_copilot_group() {
    let original = r#"[
  // Keep user comment and built-in Copilot settings
  {
    "name": "Copilot",
    "vendor": "copilot",
    "settings": {
      "claude-sonnet-5.5": {
        "reasoningEffort": "max"
      }
    }
  },
  {
    "name": "OmniProxy",
    "vendor": "customendpoint",
    "apiKey": "${input:chat.lm.secret.69e63b2b}",
    "apiType": "chat-completions",
    "models": [
      {
        "id": "deepseek-v4-flash",
        "name": "DeepSeek V4 Flash",
        "url": "http://localhost:3301/v1/chat/completions",
        "toolCalling": true,
        "maxInputTokens": 616000,
        "maxOutputTokens": 131072,
        "modelOptions": { "thinking": { "type": "disabled" } }
      }
    ]
  }
]
"#;
    let def = registry::find("vscode-copilot").unwrap();
    for (protocol, base_url, expected_api_type, expected_url, expected_header) in [
        (
            "openai_chat",
            "http://127.0.0.1:3065/v1",
            "chat-completions",
            "http://127.0.0.1:3065/v1/chat/completions",
            "Authorization",
        ),
        (
            "responses",
            "http://127.0.0.1:3065/v1",
            "responses",
            "http://127.0.0.1:3065/v1/responses",
            "Authorization",
        ),
        (
            "anthropic",
            "http://127.0.0.1:3065",
            "messages",
            "http://127.0.0.1:3065/v1/messages",
            "x-api-key",
        ),
    ] {
        let mut doc = files::parse(ConfigFormat::Jsonc, original).unwrap();
        let mut profile = Profile::new("p-1", "Agent2API", protocol, base_url);
        profile.kind = "gateway".into();
        profile.auth_mode = "key".into();
        profile.api_key = "sk-test-secret".into();
        profile.native.source_id.clear();
        profile.models = vec![sample_model("claude-sonnet-4-5")];

        let source_id = write(&mut doc, &profile).unwrap();
        assert_eq!(source_id, "Agent2API");
        profile.native.source_id = source_id;

        let rendered = files::render(ConfigFormat::Jsonc, original, &doc).unwrap();
        let rendered_text = std::str::from_utf8(&rendered).unwrap();
        assert!(rendered_text.contains("Keep user comment"));
        assert!(rendered_text.contains("\"vendor\": \"copilot\""));
        assert!(rendered_text.contains("${input:chat.lm.secret.69e63b2b}"));

        let reparsed = files::parse(ConfigFormat::Jsonc, rendered_text).unwrap();
        let added = reparsed
            .as_array()
            .unwrap()
            .iter()
            .find(|item| string(item, "name") == "Agent2API")
            .unwrap();
        assert_eq!(string(added, "apiType"), expected_api_type);
        assert!(added.get("apiKey").is_none());
        let model_json = &added["models"][0];
        assert_eq!(string(model_json, "url"), expected_url);
        assert!(model_json["requestHeaders"].get(expected_header).is_some());
        if protocol == "responses" {
            assert_eq!(model_json["zeroDataRetentionEnabled"], json!(true));
        }
        assert_eq!(
            added["settings"]["claude-sonnet-4-5"]["reasoningEffort"],
            json!("high")
        );

        let live = read(&reparsed).unwrap();
        assert_eq!(live.len(), 2);
        let omni = live.iter().find(|p| p.name == "OmniProxy").unwrap();
        assert_eq!(omni.auth_mode, "preserve");
        assert!(omni.api_key.is_empty());

        let mine = live.iter().find(|p| p.name == "Agent2API").unwrap();
        assert_eq!(mine.protocol, protocol);
        assert_eq!(mine.base_url, base_url);
        assert_eq!(mine.api_key, "sk-test-secret");
        assert!(clients::equivalent(
            def,
            std::path::Path::new("chatLanguageModels.json"),
            &profile,
            mine
        ));
    }
}

#[test]
fn preserve_existing_vscode_secret_ref_and_extra_model_options_on_edit() {
    let original = json!([
        {
            "name": "OmniProxy",
            "vendor": "customendpoint",
            "apiKey": "${input:chat.lm.secret.69e63b2b}",
            "apiType": "chat-completions",
            "models": [
                {
                    "id": "deepseek-v4-flash",
                    "name": "DeepSeek V4 Flash",
                    "url": "http://localhost:3301/v1/chat/completions",
                    "toolCalling": true,
                    "maxInputTokens": 616000,
                    "maxOutputTokens": 131072,
                    "modelOptions": { "thinking": { "type": "disabled" } }
                }
            ]
        }
    ]);
    let mut live = read(&original).unwrap();
    let mut edited = live.remove(0);
    edited.models.push(Model {
        id: "gpt-5".into(),
        name: "GPT 5".into(),
        ..Default::default()
    });

    let mut doc = original.clone();
    write(&mut doc, &edited).unwrap();
    let entry = &doc[0];
    assert_eq!(string(entry, "apiKey"), "${input:chat.lm.secret.69e63b2b}");
    assert_eq!(entry["models"].as_array().unwrap().len(), 2);
    assert_eq!(
        entry["models"][0]["modelOptions"]["thinking"]["type"],
        json!("disabled")
    );
    assert_eq!(entry["models"][1]["maxInputTokens"], json!(DEFAULT_MAX_INPUT_TOKENS));
    assert_eq!(entry["models"][1]["maxOutputTokens"], json!(DEFAULT_MAX_OUTPUT_TOKENS));
    assert_eq!(entry["models"][1]["toolCalling"], json!(true));
    assert_eq!(entry["models"][1]["vision"], json!(false));
    assert!(entry["models"][1].get("requestHeaders").is_none());
}

#[test]
fn remove_models_and_delete_group_leave_other_entries_intact() {
    let mut doc = json!([
        { "name": "Copilot", "vendor": "copilot", "settings": {} },
        {
            "name": "Agent2API",
            "vendor": "customendpoint",
            "apiType": "chat-completions",
            "settings": {
                "m1": { "reasoningEffort": "high" },
                "m2": { "reasoningEffort": "low" }
            },
            "models": [
                { "id": "m1", "name": "M1", "url": "http://127.0.0.1:3065/v1/chat/completions", "toolCalling": true, "vision": false, "maxInputTokens": 128000, "maxOutputTokens": 16000 },
                { "id": "m2", "name": "M2", "url": "http://127.0.0.1:3065/v1/chat/completions", "toolCalling": true, "vision": false, "maxInputTokens": 128000, "maxOutputTokens": 16000 }
            ]
        }
    ]);
    let removed = HashSet::from(["m1"]);
    remove_models(&mut doc, "Agent2API", &removed);
    assert_eq!(doc[1]["models"].as_array().unwrap().len(), 1);
    assert_eq!(string(&doc[1]["models"][0], "id"), "m2");
    assert!(doc[1]["settings"].get("m1").is_none());
    assert_eq!(doc[1]["settings"]["m2"]["reasoningEffort"], json!("low"));

    delete(&mut doc, "Agent2API");
    assert_eq!(doc.as_array().unwrap().len(), 1);
    assert_eq!(string(&doc[0], "vendor"), "copilot");
}

#[test]
fn preview_redacts_request_headers_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatLanguageModels.json");
    let mut change = files::Change::load(path).unwrap();
    change.after = Some(
        serde_json::to_vec_pretty(&json!([
            {
                "name": "Agent2API",
                "vendor": "customendpoint",
                "apiType": "chat-completions",
                "models": [
                    {
                        "id": "gpt-5",
                        "name": "GPT 5",
                        "url": "http://127.0.0.1:3065/v1/chat/completions",
                        "toolCalling": true,
                        "vision": false,
                        "maxInputTokens": 128000,
                        "maxOutputTokens": 16000,
                        "requestHeaders": {
                            "Authorization": "Bearer super-secret-gateway-key"
                        }
                    }
                ]
            }
        ]))
        .unwrap(),
    );
    let plan = clients::Plan {
        changes: vec![change],
        warnings: Vec::new(),
        profile: Profile::new("p-1", "Agent2API", "openai_chat", "http://127.0.0.1:3065/v1"),
        operation: "apply".into(),
    };
    let view = preview::plan_view(&plan).unwrap().to_string();
    assert!(!view.contains("super-secret-gateway-key"));
    assert!(view.contains("128000"));
}

#[test]
fn mixed_endpoint_group_is_marked_native_and_non_editable() {
    let doc = json!([
        {
            "name": "MixedGroup",
            "vendor": "customendpoint",
            "models": [
                { "id": "m1", "name": "M1", "url": "http://127.0.0.1:3065/v1/chat/completions", "apiType": "chat-completions", "toolCalling": true, "vision": false, "maxInputTokens": 128000, "maxOutputTokens": 16000 },
                { "id": "m2", "name": "M2", "url": "https://api.anthropic.com/v1/messages", "apiType": "messages", "toolCalling": true, "vision": false, "maxInputTokens": 128000, "maxOutputTokens": 16000 }
            ]
        }
    ]);
    let def = registry::find("vscode-copilot").unwrap();
    let profiles = read(&doc).unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].protocol, "native");
    assert!(!crate::server::core::agents::native::editable(def, &profiles[0]));
}

#[test]
fn empty_file_plan_apply_edit_rename_and_delete_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatLanguageModels.json");
    let def = registry::find("vscode-copilot").unwrap();

    let mut profile = Profile::new("p-new", "Agent2API", "openai_chat", "http://127.0.0.1:13065/v1");
    profile.kind = "gateway".into();
    profile.auth_mode = "key".into();
    profile.api_key = "sk-local-1".into();
    profile.native.source_id.clear();
    profile.models = vec![sample_model("gpt-5"), sample_model("claude-sonnet-4-5")];

    let plan = clients::plan(def, &path, &profile, "apply", 13065).unwrap();
    assert_eq!(plan.profile.native.source_id, "Agent2API");
    let after = plan.changes[0].after.as_deref().unwrap();
    std::fs::write(&path, after).unwrap();

    let live = crate::server::core::agents::discover::read(def, &path).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].name, "Agent2API");
    assert_eq!(live[0].models.len(), 2);

    // 重命名并删除其中一个模型
    let mut edited = live[0].clone();
    edited.name = "Agent2API Pro".into();
    edited.kind = "gateway".into();
    edited.auth_mode = "key".into();
    edited.api_key = "sk-local-1".into();
    edited.models.retain(|m| m.id == "gpt-5");

    let mut edit_plan = clients::plan(def, &path, &edited, "apply", 13065).unwrap();
    let wanted = HashSet::from(["gpt-5"]);
    clients::remove_models(def, &mut edit_plan, &live[0], &wanted).unwrap();
    assert_eq!(edit_plan.profile.native.source_id, "Agent2API Pro");
    std::fs::write(&path, edit_plan.changes[0].after.as_deref().unwrap()).unwrap();

    let live2 = crate::server::core::agents::discover::read(def, &path).unwrap();
    assert_eq!(live2.len(), 1);
    assert_eq!(live2[0].name, "Agent2API Pro");
    assert_eq!(live2[0].models.len(), 1);
    assert_eq!(live2[0].models[0].id, "gpt-5");

    // 删除后文件回到合法空数组 []
    let del_plan = clients::delete_plan(def, &path, &live2[0]).unwrap();
    std::fs::write(&path, del_plan.changes[0].after.as_deref().unwrap()).unwrap();
    let live3 = crate::server::core::agents::discover::read(def, &path).unwrap();
    assert!(live3.is_empty());
}
