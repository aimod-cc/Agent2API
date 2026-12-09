use super::super::{Model, Profile};
use super::{merge, native_entry, native_id, set, string};
use serde_json::{json, Value};

pub fn read(value: &Value) -> Result<Vec<Profile>, String> {
    let version = value
        .get("schemaVersion")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    if version != 1 {
        return Err(format!("ZCode 配置 schema {version} 尚未适配，已停止写入"));
    }
    let Some(rules) = value
        .pointer("/config/providerConfigRules/providerRules")
        .and_then(Value::as_array)
    else {
        if value.as_object().is_some_and(|v| v.is_empty()) {
            return Ok(Vec::new());
        }
        return Err("ZCode 缺少 providerRules，不能使用通用配置写入".into());
    };
    let model_rules = value
        .pointer("/config/modelConfigRules/providerModelRules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let manual_rules = value
        .pointer("/config/modelConfigRules/manualProviderModelRules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut profiles = Vec::new();
    for rule in rules {
        let id = string(rule, "providerId");
        let base = rule
            .pointer("/config/api/baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("");
        if id.is_empty() || base.is_empty() {
            continue;
        }
        let protocol = match rule
            .pointer("/config/api/type")
            .and_then(Value::as_str)
            .unwrap_or("")
        {
            "openai-chat-completions" => "openai_chat",
            "openai-responses" => "responses",
            "anthropic-messages" => "anthropic",
            "google-generative-ai" => "gemini",
            other => other,
        };
        let mut profile = Profile::new(&id, &string(rule, "providerName"), protocol, base);
        profile.enabled = rule
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        profile.default = false;
        profile.api_key = rule
            .pointer("/config/access/apiKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into();
        profile.native.entry = rule.clone();
        let mine = |rule: &&Value| rule.get("providerId").and_then(Value::as_str) == Some(&id);
        profile.native.model_entries =
            Value::Array(model_rules.iter().filter(mine).cloned().collect());
        profile.native.manual_model_entries =
            Value::Array(manual_rules.iter().filter(mine).cloned().collect());
        let mut ids = rule
            .pointer("/config/personalModelIds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for item in model_rules.iter().chain(&manual_rules).filter(|item| string(item, "providerId") == id) {
            if let Some(model) = item.get("modelId").filter(|model| model.is_string()) {
                if !ids.contains(model) { ids.push(model.clone()); }
            }
        }
        for model_id in ids.iter().filter_map(Value::as_str) {
            let mut config = json!({});
            for item in model_rules.iter().chain(&manual_rules).filter(|rule| {
                rule.get("providerId").and_then(Value::as_str) == Some(&id)
                    && rule.get("modelId").and_then(Value::as_str) == Some(model_id)
            }) {
                config = merge(Some(&config), item.get("config").unwrap_or(&Value::Null));
            }
            let reasoning_levels = config.pointer("/optionSpecs/reasoningLevel/values")
                .and_then(Value::as_array).map(|values| values.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
                .unwrap_or_default();
            profile.models.push(Model {
                id: model_id.into(),
                name: model_id.into(),
                context_window: config
                    .pointer("/properties/contextWindow")
                    .and_then(Value::as_u64),
                max_output_tokens: config
                    .pointer("/optionSpecs/maxOutputTokens/max")
                    .and_then(Value::as_u64),
                supports_images: config
                    .pointer("/properties/inputFormat/supportsImage")
                    .and_then(Value::as_bool),
                supports_video: config.pointer("/properties/inputFormat/supportsVideo").and_then(Value::as_bool),
                supports_tools: config.pointer("/properties/supportsToolCall").and_then(Value::as_bool),
                supports_reasoning: (!reasoning_levels.is_empty()).then(|| reasoning_levels.iter()
                    .any(|level| !matches!(level.as_str(), "disabled" | "none" | "off"))),
                reasoning_levels,
                ..Default::default()
            });
        }
        profiles.push(profile);
    }
    Ok(profiles)
}

pub fn write(value: &mut Value, profile: &Profile) -> Result<(), String> {
    let version = value
        .get("schemaVersion")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    if version != 1 {
        return Err("ZCode 原生配置版本暂不支持".into());
    }
    if value
        .pointer("/config/providerConfigRules/providerRules")
        .is_none()
        && !value.as_object().is_some_and(|v| v.is_empty())
    {
        return Err("ZCode 配置缺少原生 providerRules".into());
    }
    let id = native_id(profile);
    let rules = value
        .pointer("/config/providerConfigRules/providerRules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let existing = rules
        .iter()
        .find(|v| v.get("providerId").and_then(Value::as_str) == Some(&id));
    let mut rule = native_entry(existing, &profile.native.entry)?;
    set(&mut rule, &["providerId"], json!(id))?;
    set(&mut rule, &["providerName"], json!(profile.name))?;
    set(&mut rule, &["enabled"], json!(profile.enabled))?;
    if rule.pointer("/config/group").is_none() {
        set(&mut rule, &["config", "group"], json!("standard-personal"))?;
    }
    let api_type = match profile.protocol.as_str() {
        "anthropic" => "anthropic-messages",
        "responses" => "openai-responses",
        "gemini" => "google-generative-ai",
        _ => "openai-chat-completions",
    };
    let protocol_changed = rule
        .pointer("/config/api/type")
        .and_then(Value::as_str)
        .is_some_and(|prev| prev != api_type);
    set(&mut rule, &["config", "api", "type"], json!(api_type))?;
    set(
        &mut rule,
        &["config", "api", "baseUrl"],
        json!(profile.base_url),
    )?;
    if let Some(key) = super::super::validate::credential(profile)? {
        set(&mut rule, &["config", "access", "type"], json!("api-key"))?;
        set(&mut rule, &["config", "access", "apiKey"], json!(key))?;
    }
    let mut ids = rule
        .pointer("/config/personalModelIds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for model in &profile.models {
        if !ids.iter().any(|v| v.as_str() == Some(&model.id)) {
            ids.push(json!(model.id));
        }
    }
    set(&mut rule, &["config", "personalModelIds"], json!(ids))?;
    let mut order = rule
        .pointer("/config/modelOrder")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for id in &ids {
        if !order.contains(id) {
            order.push(id.clone());
        }
    }
    set(&mut rule, &["config", "modelOrder"], json!(order))?;
    let mut next = rules;
    if let Some(index) = next
        .iter()
        .position(|v| v.get("providerId").and_then(Value::as_str) == Some(&id))
    {
        next[index] = rule;
    } else {
        next.push(rule);
    }
    set(value, &["schemaVersion"], json!(1))?;
    set(
        value,
        &["config", "providerConfigRules", "providerRules"],
        json!(next),
    )?;
    let mut order = value
        .pointer("/config/providerOrder")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !order.iter().any(|v| v.as_str() == Some(&id)) {
        order.push(json!(id));
    }
    set(value, &["config", "providerOrder"], json!(order))?;
    super::zcode_models::write(value, profile, &id, protocol_changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::agents::{clients, native, registry, validate};
    use std::path::Path;

    fn gemini_model() -> Model {
        Model {
            id: "gemini-4-neon".into(),
            name: "Gemini 4 Neon".into(),
            context_window: Some(1_048_576),
            max_output_tokens: Some(65_536),
            supports_tools: Some(true),
            supports_images: Some(true),
            supports_video: Some(true),
            supports_reasoning: Some(true),
            reasoning_levels: vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ],
            effort: String::new(),
        }
    }

    #[test]
    fn zcode_gemini_gateway_roundtrip_and_option_maps() {
        let def = registry::find("zcode").expect("zcode def");
        assert!(def.protocols.contains(&"gemini"));

        let mut doc = json!({});
        let mut profile = Profile::new(
            "p-gemini",
            "Agent2API Gemini",
            "gemini",
            "http://127.0.0.1:3065/v1beta",
        );
        profile.kind = "gateway".into();
        profile.auth_mode = "key".into();
        profile.api_key = "sk-gateway-gemini".into();
        profile.enabled = true;
        profile.native.source_id.clear();
        profile.models = vec![
            gemini_model(),
            Model {
                id: "gemini-fast-no-think".into(),
                name: "Gemini Fast".into(),
                context_window: Some(128_000),
                max_output_tokens: Some(8_192),
                supports_tools: Some(true),
                supports_images: Some(true),
                supports_video: Some(false),
                supports_reasoning: Some(false),
                reasoning_levels: Vec::new(),
                effort: String::new(),
            },
        ];

        assert!(validate::profile(def, &profile).is_ok());
        write(&mut doc, &profile).expect("zcode gemini write should succeed");

        let rule = &doc["config"]["providerConfigRules"]["providerRules"][0];
        assert_eq!(rule["config"]["api"]["type"], json!("google-generative-ai"));
        assert_eq!(
            rule["config"]["api"]["baseUrl"],
            json!("http://127.0.0.1:3065/v1beta")
        );

        let model_rules = doc["config"]["modelConfigRules"]["providerModelRules"]
            .as_array()
            .expect("providerModelRules array");
        let neon = model_rules
            .iter()
            .find(|item| item["modelId"] == "gemini-4-neon")
            .expect("gemini-4-neon rule");
        assert_eq!(
            neon["config"]["optionSpecs"]["maxOutputTokens"]["map"],
            json!(r#"{"generationConfig": {"maxOutputTokens": maxOutputTokens}}"#)
        );
        assert_eq!(
            neon["config"]["optionSpecs"]["reasoningLevel"]["map"],
            json!(r#"reasoningLevel == "none" || reasoningLevel == "off" || reasoningLevel == "disabled" ? {} : {"generationConfig": {"thinkingConfig": {"thinkingLevel": reasoningLevel}}}"#)
        );
        assert_eq!(
            neon["config"]["optionSpecs"]["reasoningLevel"]["values"],
            json!(["low", "medium", "high", "xhigh"])
        );

        let no_think = model_rules
            .iter()
            .find(|item| item["modelId"] == "gemini-fast-no-think")
            .expect("no-think rule");
        assert_eq!(
            no_think["config"]["optionSpecs"]["reasoningLevel"],
            json!({ "values": ["disabled"], "map": "{}" })
        );

        let live = read(&doc).expect("read back zcode config");
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].protocol, "gemini");
        assert_eq!(live[0].base_url, "http://127.0.0.1:3065/v1beta");
        assert_eq!(live[0].api_key, "sk-gateway-gemini");
        assert!(native::editable(def, &live[0]));
        assert!(clients::equivalent(
            def,
            Path::new("provider_config.json"),
            &profile,
            &live[0]
        ));
    }

    #[test]
    fn switching_protocol_clears_stale_option_maps_and_preserves_google_interactions_readonly() {
        let def = registry::find("zcode").expect("zcode def");
        let mut doc = json!({
            "schemaVersion": 1,
            "config": {
                "providerOrder": ["agent2api-p-1", "google-native"],
                "providerConfigRules": {
                    "providerRules": [
                        {
                            "providerId": "agent2api-p-1",
                            "providerName": "Agent2API",
                            "enabled": true,
                            "config": {
                                "group": "standard-personal",
                                "access": { "type": "api-key", "apiKey": "sk-old" },
                                "api": { "type": "openai-chat-completions", "baseUrl": "http://127.0.0.1:3065/v1" },
                                "personalModelIds": ["gemini-4-neon", "deepseek-chat"],
                                "modelOrder": ["gemini-4-neon", "deepseek-chat"]
                            }
                        },
                        {
                            "providerId": "google-native",
                            "providerName": "Google Interactions",
                            "enabled": true,
                            "config": {
                                "group": "standard-personal",
                                "access": { "type": "api-key", "apiKey": "AIza-test" },
                                "api": { "type": "google-interactions", "baseUrl": "https://generativelanguage.googleapis.com/v1beta" },
                                "personalModelIds": ["gemini-4-neon"]
                            }
                        }
                    ]
                },
                "modelConfigRules": {
                    "providerModelRules": [
                        {
                            "providerId": "agent2api-p-1",
                            "modelId": "gemini-4-neon",
                            "config": {
                                "enabled": true,
                                "optionSpecs": {
                                    "maxOutputTokens": { "max": 65536, "map": "{\"max_tokens\": maxOutputTokens}" },
                                    "reasoningLevel": { "values": ["low", "high"], "map": "{\"reasoning_effort\": reasoningLevel}" }
                                }
                            }
                        },
                        {
                            "providerId": "agent2api-p-1",
                            "modelId": "deepseek-chat",
                            "config": {
                                "enabled": true,
                                "optionSpecs": {
                                    "maxOutputTokens": { "max": 32768, "map": "{\"max_tokens\": maxOutputTokens}" }
                                }
                            }
                        }
                    ],
                    "manualProviderModelRules": []
                }
            }
        });

        let live = read(&doc).expect("read existing zcode config");
        let interactions = live
            .iter()
            .find(|p| p.native.source_id == "google-native")
            .expect("google-interactions entry");
        assert_eq!(interactions.protocol, "google-interactions");
        assert!(
            !native::editable(def, interactions),
            "google-interactions 应保持只读，避免误改写为 google-generative-ai"
        );

        // 将原有 openai-chat-completions 自定义配置切换为 Gemini（非网关模式，验证旧 map 被清理而非残留 max_tokens）
        let mut edited = live
            .iter()
            .find(|p| p.native.source_id == "agent2api-p-1")
            .expect("agent2api-p-1 entry")
            .clone();
        edited.kind = "official".into();
        edited.protocol = "gemini".into();
        edited.base_url = "https://generativelanguage.googleapis.com/v1beta".into();
        edited.auth_mode = "key".into();
        edited.api_key = "AIza-custom".into();

        assert!(validate::profile(def, &edited).is_ok());
        write(&mut doc, &edited).expect("switch protocol write should succeed");

        let model_rules = doc["config"]["modelConfigRules"]["providerModelRules"]
            .as_array()
            .unwrap();
        let neon = model_rules
            .iter()
            .find(|item| item["providerId"] == "agent2api-p-1" && item["modelId"] == "gemini-4-neon")
            .unwrap();
        assert!(neon["config"]["optionSpecs"]["maxOutputTokens"].get("map").is_none());
        assert_eq!(neon["config"]["optionSpecs"]["maxOutputTokens"]["max"], json!(65536));
        assert!(neon["config"]["optionSpecs"]["reasoningLevel"].get("map").is_none());
        assert_eq!(neon["config"]["optionSpecs"]["reasoningLevel"]["values"], json!(["low", "high"]));

        let ds = model_rules
            .iter()
            .find(|item| item["providerId"] == "agent2api-p-1" && item["modelId"] == "deepseek-chat")
            .unwrap();
        assert!(ds["config"]["optionSpecs"]["maxOutputTokens"].get("map").is_none());
        assert_eq!(ds["config"]["optionSpecs"]["maxOutputTokens"]["max"], json!(32768));

        // 另一个 google-interactions 条目应原样保留
        let kept = doc["config"]["providerConfigRules"]["providerRules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["providerId"] == "google-native")
            .unwrap();
        assert_eq!(kept["config"]["api"]["type"], json!("google-interactions"));
    }
}
