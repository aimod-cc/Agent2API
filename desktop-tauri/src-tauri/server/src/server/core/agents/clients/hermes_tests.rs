use super::super::super::{apply, clients, files, preview, registry, resources, validate, Model, Profile};
use crate::test_support;
use serde_json::json;

#[test]
fn hermes_gateway_apply_default_read_coexist_delete_and_restore() {
    test_support::isolated(
        concat!(module_path!(), "::hermes_gateway_apply_default_read_coexist_delete_and_restore"),
        || {
            let def = registry::find("hermes").expect("hermes def");
            assert!(def.writable);
            assert!(def.gateway);
            assert_eq!(def.behavior, "providers");

            let raw_dir = crate::paths::config_dir().join(".hermes");
            std::fs::create_dir_all(&raw_dir).unwrap();
            let dir = std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir);
            let config_path = dir.join("config.yaml");
            let env_path = dir.join(".env");
            let original_yaml = "\
# Hermes configuration
model:
  default: openrouter/auto
  provider: openrouter
  base_url: https://openrouter.ai/api/v1
display:
  streaming: true
";
            std::fs::write(&config_path, original_yaml).unwrap();

            // 1. Apply + set as default for Agent2API (OpenAI Chat -> chat_completions)
            let mut p1 = Profile::new(
                "hermes-a2a",
                "Agent2API",
                "openai_chat",
                "http://127.0.0.1:3065/v1",
            );
            p1.kind = "gateway".into();
            p1.auth_mode = "key".into();
            p1.api_key = "sk-a2a-secret".into();
            p1.model = "claude-opus-4-6".into();
            p1.models = vec![
                Model {
                    id: "claude-opus-4-6".into(),
                    context_window: Some(200_000),
                    ..Default::default()
                },
                Model {
                    id: "gpt-5.4".into(),
                    context_window: Some(128_000),
                    ..Default::default()
                },
            ];
            p1.native.source_id = "agent2api".into();

            assert!(validate::profile(def, &p1).is_ok());

            let plan = clients::plan(def, &config_path, &p1, "default", 3065)
                .expect("plan default should succeed");
            let preview_res = preview::create(def, &config_path, &p1, "default", 3065).unwrap();
            let token = preview_res["token"].as_str().unwrap();
            apply::apply(def, &config_path, &p1, "default", token, 3065).unwrap();

            let written = std::fs::read_to_string(&config_path).unwrap();
            assert!(written.contains("# Hermes configuration"), "YAML 注释应保留");
            assert!(written.contains("streaming: true"), "无关配置应保留");
            assert!(!written.contains("sk-a2a-secret"), "密钥不应明文写入 config.yaml");

            let env_written = std::fs::read_to_string(&env_path).unwrap();
            assert!(env_written.contains("AGENT2API_API_KEY=\"sk-a2a-secret\""));

            let parsed = files::parse(def.format, &written).unwrap();
            assert_eq!(parsed.pointer("/model/provider").and_then(|v| v.as_str()), Some("custom:agent2api"));
            assert_eq!(parsed.pointer("/model/default").and_then(|v| v.as_str()), Some("claude-opus-4-6"));
            assert_eq!(parsed.pointer("/model/api_mode").and_then(|v| v.as_str()), Some("chat_completions"));
            assert_eq!(
                parsed.pointer("/providers/agent2api/key_env").and_then(|v| v.as_str()),
                Some("AGENT2API_API_KEY")
            );

            // Verify live read round-trip
            let live = clients::read(def, &config_path, &parsed).unwrap();
            assert_eq!(live.len(), 1);
            assert!(live[0].enabled);
            assert_eq!(live[0].protocol, "openai_chat");
            assert_eq!(live[0].api_key, "sk-a2a-secret");
            assert_eq!(live[0].env_key, "AGENT2API_API_KEY");
            assert_eq!(live[0].model, "claude-opus-4-6");
            assert!(clients::equivalent(def, &config_path, &p1, &live[0]));

            // 2. Coexistence: add second provider (Anthropic -> anthropic_messages) with operation="apply"
            let mut p2 = Profile::new(
                "hermes-claude",
                "Claude Proxy",
                "anthropic",
                "http://127.0.0.1:3065/anthropic",
            );
            p2.kind = "gateway".into();
            p2.auth_mode = "env".into();
            p2.env_key = "CUSTOM_CLAUDE_KEY".into();
            p2.model = "claude-sonnet-4-6".into();
            p2.models = vec![Model {
                id: "claude-sonnet-4-6".into(),
                ..Default::default()
            }];
            p2.native.source_id = "claude-proxy".into();

            let preview2 = preview::create(def, &config_path, &p2, "apply", 3065).unwrap();
            apply::apply(
                def,
                &config_path,
                &p2,
                "apply",
                preview2["token"].as_str().unwrap(),
                3065,
            )
            .unwrap();

            let parsed2 = files::parse(def.format, &std::fs::read_to_string(&config_path).unwrap()).unwrap();
            // Active model should still be agent2api because operation was "apply", not "default"
            assert_eq!(parsed2.pointer("/model/provider").and_then(|v| v.as_str()), Some("custom:agent2api"));
            assert_eq!(
                parsed2.pointer("/providers/claude-proxy/api_mode").and_then(|v| v.as_str()),
                Some("anthropic_messages")
            );
            assert_eq!(
                parsed2.pointer("/providers/claude-proxy/key_env").and_then(|v| v.as_str()),
                Some("CUSTOM_CLAUDE_KEY")
            );
            let live2 = clients::read(def, &config_path, &parsed2).unwrap();
            assert_eq!(live2.len(), 2);

            // 3. Delete active provider (agent2api): should remove provider, clear active model, clean .env
            let del_plan = clients::delete_plan(def, &config_path, &live[0]).unwrap();
            assert!(del_plan.changes.len() == 2);
            let after_cfg = std::str::from_utf8(del_plan.changes[0].after.as_deref().unwrap()).unwrap();
            let parsed_after_del = files::parse(def.format, after_cfg).unwrap();
            assert!(parsed_after_del.pointer("/providers/agent2api").is_none());
            assert!(parsed_after_del.pointer("/providers/claude-proxy").is_some());
            assert!(parsed_after_del.pointer("/model/provider").is_none());
            let after_env = std::str::from_utf8(del_plan.changes[1].after.as_deref().unwrap()).unwrap();
            assert!(!after_env.contains("AGENT2API_API_KEY"));

            // Drop unused variable warning
            assert!(!plan.changes.is_empty());

            // 4. Resources: SOUL.md, skills/, and YAML mcp_servers via public resources API
            std::env::set_var("HERMES_HOME", &dir);
            let caps = resources::capabilities(def);
            assert_eq!(caps["prompt"], json!(true));
            assert_eq!(caps["skills"], json!(true));
            assert_eq!(caps["mcp"], json!(true));
            assert_eq!(resources::skill_roots(def), vec![dir.join("skills")]);
            assert_eq!(resources::mcp_config_path(def), Some(config_path.clone()));
            let mcp_snap = resources::snapshot(def, "mcp").unwrap();
            let mcp_preview = resources::create_preview(
                def,
                &json!({
                    "kind": "mcp",
                    "name": "filesystem",
                    "revision": mcp_snap["revision"],
                    "config": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"] }
                }),
            )
            .unwrap();
            let after_text = mcp_preview["files"][0]["text"].as_str().unwrap_or("");
            assert!(after_text.contains("# Hermes configuration"));
            assert!(after_text.contains("mcp_servers:"));
            assert!(after_text.contains("filesystem:"));
            std::env::remove_var("HERMES_HOME");
        },
    );
}

#[test]
fn reads_legacy_standalone_model_and_plaintext_api_key() {
    test_support::isolated(
        concat!(module_path!(), "::reads_legacy_standalone_model_and_plaintext_api_key"),
        || {
            let def = registry::find("hermes").expect("hermes def");
            let dir = crate::paths::config_dir().join(".hermes-legacy");
            std::fs::create_dir_all(&dir).unwrap();
            let config_path = dir.join("config.yaml");
            let yaml = "\
model:
  model: gpt-5.4
  provider: custom
  api_base: http://127.0.0.1:8045/v1
  api_key: sk-plaintext-legacy
  api_mode: responses
";
            let parsed = files::parse(def.format, yaml).unwrap();
            let live = clients::read(def, &config_path, &parsed).unwrap();
            assert_eq!(live.len(), 1);
            assert_eq!(live[0].native.source_id, "custom");
            assert_eq!(live[0].model, "gpt-5.4");
            assert_eq!(live[0].base_url, "http://127.0.0.1:8045/v1");
            assert_eq!(live[0].api_key, "sk-plaintext-legacy");
            assert_eq!(live[0].protocol, "responses");
            assert!(live[0].enabled);
        },
    );
}

#[test]
fn reads_named_provider_with_bare_or_custom_prefixed_selector() {
    test_support::isolated(
        concat!(module_path!(), "::reads_named_provider_with_bare_or_custom_prefixed_selector"),
        || {
            let def = registry::find("hermes").expect("hermes def");
            let dir = crate::paths::config_dir().join(".hermes-bare");
            std::fs::create_dir_all(&dir).unwrap();
            let config_path = dir.join("config.yaml");
            let yaml = "\
model:
  default: gpt-5.4
  provider: my-proxy
providers:
  my-proxy:
    base_url: http://127.0.0.1:3065/v1
    api_mode: chat_completions
    model: gpt-5.4
";
            let parsed = files::parse(def.format, yaml).unwrap();
            let live = clients::read(def, &config_path, &parsed).unwrap();
            assert_eq!(live.len(), 1);
            assert!(live[0].enabled);
            assert!(live[0].default);
            assert_eq!(live[0].native.source_id, "my-proxy");
        },
    );
}
