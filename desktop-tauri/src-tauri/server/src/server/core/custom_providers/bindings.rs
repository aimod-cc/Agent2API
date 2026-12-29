//! 自定义提供商的对外绑定；原始 ID 和别名各自控制可见性及路由。

use serde_json::{json, Value};

use crate::server::core::capability;
use crate::server::core::model_meta;
use crate::server::core::models::model_id;

use std::collections::{HashMap, HashSet};

use crate::server::errors::GatewayError;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedBinding {
    pub model: String,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
}

fn service_tier_of(entry: &Value) -> Option<String> {
    entry
        .get("serviceTier")
        .and_then(Value::as_str)
        .and_then(crate::server::core::service_tier::normalize)
        .filter(|tier| matches!(*tier, "priority" | "ultrafast"))
        .map(str::to_string)
}

pub(super) fn normalize(models: &mut [Value], mappings: &mut Vec<Value>) {
    for model in models.iter_mut() {
        let id = model_id(model);
        if let Some(legacy) = mappings.iter().find(|mapping| {
            text(mapping, "alias") == id && text(mapping, "target").eq_ignore_ascii_case(&id)
        }) {
            model["enabled"] = Value::Bool(enabled(model) && enabled(legacy));
            if !text(legacy, "reasoning").is_empty() {
                model["reasoning"] = legacy["reasoning"].clone();
            }
            if let Some(tier) = service_tier_of(legacy) {
                model["serviceTier"] = Value::String(tier);
            }
        }
    }
    mappings.retain(|mapping| {
        !(models.iter().any(|model| {
            let id = model_id(model);
            text(mapping, "alias") == id && text(mapping, "target").eq_ignore_ascii_case(&id)
        }))
    });
    let mut claimed = models
        .iter()
        .filter(|model| enabled(model))
        .map(|model| model_id(model).to_ascii_lowercase())
        .collect::<HashSet<_>>();
    for carried in [true, false] {
        for mapping in mappings.iter_mut().filter(|mapping| {
            models
                .iter()
                .any(|model| model_id(model).eq_ignore_ascii_case(text(mapping, "target")))
                == carried
        }) {
            if enabled(mapping) && !claimed.insert(text(mapping, "alias").to_ascii_lowercase()) {
                mapping["enabled"] = Value::Bool(false);
            }
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn enabled(value: &Value) -> bool {
    value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn bindings(models: &[Value], mappings: &[Value]) -> Vec<(String, String, String, bool)> {
    models
        .iter()
        .map(|model| {
            let id = model_id(model);
            let lower = id.to_ascii_lowercase();
            (id, lower.clone(), lower, enabled(model))
        })
        .chain(mappings.iter().map(|mapping| {
            let alias = text(mapping, "alias").to_string();
            let lower_alias = alias.to_ascii_lowercase();
            (
                alias,
                lower_alias,
                text(mapping, "target").to_ascii_lowercase(),
                enabled(mapping),
            )
        }))
        .collect()
}

pub(super) fn validate_change(
    previous: &Value,
    models: &[Value],
    mappings: &[Value],
) -> Result<(), GatewayError> {
    let old_models = previous
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let old_mappings = previous
        .get("mappings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let previous = bindings(old_models, old_mappings);
    let mut active = HashMap::new();
    for (raw_alias, alias, target, enabled) in bindings(models, mappings) {
        if !previous.iter().any(|(old_raw, _, old_target, _)| {
            old_raw == &raw_alias && old_target == &target
        }) && previous.iter().any(|(_, old_alias, old_target, enabled)| {
            old_alias == &alias && old_target != &target && *enabled
        }) {
            return Err(GatewayError::with_status(
                409,
                format!("模型 ID「{raw_alias}」在该提供商已有启用绑定，请先关闭它再添加"),
            ));
        }
        if enabled && active.insert(alias.clone(), target).is_some() {
            return Err(GatewayError::with_status(
                409,
                format!("模型 ID「{raw_alias}」不能同时启用多个绑定"),
            ));
        }
    }
    for mapping in mappings {
        if !models
            .iter()
            .any(|model| model_id(model).eq_ignore_ascii_case(text(mapping, "target")))
        {
            let previous = old_mappings.iter().find(|old| {
                text(old, "alias") == text(mapping, "alias")
                    && text(old, "target").eq_ignore_ascii_case(text(mapping, "target"))
            });
            if previous.is_none()
                || (enabled(mapping) && previous.is_some_and(|previous| !enabled(previous)))
            {
                return Err(GatewayError::bad_request(format!(
                    "该提供商的清单里没有模型「{}」",
                    text(mapping, "target")
                )));
            }
        }
    }
    Ok(())
}

pub fn resolve_binding(provider: &Value, requested: &str) -> Option<ResolvedBinding> {
    if !provider
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let models = provider.get("models").and_then(Value::as_array)?;
    let mappings = provider
        .get("mappings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let level = |entry: &Value| {
        entry
            .get("reasoning")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    if let Some(model) = models
        .iter()
        .find(|model| model_id(model).eq_ignore_ascii_case(requested))
    {
        let native_id = model_id(model);
        let default = mappings.iter().find(|mapping| {
            mapping
                .get("alias")
                .and_then(Value::as_str)
                .is_some_and(|alias| alias == native_id)
                && mapping
                    .get("target")
                    .and_then(Value::as_str)
                    .is_some_and(|target| target.eq_ignore_ascii_case(&native_id))
        });
        if model
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true)
            && default.map_or(true, |mapping| {
                mapping
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true)
            })
        {
            return Some(ResolvedBinding {
                model: native_id,
                reasoning: default.and_then(level).or_else(|| level(model)),
                service_tier: default.and_then(service_tier_of).or_else(|| service_tier_of(model)),
            });
        }
    }
    mappings.iter().find_map(|mapping| {
        let alias = mapping.get("alias")?.as_str()?;
        let target = mapping.get("target")?.as_str()?;
        if !alias.eq_ignore_ascii_case(requested)
            || !mapping
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true)
        {
            return None;
        }
        // target 的 enabled 只控制原始 ID，不能阻止别名（含仅大小写不同的别名）调用它。
        let model = models
            .iter()
            .find(|model| model_id(model).eq_ignore_ascii_case(target))?;
        let native_id = model_id(model);
        if alias == native_id {
            return None;
        }
        Some(ResolvedBinding {
            model: native_id,
            reasoning: level(mapping),
            service_tier: service_tier_of(mapping),
        })
    })
}

pub fn resolve(provider: &Value, requested: &str) -> Option<(String, Option<String>)> {
    resolve_binding(provider, requested).map(|binding| (binding.model, binding.reasoning))
}

/// 已由路由分组选定上游目标模型时的直接解析（不经别名重定向）：
/// 只查 `models[]` 中对应的原始模型条目，返回清单中的精确大小写、默认思考等级与速度档位绑定。
pub fn resolve_direct_binding(provider: &Value, target_model: &str) -> Option<ResolvedBinding> {
    if !provider
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let models = provider.get("models").and_then(Value::as_array)?;
    let mappings = provider
        .get("mappings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let level = |entry: &Value| {
        entry
            .get("reasoning")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let model = models
        .iter()
        .find(|model| model_id(model).eq_ignore_ascii_case(target_model))?;
    let native_id = model_id(model);
    let default = mappings.iter().find(|mapping| {
        mapping
            .get("alias")
            .and_then(Value::as_str)
            .is_some_and(|alias| alias == native_id)
            && mapping
                .get("target")
                .and_then(Value::as_str)
                .is_some_and(|target| target.eq_ignore_ascii_case(&native_id))
    });
    Some(ResolvedBinding {
        model: native_id,
        reasoning: default.and_then(level).or_else(|| level(model)),
        service_tier: default.and_then(service_tier_of).or_else(|| service_tier_of(model)),
    })
}

pub fn resolve_direct(provider: &Value, target_model: &str) -> Option<(String, Option<String>)> {
    resolve_direct_binding(provider, target_model).map(|binding| (binding.model, binding.reasoning))
}

/// 把一条自定义提供商模型条目补齐 `models.dev` 元数据并叠加用户能力覆盖。
///
/// 优先级与内置提供商一致：**用户覆盖 > models.dev > 未声明**。
/// 顺序必须为：先对上游真名运行 `model_meta::apply` 补齐能力、来源与参考思考档位，
/// 再叠加用户保存的稀疏 `capabilities` 覆盖并标记为 `"user"`。
/// 返回 `(enriched_item, overridden_keys)`：
/// - `enriched_item` 顶层平铺生效能力位、`capSources`、`reasoningLevels` 等字段；
/// - `overridden_keys` 是用户手动覆盖过的能力键列表（与内置家 `capOverrides` 同形）。
pub fn enrich_model(model_entry: &Value) -> (Value, Vec<String>) {
    let target_id = model_id(model_entry);
    let user_overrides = capability::normalize_object(model_entry.get("capabilities"));
    let overridden = capability::overridden_keys(&user_overrides);
    let mut item = json!({ "id": target_id });
    model_meta::apply(&mut item);
    if !user_overrides.is_empty() {
        capability::apply_overrides(&mut item, &user_overrides);
        model_meta::mark_user(&mut item, &overridden);
    }
    (item, overridden)
}

/// 该家对外的模型条目（`{id, …能力位}`）—— 清单出口与 `/v1/models` 共用。
///
/// 条目的 id 是**对外名**（原始 ID 或某个存活的别名），能力位与 `models.dev` 元数据
/// 均按 **target 的上游真名与登记条目**解析：别名先复用 target 的识别与覆盖结果，
/// 再把 `id` 换成对外名，避免别名绕过 `models.dev` 识别或与原始 ID 声明分叉。
pub fn public_models(provider: &Value) -> Vec<Value> {
    let models = provider
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut names = Vec::new();
    names.extend(
        models
            .iter()
            .filter(|model| enabled(model))
            .map(model_id),
    );
    if let Some(mappings) = provider.get("mappings").and_then(Value::as_array) {
        names.extend(
            mappings
                .iter()
                .filter(|mapping| enabled(mapping))
                .filter_map(|mapping| {
                    mapping
                        .get("alias")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                }),
        );
    }
    let mut result = Vec::new();
    for name in names {
        if name.is_empty()
            || result
                .iter()
                .any(|model| model_id(model).eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let Some((target, _)) = resolve(provider, &name) else {
            continue;
        };
        let fallback_entry = json!({ "id": target });
        let target_entry = models
            .iter()
            .find(|model| model_id(model).eq_ignore_ascii_case(&target))
            .unwrap_or(&fallback_entry);
        let (mut item, _) = enrich_model(target_entry);
        let effective_protocol = super::effective_protocol_of_provider(provider, Some(&target));
        if let Some(object) = item.as_object_mut() {
            object.insert("id".to_string(), Value::String(name));
            if effective_protocol == super::PROTOCOL_IMAGES {
                object.insert("kind".to_string(), Value::String("image".to_string()));
                object.insert("output_modalities".to_string(), json!(["image"]));
                object.insert("supports_image_generation".to_string(), Value::Bool(true));
                object.insert("supports_image_editing".to_string(), Value::Bool(true));
            } else if effective_protocol == super::PROTOCOL_IMAGES_EDITS {
                // 只改图：**不能**标成可生图（否则模型列表与生图入口都以为它能出图）。
                object.insert("kind".to_string(), Value::String("image".to_string()));
                object.insert("output_modalities".to_string(), json!(["image"]));
                object.insert("supports_image_generation".to_string(), Value::Bool(false));
                object.insert("supports_image_editing".to_string(), Value::Bool(true));
            } else if super::is_speech_protocol(&effective_protocol) {
                object.insert("kind".to_string(), Value::String("speech".to_string()));
                object.remove("output_modalities");
                object.remove("supports_image_generation");
                object.remove("supports_image_editing");
            } else if super::is_transcription_protocol(&effective_protocol) {
                object.insert("kind".to_string(), Value::String("transcription".to_string()));
                object.remove("output_modalities");
                object.remove("supports_image_generation");
                object.remove("supports_image_editing");
            } else if effective_protocol == super::PROTOCOL_EMBEDDINGS {
                object.insert("kind".to_string(), Value::String("embedding".to_string()));
            } else if effective_protocol == super::PROTOCOL_RERANK {
                object.insert("kind".to_string(), Value::String("rerank".to_string()));
            } else if effective_protocol == super::PROTOCOL_DECISIONS
                || effective_protocol == super::PROTOCOL_SYSTEMONE
            {
                object.insert("kind".to_string(), Value::String("decision".to_string()));
            }
        }
        result.push(item);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrich_model_fills_modelsdev_and_respects_user_overrides() {
        let entry = json!({
            "id": "deepseek-v4.1-flash",
            "enabled": true,
            "reasoning": ""
        });
        let (enriched, overrides) = enrich_model(&entry);
        assert!(overrides.is_empty());
        assert_eq!(enriched["maxInputTokens"], json!(1_000_000));
        assert_eq!(enriched["maxOutputTokens"], json!(384_000));
        assert_eq!(enriched["supportsToolCall"], json!(true));
        assert_eq!(enriched["supportsImages"], json!(true));
        assert_eq!(enriched["supportsVideo"], json!(false));
        assert_eq!(enriched["supportsReasoning"], json!(true));
        assert_eq!(enriched["capSources"]["maxInputTokens"], json!("modelsdev"));
        assert_eq!(enriched["capSources"]["supportsToolCall"], json!("modelsdev"));
        assert_eq!(enriched["reasoningLevels"], json!(["low", "high", "max"]));
        assert_eq!(enriched["reasoningSource"], json!("modelsdev"));

        let overridden_entry = json!({
            "id": "deepseek-v4.1-flash",
            "capabilities": {
                "maxInputTokens": 128_000,
                "supportsReasoning": false
            }
        });
        let (enriched, overrides) = enrich_model(&overridden_entry);
        assert_eq!(overrides, vec!["maxInputTokens", "supportsReasoning"]);
        assert_eq!(enriched["maxInputTokens"], json!(128_000));
        assert_eq!(enriched["maxOutputTokens"], json!(384_000));
        assert_eq!(enriched["supportsReasoning"], json!(false));
        assert_eq!(enriched["capSources"]["maxInputTokens"], json!("user"));
        assert_eq!(enriched["capSources"]["maxOutputTokens"], json!("modelsdev"));
        assert_eq!(enriched["capSources"]["supportsReasoning"], json!("user"));
        assert_eq!(enriched["reasoningLevels"], json!([]));
    }

    #[test]
    fn public_models_alias_inherits_target_modelsdev_and_overrides() {
        let provider = json!({
            "id": "custom-test12345678",
            "enabled": true,
            "models": [
                {
                    "id": "deepseek-v4.1-flash",
                    "enabled": true,
                    "reasoning": "",
                    "capabilities": { "maxOutputTokens": 65_536 }
                }
            ],
            "mappings": [
                {
                    "alias": "my-fast-alias",
                    "target": "deepseek-v4.1-flash",
                    "enabled": true,
                    "reasoning": ""
                }
            ]
        });
        let items = public_models(&provider);
        let alias_item = items
            .iter()
            .find(|item| model_id(item) == "my-fast-alias")
            .expect("alias item");
        assert_eq!(alias_item["maxInputTokens"], json!(1_000_000));
        assert_eq!(alias_item["maxOutputTokens"], json!(65_536));
        assert_eq!(alias_item["supportsToolCall"], json!(true));
        assert_eq!(alias_item["capSources"]["maxInputTokens"], json!("modelsdev"));
        assert_eq!(alias_item["capSources"]["maxOutputTokens"], json!("user"));
        assert_eq!(alias_item["reasoningLevels"], json!(["low", "high", "max"]));
    }

    #[test]
    fn reasoning_levels_override_beats_modelsdev_and_propagates_to_aliases() {
        let provider = json!({
            "id": "custom-qwenlevels",
            "enabled": true,
            "models": [
                {
                    "id": "qwen3.8-flash-next",
                    "enabled": true,
                    "reasoning": "",
                    "capabilities": {
                        "reasoningLevels": ["low", "medium", "xhigh"]
                    }
                },
                {
                    "id": "deepseek-v4.1-flash",
                    "enabled": true,
                    "reasoning": "",
                    "capabilities": {
                        "reasoningLevels": []
                    }
                }
            ],
            "mappings": [
                {
                    "alias": "qwen-next-fast",
                    "target": "qwen3.8-flash-next",
                    "enabled": true,
                    "reasoning": ""
                }
            ]
        });
        let items = public_models(&provider);
        let alias = items
            .iter()
            .find(|item| model_id(item) == "qwen-next-fast")
            .expect("alias item");
        assert_eq!(alias["reasoningLevels"], json!(["low", "medium", "xhigh"]));
        assert_eq!(alias["reasoningSource"], json!("user"));
        assert!(alias.get("modelsDevLevelsProvider").is_none());
        assert!(alias["modelsDevCanonical"].is_string());

        let cleared = items
            .iter()
            .find(|item| model_id(item) == "deepseek-v4.1-flash")
            .expect("cleared item");
        assert_eq!(cleared["reasoningLevels"], json!([]));
        assert_eq!(cleared["reasoningSource"], json!("user"));
    }

    #[test]
    fn public_models_marks_images_protocol_with_image_capabilities() {
        let provider = json!({
            "id": "custom-imgtest001",
            "enabled": true,
            "protocol": "chat_completions",
            "models": [
                {
                    "id": "gpt-image-1",
                    "enabled": true,
                    "protocol": "images"
                },
                {
                    "id": "gpt-4o",
                    "enabled": true
                }
            ],
            "mappings": [
                {
                    "alias": "draw-hd",
                    "target": "gpt-image-1",
                    "enabled": true
                }
            ]
        });
        let items = public_models(&provider);
        for name in ["gpt-image-1", "draw-hd"] {
            let item = items
                .iter()
                .find(|entry| model_id(entry) == name)
                .expect("image model item");
            assert_eq!(item["kind"], json!("image"));
            assert_eq!(item["output_modalities"], json!(["image"]));
            assert_eq!(item["supports_image_generation"], json!(true));
            assert_eq!(item["supports_image_editing"], json!(true));
        }
        let chat = items
            .iter()
            .find(|entry| model_id(entry) == "gpt-4o")
            .expect("chat model item");
        assert!(chat.get("kind").is_none());
        assert!(chat.get("supports_image_generation").is_none());
    }

    #[test]
    fn case_only_alias_supported_in_normalize_validate_public_and_resolve() {
        let mut models = vec![
            json!({ "id": "Kimi-K3", "enabled": false, "reasoning": "" }),
            json!({ "id": "Other-Model", "enabled": true, "reasoning": "" }),
        ];
        let mut mappings = vec![
            json!({ "alias": "Kimi-K3", "target": "Kimi-K3", "enabled": false, "reasoning": "low" }),
            json!({ "alias": "kimi-k3", "target": "Kimi-K3", "enabled": true, "reasoning": "high" }),
        ];
        normalize(&mut models, &mut mappings);
        // 精确同大小写的旧版自映射被合并并移除，仅大小写不同的别名被保留
        assert_eq!(models[0]["reasoning"], json!("low"));
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0]["alias"], json!("kimi-k3"));
        assert_eq!(mappings[0]["enabled"], json!(true));

        // 默认开启时直接新增仅大小写不同的别名并同时关闭默认绑定应放行
        let previous = json!({
            "id": "custom-case001",
            "enabled": true,
            "models": [
                { "id": "Kimi-K3", "enabled": true, "reasoning": "" },
                { "id": "Other-Model", "enabled": true, "reasoning": "" }
            ],
            "mappings": []
        });
        assert!(validate_change(&previous, &models, &mappings).is_ok());

        // 若同时启用默认与大小写别名仍应拦截
        let both_enabled_models = vec![
            json!({ "id": "Kimi-K3", "enabled": true, "reasoning": "" }),
            json!({ "id": "Other-Model", "enabled": true, "reasoning": "" }),
        ];
        let err = validate_change(&previous, &both_enabled_models, &mappings)
            .expect_err("不能同时启用同名的默认绑定与大小写别名");
        assert_eq!(err.status_code, 409);

        // 跨目标同名绑定仍应冲突
        let previous_with_alias = json!({
            "id": "custom-case001",
            "enabled": true,
            "models": models,
            "mappings": mappings
        });
        let cross_mappings = vec![
            json!({ "alias": "kimi-k3", "target": "Kimi-K3", "enabled": true, "reasoning": "high" }),
            json!({ "alias": "KIMI-K3", "target": "Other-Model", "enabled": false, "reasoning": "" }),
        ];
        let err = validate_change(&previous_with_alias, &models, &cross_mappings)
            .expect_err("跨目标同名绑定应冲突");
        assert_eq!(err.status_code, 409);

        // /v1/models 输出激活的别名大小写，路由保持大小写不敏感兼容
        let public = public_models(&previous_with_alias);
        let ids: Vec<String> = public.iter().map(model_id).collect();
        assert!(ids.contains(&"kimi-k3".to_string()));
        assert!(!ids.contains(&"Kimi-K3".to_string()));
        assert_eq!(
            resolve(&previous_with_alias, "kimi-k3"),
            Some(("Kimi-K3".to_string(), Some("high".to_string())))
        );
        assert_eq!(
            resolve(&previous_with_alias, "Kimi-K3"),
            Some(("Kimi-K3".to_string(), Some("high".to_string())))
        );
    }

    #[test]
    fn resolve_direct_inherits_default_reasoning_without_alias_redirect() {
        let provider = json!({
            "id": "custom-route01",
            "enabled": true,
            "models": [
                { "id": "Gemini-4-Neon", "enabled": true, "reasoning": "xhigh" },
                { "id": "Other-Model", "enabled": true, "reasoning": "low" }
            ],
            "mappings": [
                { "alias": "gemini-4-neon", "target": "Other-Model", "enabled": true, "reasoning": "low" }
            ]
        });
        // 直接解析只匹配 models[] 里的原始目标模型，不被同名别名重定向到 Other-Model，同时保留默认思考等级绑定
        assert_eq!(
            resolve_direct(&provider, "gemini-4-neon"),
            Some(("Gemini-4-Neon".to_string(), Some("xhigh".to_string())))
        );
        assert_eq!(resolve_direct(&provider, "unknown-model"), None);
    }

    #[test]
    fn resolve_binding_isolates_alias_service_tier_and_normalizes_legacy_self_mapping() {
        let mut models = vec![
            json!({ "id": "gpt-6", "enabled": true, "reasoning": "high", "serviceTier": "priority" }),
        ];
        let mut mappings = vec![
            json!({ "alias": "gpt-6", "target": "gpt-6", "enabled": true, "serviceTier": "fast" }),
            json!({ "alias": "gpt-6-plain", "target": "gpt-6", "enabled": true }),
            json!({ "alias": "gpt-6-ultra", "target": "gpt-6", "enabled": true, "serviceTier": "ultrafast" }),
        ];
        normalize(&mut models, &mut mappings);
        assert_eq!(models[0]["serviceTier"], json!("priority"));
        assert_eq!(mappings.len(), 2);

        let provider = json!({
            "id": "custom-tier01",
            "enabled": true,
            "models": models,
            "mappings": mappings,
        });
        assert_eq!(
            resolve_binding(&provider, "gpt-6"),
            Some(ResolvedBinding {
                model: "gpt-6".to_string(),
                reasoning: Some("high".to_string()),
                service_tier: Some("priority".to_string()),
            })
        );
        // 别名未配置 serviceTier 时不得继承目标模型的默认档位
        assert_eq!(
            resolve_binding(&provider, "gpt-6-plain"),
            Some(ResolvedBinding {
                model: "gpt-6".to_string(),
                reasoning: None,
                service_tier: None,
            })
        );
        assert_eq!(
            resolve_binding(&provider, "gpt-6-ultra"),
            Some(ResolvedBinding {
                model: "gpt-6".to_string(),
                reasoning: None,
                service_tier: Some("ultrafast".to_string()),
            })
        );
        assert_eq!(
            resolve_direct_binding(&provider, "GPT-6"),
            Some(ResolvedBinding {
                model: "gpt-6".to_string(),
                reasoning: Some("high".to_string()),
                service_tier: Some("priority".to_string()),
            })
        );
    }
}
