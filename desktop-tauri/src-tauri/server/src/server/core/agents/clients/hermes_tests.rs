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

#[test]
fn normalizes_redundant_provider_prefix_for_custom_and_bare_selectors() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::normalizes_redundant_provider_prefix_for_custom_and_bare_selectors"
        ),
        || {
            let def = registry::find("hermes").expect("hermes def");
            for selector in ["custom:team", "team"] {
                let raw_dir = crate::paths::config_dir()
                    .join(format!(".hermes-prefix-{}", selector.replace(':', "-")));
                std::fs::create_dir_all(&raw_dir).unwrap();
                let dir = std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir);
                let config_path = dir.join("config.yaml");
                let yaml = format!(
                    "model:\n  provider: {selector}\n  default: team/deepseek-v4.1-flash\nproviders:\n  team:\n    base_url: http://127.0.0.1:3065/v1\n    api_mode: chat_completions\n    models:\n      deepseek-v4.1-flash:\n        context_length: 128000\n        name: Flash\n      openrouter/auto: {{}}\n      model-a/TeamB: {{}}\n"
                );
                std::fs::write(&config_path, &yaml).unwrap();

                let parsed = files::parse(def.format, &yaml).unwrap();
                let live = clients::read(def, &config_path, &parsed).unwrap();
                assert_eq!(live.len(), 1);
                let profile = &live[0];
                assert!(profile.enabled);
                assert!(profile.default);
                assert_eq!(profile.native.source_id, "team");
                assert_eq!(profile.model, "deepseek-v4.1-flash");
                assert_eq!(profile.models.len(), 3);
                assert!(!profile
                    .models
                    .iter()
                    .any(|m| m.id == "team/deepseek-v4.1-flash"));
                let matched = profile
                    .models
                    .iter()
                    .find(|m| m.id == profile.model)
                    .expect("default model should match existing metadata entry");
                assert_eq!(matched.context_window, Some(128_000));
                assert_eq!(matched.name, "Flash");
                assert!(profile.models.iter().any(|m| m.id == "openrouter/auto"));
                assert!(profile.models.iter().any(|m| m.id == "model-a/TeamB"));

                // Display name edit via preview + apply should not add or rewrite model entries
                let mut edited = profile.clone();
                edited.name = "Team Renamed".into();
                let preview_res = preview::create(def, &config_path, &edited, "apply", 3065).unwrap();
                apply::apply(
                    def,
                    &config_path,
                    &edited,
                    "apply",
                    preview_res["token"].as_str().unwrap(),
                    3065,
                )
                .unwrap();

                let written = std::fs::read_to_string(&config_path).unwrap();
                let parsed_after = files::parse(def.format, &written).unwrap();
                assert_eq!(
                    parsed_after.pointer("/model/provider").and_then(|v| v.as_str()),
                    Some("custom:team")
                );
                assert_eq!(
                    parsed_after.pointer("/model/default").and_then(|v| v.as_str()),
                    Some("deepseek-v4.1-flash")
                );
                assert_eq!(
                    parsed_after
                        .pointer("/model/context_length")
                        .and_then(|v| v.as_u64()),
                    Some(128_000)
                );
                assert_eq!(
                    parsed_after
                        .pointer("/providers/team/name")
                        .and_then(|v| v.as_str()),
                    Some("Team Renamed")
                );
                assert_eq!(
                    parsed_after
                        .pointer("/providers/team/model")
                        .and_then(|v| v.as_str()),
                    Some("deepseek-v4.1-flash")
                );
                assert_eq!(
                    parsed_after
                        .pointer("/providers/team/context_length")
                        .and_then(|v| v.as_u64()),
                    Some(128_000)
                );
                let models_obj = parsed_after
                    .pointer("/providers/team/models")
                    .and_then(|v| v.as_object())
                    .unwrap();
                assert_eq!(models_obj.len(), 3);
                assert!(!models_obj.contains_key("team/deepseek-v4.1-flash"));
                assert_eq!(
                    models_obj["deepseek-v4.1-flash"]["context_length"].as_u64(),
                    Some(128_000)
                );
                assert_eq!(
                    models_obj["deepseek-v4.1-flash"]["name"].as_str(),
                    Some("Flash")
                );
                assert!(models_obj.contains_key("openrouter/auto"));
                assert!(models_obj.contains_key("model-a/TeamB"));

                // Re-read and apply again must keep the same model IDs without reintroducing the fake prefix.
                let reread = clients::read(def, &config_path, &parsed_after).unwrap();
                assert_eq!(reread.len(), 1);
                assert_eq!(reread[0].model, "deepseek-v4.1-flash");
                assert_eq!(reread[0].models.len(), 3);
                assert!(clients::equivalent(def, &config_path, &edited, &reread[0]));

                let second_plan = clients::plan(def, &config_path, &reread[0], "apply", 3065).unwrap();
                let second_yaml =
                    std::str::from_utf8(second_plan.changes[0].after.as_deref().unwrap()).unwrap();
                let second_parsed = files::parse(def.format, second_yaml).unwrap();
                assert_eq!(second_parsed["model"]["default"], "deepseek-v4.1-flash");
                let second_models = second_parsed["providers"]["team"]["models"].as_object().unwrap();
                assert_eq!(second_models.len(), 3);
                assert!(second_models.contains_key("deepseek-v4.1-flash"));
                assert!(second_models.contains_key("openrouter/auto"));
                assert!(second_models.contains_key("model-a/TeamB"));
                assert!(!second_models.contains_key("team/deepseek-v4.1-flash"));
            }
        },
    );
}

#[test]
fn normalizes_unnormalized_profile_model_on_write_and_inactive_entry_read() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::normalizes_unnormalized_profile_model_on_write_and_inactive_entry_read"
        ),
        || {
            let def = registry::find("hermes").expect("hermes def");
            let raw_dir = crate::paths::config_dir().join(".hermes-prefix-write");
            std::fs::create_dir_all(&raw_dir).unwrap();
            let dir = std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir);
            let config_path = dir.join("config.yaml");
            let yaml = "\
model:
  provider: other
  default: other-model
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    api_mode: chat_completions
    model: team/deepseek-v4.1-flash
    models:
      deepseek-v4.1-flash:
        context_length: 128000
        name: Flash
      openrouter/auto: {}
      model-a/TeamB: {}
";
            std::fs::write(&config_path, yaml).unwrap();
            let parsed = files::parse(def.format, yaml).unwrap();
            let live = clients::read(def, &config_path, &parsed).unwrap();
            assert_eq!(live.len(), 1);
            assert!(!live[0].enabled);
            assert_eq!(live[0].model, "deepseek-v4.1-flash");
            assert_eq!(live[0].models.len(), 3);

            // Direct write with unnormalized profile.model resolves to exact bare ID and metadata
            let mut value = files::parse(
                def.format,
                "\
model:
  provider: custom:team
  default: team/deepseek-v4.1-flash
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    api_mode: chat_completions
    models:
      deepseek-v4.1-flash:
        context_length: 128000
        name: Flash
      openrouter/auto: {}
      model-a/TeamB: {}
",
            )
            .unwrap();
            let mut unnormalized = live[0].clone();
            unnormalized.model = "team/deepseek-v4.1-flash".into();
            unnormalized.name = "Team Display".into();
            let mut warnings = Vec::new();
            super::write(&config_path, &mut value, &unnormalized, "apply", &mut warnings).unwrap();
            assert_eq!(
                value.pointer("/providers/team/model").and_then(|v| v.as_str()),
                Some("deepseek-v4.1-flash")
            );
            assert_eq!(
                value.pointer("/model/default").and_then(|v| v.as_str()),
                Some("deepseek-v4.1-flash")
            );
            assert_eq!(
                value.pointer("/model/context_length").and_then(|v| v.as_u64()),
                Some(128_000)
            );
            assert_eq!(
                value
                    .pointer("/providers/team/models")
                    .and_then(|v| v.as_object())
                    .map(|m| m.len()),
                Some(3)
            );

            // Empty profile.models also normalizes against existing provider models without altering entries
            let mut empty_models_value = files::parse(
                def.format,
                "\
model:
  provider: custom:team
  default: team/deepseek-v4.1-flash
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    api_mode: chat_completions
    models:
      deepseek-v4.1-flash:
        context_length: 128000
        name: Flash
",
            )
            .unwrap();
            let mut empty_models_profile = live[0].clone();
            empty_models_profile.model = "team/deepseek-v4.1-flash".into();
            empty_models_profile.models.clear();
            let mut warnings2 = Vec::new();
            super::write(
                &config_path,
                &mut empty_models_value,
                &empty_models_profile,
                "apply",
                &mut warnings2,
            )
            .unwrap();
            assert_eq!(
                empty_models_value
                    .pointer("/providers/team/model")
                    .and_then(|v| v.as_str()),
                Some("deepseek-v4.1-flash")
            );
            assert_eq!(
                empty_models_value
                    .pointer("/model/default")
                    .and_then(|v| v.as_str()),
                Some("deepseek-v4.1-flash")
            );
            assert_eq!(
                empty_models_value
                    .pointer("/providers/team/models")
                    .and_then(|v| v.as_object())
                    .map(|m| m.len()),
                Some(1)
            );
        },
    );
}

#[test]
fn preserves_explicit_slash_unknown_aggregator_and_other_provider_models() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::preserves_explicit_slash_unknown_aggregator_and_other_provider_models"
        ),
        || {
            let def = registry::find("hermes").expect("hermes def");
            let raw_dir = crate::paths::config_dir().join(".hermes-prefix-preserve");
            std::fs::create_dir_all(&raw_dir).unwrap();
            let dir = std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir);
            let config_path = dir.join("config.yaml");

            // 1. Explicitly registered prefixed ID is preserved with its own metadata
            let explicit_yaml = "\
model:
  provider: custom:team
  default: team/deepseek-v4.1-flash
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    api_mode: chat_completions
    models:
      deepseek-v4.1-flash:
        context_length: 128000
        name: Bare
      team/deepseek-v4.1-flash:
        context_length: 64000
        name: Prefixed
";
            let explicit_parsed = files::parse(def.format, explicit_yaml).unwrap();
            let explicit_live = clients::read(def, &config_path, &explicit_parsed).unwrap();
            assert_eq!(explicit_live[0].model, "team/deepseek-v4.1-flash");
            assert_eq!(explicit_live[0].models.len(), 2);
            let prefixed = explicit_live[0]
                .models
                .iter()
                .find(|m| m.id == "team/deepseek-v4.1-flash")
                .unwrap();
            assert_eq!(prefixed.context_window, Some(64_000));
            assert_eq!(prefixed.name, "Prefixed");

            // 2. No matching bare ID / case mismatch must NOT be stripped
            let unknown_yaml = "\
model:
  provider: custom:team
  default: team/unlisted-model
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    models:
      deepseek-v4.1-flash:
        context_length: 128000
";
            let unknown_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, unknown_yaml).unwrap(),
            )
            .unwrap();
            assert_eq!(unknown_live[0].model, "team/unlisted-model");

            let case_mismatch_yaml = "\
model:
  provider: custom:team
  default: team/DeepSeek-V4.1-Flash
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    models:
      deepseek-v4.1-flash:
        context_length: 128000
";
            let case_mismatch_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, case_mismatch_yaml).unwrap(),
            )
            .unwrap();
            assert_eq!(case_mismatch_live[0].model, "team/DeepSeek-V4.1-Flash");

            // Matching exact mixed-case bare ID preserves case and metadata
            let mixed_case_yaml = "\
model:
  provider: custom:team
  default: team/DeepSeek-V4.1-Flash
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    models:
      DeepSeek-V4.1-Flash:
        context_length: 128000
        name: Mixed
";
            let mixed_case_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, mixed_case_yaml).unwrap(),
            )
            .unwrap();
            assert_eq!(mixed_case_live[0].model, "DeepSeek-V4.1-Flash");
            assert_eq!(mixed_case_live[0].models.len(), 1);
            assert_eq!(mixed_case_live[0].models[0].name, "Mixed");

            // 3. Aggregator openrouter/auto and another provider with the same bare model name are preserved
            let other_yaml = "\
model:
  provider: custom:team
  default: other/deepseek-v4.1-flash
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    models:
      deepseek-v4.1-flash:
        context_length: 128000
      openrouter/auto: {}
      model-a/TeamB: {}
  other:
    base_url: http://127.0.0.1:3066/v1
    models:
      deepseek-v4.1-flash:
        context_length: 64000
";
            let other_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, other_yaml).unwrap(),
            )
            .unwrap();
            let team = other_live
                .iter()
                .find(|p| p.native.source_id == "team")
                .unwrap();
            let other = other_live
                .iter()
                .find(|p| p.native.source_id == "other")
                .unwrap();
            assert_eq!(team.model, "other/deepseek-v4.1-flash");
            assert!(team.models.iter().any(|m| m.id == "openrouter/auto"));
            assert!(team.models.iter().any(|m| m.id == "model-a/TeamB"));
            assert!(!other.enabled);
            assert_eq!(other.model, "deepseek-v4.1-flash");
            assert_eq!(other.models[0].context_window, Some(64_000));

            let openrouter_yaml = "\
model:
  provider: openrouter
  default: openrouter/auto
providers:
  openrouter:
    base_url: https://openrouter.ai/api/v1
    models:
      openrouter/auto: {}
";
            let openrouter_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, openrouter_yaml).unwrap(),
            )
            .unwrap();
            assert_eq!(openrouter_live[0].model, "openrouter/auto");
            assert_eq!(openrouter_live[0].models.len(), 1);

            // 4. Standalone custom selector never strips provider prefix
            let custom_yaml = "\
model:
  provider: custom
  default: team/deepseek-v4.1-flash
  base_url: http://127.0.0.1:3065/v1
providers:
  team:
    base_url: http://127.0.0.1:3065/v1
    models:
      deepseek-v4.1-flash:
        context_length: 128000
";
            let custom_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, custom_yaml).unwrap(),
            )
            .unwrap();
            assert_eq!(custom_live[0].model, "team/deepseek-v4.1-flash");

            let named_custom_yaml = "\
model:
  provider: custom
  default: custom/deepseek-v4.1-flash
providers:
  custom:
    base_url: http://127.0.0.1:3065/v1
    models:
      deepseek-v4.1-flash:
        context_length: 128000
";
            let named_custom_live = clients::read(
                def,
                &config_path,
                &files::parse(def.format, named_custom_yaml).unwrap(),
            )
            .unwrap();
            assert_eq!(named_custom_live[0].model, "custom/deepseek-v4.1-flash");
        },
    );
}

#[test]
fn imports_and_roundtrips_route_scoped_model_aliases_for_bare_and_custom_routes() {
    test_support::isolated(
        concat!(module_path!(), "::imports_and_roundtrips_route_scoped_model_aliases_for_bare_and_custom_routes"),
        || {
            let def = registry::find("hermes").expect("hermes def");
            for selector in ["team", "custom:team"] {
                let raw_dir = crate::paths::config_dir().join(format!(".hermes-alias-{}", selector.replace(':', "-")));
                std::fs::create_dir_all(&raw_dir).unwrap();
                let dir = std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir);
                let config_path = dir.join("config.yaml");
                let yaml = format!(
                    "model:\n  provider: {selector}\n  default: top-team\n  aliases:\n    # nested alias comment\n    nested-str: team/deepseek-v4.1-flash\n    nested-inherit: deepseek-v4.1-flash\n    nested-obj:\n      model: deepseek-v4.1-flash\n      provider: team\n      key_env: FAKE_NESTED_KEY_REF\n    other-str: other/gpt-5.4\n    shadowed: team/deepseek-v4.1-flash\nmodel_aliases:\n  # alias comment\n  top-team:\n    model: deepseek-v4.1-flash\n    provider: team\n    base_url: http://127.0.0.1:3065/v1\n    api_key: fake-alias-key-invalid\n    key_env: FAKE_ALIAS_KEY_REF\n  custom-same-url:\n    model: deepseek-v4.1-flash\n    base_url: http://127.0.0.1:3065/v1\n  conflict-model:\n    model: deepseek-v4.1-flash\n    provider: team\n  Shadowed:\n    model: gpt-5.4\n    provider: other\n  other-top:\n    model: gpt-5.4\n    provider: other\n    api_key: fake-other-key-invalid\nproviders:\n  team:\n    base_url: http://127.0.0.1:3065/v1\n    api_mode: chat_completions\n    key_env: FAKE_TEAM_KEY_REF\n    models:\n      deepseek-v4.1-flash:\n        context_length: 128000\n        name: Flash\n      conflict-model:\n        context_length: 96000\n        name: Native\n  other:\n    base_url: http://127.0.0.1:3066/v1\n    api_mode: chat_completions\n    key_env: FAKE_OTHER_KEY_REF\n    models:\n      gpt-5.4: {{}}\n"
                );
                std::fs::write(&config_path, &yaml).unwrap();
                let parsed = files::parse(def.format, &yaml).unwrap();
                let live = clients::read(def, &config_path, &parsed).unwrap();
                let team = live.iter().find(|p| p.native.source_id == "team").unwrap();
                let other = live.iter().find(|p| p.native.source_id == "other").unwrap();
                let team_ids: Vec<&str> = team.models.iter().map(|m| m.id.as_str()).collect();
                let other_ids: Vec<&str> = other.models.iter().map(|m| m.id.as_str()).collect();

                assert_eq!(team.model, "top-team");
                assert_eq!(team.env_key, "FAKE_TEAM_KEY_REF");
                assert!(team.api_key.is_empty());
                assert_eq!(team_ids.len(), 6);
                for id in ["deepseek-v4.1-flash", "conflict-model", "top-team", "nested-str", "nested-inherit", "nested-obj"] {
                    assert!(team_ids.contains(&id), "team should expose {id}");
                }
                for excluded in ["custom-same-url", "other-str", "other-top", "shadowed", "Shadowed"] {
                    assert!(!team_ids.contains(&excluded), "team must exclude {excluded}");
                }
                let conflict = team.models.iter().find(|m| m.id == "conflict-model").unwrap();
                assert_eq!(conflict.context_window, Some(96_000));
                assert_eq!(conflict.name, "Native");
                for id in ["gpt-5.4", "other-str", "other-top", "Shadowed"] {
                    assert!(other_ids.contains(&id), "other should expose {id}");
                }
                assert!(!other_ids.contains(&"top-team") && !other_ids.contains(&"nested-inherit") && !other_ids.contains(&"shadowed"));

                let mut edited = team.clone();
                edited.name = "Team With Aliases".into();
                edited.model = "nested-obj".into();
                let pv = preview::create(def, &config_path, &edited, "default", 3065).unwrap();
                apply::apply(def, &config_path, &edited, "default", pv["token"].as_str().unwrap(), 3065).unwrap();

                let written = std::fs::read_to_string(&config_path).unwrap();
                assert!(written.contains("# alias comment") && written.contains("# nested alias comment"));
                let after = files::parse(def.format, &written).unwrap();
                assert_eq!(after["model_aliases"], parsed["model_aliases"]);
                assert_eq!(after["model"]["aliases"], parsed["model"]["aliases"]);
                assert_eq!(after["providers"]["other"], parsed["providers"]["other"]);
                assert_eq!(after["model"]["provider"], "custom:team");
                assert_eq!(after["model"]["default"], "nested-obj");
                assert_eq!(after["providers"]["team"]["model"], "nested-obj");
                let after_models = after["providers"]["team"]["models"].as_object().unwrap();
                assert_eq!(after["providers"]["team"]["models"], parsed["providers"]["team"]["models"]);
                assert_eq!(after_models.len(), 2);
                for alias in ["top-team", "nested-str", "nested-inherit", "nested-obj", "custom-same-url"] {
                    assert!(!after_models.contains_key(alias));
                }
                let models_json = serde_json::to_string(&after["providers"]["team"]["models"]).unwrap();
                for leaked in ["fake-alias-key-invalid", "FAKE_ALIAS_KEY_REF", "FAKE_NESTED_KEY_REF", "fake-other-key-invalid", "base_url", "api_key", "key_env"] {
                    assert!(!models_json.contains(leaked));
                }

                let reread = clients::read(def, &config_path, &after).unwrap();
                let team2 = reread.iter().find(|p| p.native.source_id == "team").unwrap();
                assert_eq!(team2.model, "nested-obj");
                assert_eq!(team2.models.len(), 6);
                assert!(clients::equivalent(def, &config_path, &edited, team2));
                assert!(team2.models.iter().any(|m| m.id == "top-team"));
                assert!(team2.models.iter().any(|m| m.id == "nested-obj"));
                assert_eq!(team2.env_key, "FAKE_TEAM_KEY_REF");
                assert!(team2.api_key.is_empty());
            }
        },
    );
}

#[test]
fn gateway_write_rewrites_spaced_provider_models_deduplicates_bare_and_validates_roundtrip() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::gateway_write_rewrites_spaced_provider_models_deduplicates_bare_and_validates_roundtrip"
        ),
        || {
            let db_dir = tempfile::tempdir().expect("创建临时库目录失败");
            let db = crate::server::db::Db::open(&db_dir.path().join("agent2api.db"))
                .expect("打开临时库失败");
            crate::server::config::init(Some(db));
            assert!(crate::server::config::set_routing(
                crate::server::config::RoutingPatch {
                    provider_prefixed_models: Some(true),
                    ..Default::default()
                }
            ));
            assert!(crate::server::config::replace_api_keys(json!([{
                "id": "k-hermes",
                "name": "Hermes Key",
                "key": "sk-hermes-test-key",
                "enabled": true,
                "allowedProviders": [],
                "allowedModels": [],
            }])));
            crate::server::core::custom_providers::create(&json!({
                "name": "Today AI（国内站）",
                "protocol": crate::server::core::custom_providers::PROTOCOL_CHAT_COMPLETIONS,
                "baseUrl": "https://today.example.com/v1",
            }))
            .unwrap();
            crate::server::core::custom_providers::create(&json!({
                "name": "腾讯 Marvis",
                "protocol": crate::server::core::custom_providers::PROTOCOL_CHAT_COMPLETIONS,
                "baseUrl": "https://marvis.example.com/v1",
            }))
            .unwrap();

            let def = registry::find("hermes").expect("hermes def");
            let raw_dir = crate::paths::config_dir().join(".hermes-spaced-gw");
            std::fs::create_dir_all(&raw_dir).unwrap();
            let dir = std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir);
            let config_path = dir.join("config.yaml");

            let mut p = Profile::new(
                "hermes-gw",
                "Agent2API",
                "openai_chat",
                "http://127.0.0.1:3065/hermes/v1",
            );
            p.kind = "gateway".into();
            p.auth_mode = "gateway".into();
            p.gateway_key_id = "k-hermes".into();
            p.model = "deepseek-v4.1-flash/WorkBuddy 国内版".into();
            p.models = vec![
                Model {
                    id: "deepseek-v4.1-flash".into(),
                    context_window: Some(64_000),
                    ..Default::default()
                },
                Model {
                    id: "deepseek-v4.1-flash/WorkBuddy 国内版".into(),
                    context_window: Some(128_000),
                    ..Default::default()
                },
                Model {
                    id: "kimi-k3.2-flash/Today AI（国内站）".into(),
                    context_window: Some(128_000),
                    ..Default::default()
                },
                Model {
                    id: "deepseek-v4.1-flash-official/腾讯 Marvis".into(),
                    context_window: Some(128_000),
                    ..Default::default()
                },
                Model {
                    id: "claude-opus-4-6".into(),
                    context_window: Some(200_000),
                    ..Default::default()
                },
            ];
            p.native.source_id = "agent2api".into();

            let mut value = json!({});
            let mut warnings = Vec::new();
            super::write(&config_path, &mut value, &p, "default", &mut warnings).unwrap();

            assert_eq!(
                value.pointer("/model/default").and_then(|v| v.as_str()),
                Some("WorkBuddy-国内版/deepseek-v4.1-flash")
            );
            assert_eq!(
                value.pointer("/model/context_length").and_then(|v| v.as_u64()),
                Some(128_000)
            );
            let models_obj = value
                .pointer("/providers/agent2api/models")
                .and_then(|v| v.as_object())
                .unwrap();
            assert_eq!(models_obj.len(), 4);
            assert!(!models_obj.contains_key("deepseek-v4.1-flash"));
            for key in [
                "WorkBuddy-国内版/deepseek-v4.1-flash",
                "Today-AI（国内站）/kimi-k3.2-flash",
                "腾讯-Marvis/deepseek-v4.1-flash-official",
                "claude-opus-4-6",
            ] {
                assert!(models_obj.contains_key(key), "missing {key}");
                assert!(!key.chars().any(char::is_whitespace), "space in {key}");
            }

            let written = serde_yaml::to_string(&value).unwrap();
            let parsed = files::parse(def.format, &written).unwrap();
            let mut live = clients::read(def, &config_path, &parsed).unwrap();
            assert_eq!(live.len(), 1);
            live[0].kind = "gateway".into();
            live[0].auth_mode = "gateway".into();
            live[0].gateway_key_id = "k-hermes".into();
            assert_eq!(live[0].model, "WorkBuddy-国内版/deepseek-v4.1-flash");

            let catalog_ids: std::collections::HashSet<String> = [
                "deepseek-v4.1-flash/workbuddy 国内版",
                "kimi-k3.2-flash/today ai（国内站）",
                "deepseek-v4.1-flash-official/腾讯 marvis",
                "claude-opus-4-6",
            ]
            .into_iter()
            .map(str::to_string)
            .collect();
            super::super::super::catalog::validate_profile_against_ids(&live[0], &catalog_ids)
                .expect("读回的无空格 Hermes 模型 ID 应通过目录校验");

            // 若用户显式将裸名设为默认模型，写入时必须保留裸名不丢默认模型
            let mut bare_default = p.clone();
            bare_default.model = "deepseek-v4.1-flash".into();
            let mut bare_value = json!({});
            let mut bare_warnings = Vec::new();
            super::write(
                &config_path,
                &mut bare_value,
                &bare_default,
                "default",
                &mut bare_warnings,
            )
            .unwrap();
            let bare_models = bare_value
                .pointer("/providers/agent2api/models")
                .and_then(|v| v.as_object())
                .unwrap();
            assert_eq!(
                bare_value.pointer("/model/default").and_then(|v| v.as_str()),
                Some("deepseek-v4.1-flash")
            );
            assert!(bare_models.contains_key("deepseek-v4.1-flash"));
            assert!(bare_models.contains_key("WorkBuddy-国内版/deepseek-v4.1-flash"));
        },
    );
}
