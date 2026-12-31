use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::{model_config, validate, ClientDef, Model, Profile};
use crate::server::{
    config,
    core::{
        account_store::AccountStore, capability, custom_providers, key_scope::KeyScope,
        models::model_id, providers,
    },
};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProvider {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    #[serde(flatten)]
    pub model: Model,
    #[serde(skip_serializing_if = "is_false")]
    pub routing_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<CatalogProvider>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub fn models(store: &AccountStore, gateway_key_id: Option<&str>) -> Result<Vec<CatalogModel>, String> {
    let scope = gateway_key_id
        .map(validate::gateway_credential)
        .transpose()?
        .and_then(|(_, scope)| scope);
    Ok(scoped_models(store, scope.as_ref()))
}

fn group_meta(id: &str) -> (Option<usize>, Option<String>) {
    let profiles = config::routing_profiles();
    let Some(group) = profiles
        .groups
        .values()
        .find(|group| group.model.eq_ignore_ascii_case(id))
    else {
        return (None, None);
    };
    let mut member_models = Vec::new();
    let mut seen = HashSet::new();
    let mut active_count = 0usize;
    for member in group.members.iter().filter(|member| member.included) {
        active_count += 1;
        let label = member.model.trim();
        if !label.is_empty() && seen.insert(label.to_ascii_lowercase()) {
            member_models.push(label.to_string());
        }
    }
    let summary = if member_models.is_empty() {
        None
    } else if member_models.len() <= 3 {
        Some(member_models.join(" / "))
    } else {
        Some(format!("{} / +{}", member_models[..3].join(" / "), member_models.len() - 3))
    };
    (Some(active_count), summary)
}

fn build_catalog_providers(provider: &str, owner_ids: &[String]) -> Vec<CatalogProvider> {
    let mut seen = HashSet::new();
    let mut list = Vec::new();
    let source = if owner_ids.is_empty() {
        std::slice::from_ref(&provider.to_string()).to_vec()
    } else {
        owner_ids.to_vec()
    };
    for owner in source {
        let id = owner.trim();
        if id.is_empty() || !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let label = providers::label_of(id);
        let label = if label.trim().is_empty() { id.to_string() } else { label };
        list.push(CatalogProvider {
            id: id.to_string(),
            label,
        });
    }
    list.sort_by_cached_key(|item| (item.label.to_lowercase(), item.id.to_lowercase()));
    list
}

fn scoped_models(store: &AccountStore, scope: Option<&KeyScope>) -> Vec<CatalogModel> {
    let rows = providers::catalog::models_with_providers(store, scope);
    let mut manifests = HashMap::<String, Vec<Value>>::new();
    let mut result = Vec::new();
    for (provider, item, owner_ids) in &rows {
        let id = model_id(item);
        let kind = item.get("kind").and_then(Value::as_str);
        if id.is_empty() || matches!(kind, Some("image") | Some("embedding") | Some("rerank") | Some("decision")) {
            continue;
        }
        let provider = provider.as_str();
        let grouped = item.get("routing_group").and_then(Value::as_bool) == Some(true);
        let raw = if grouped {
            None
        } else {
            let custom = custom_providers::is_custom_provider_id(provider);
            let manifest = manifests.entry(provider.to_string()).or_insert_with(|| {
                if !custom {
                    return providers::catalog::manifest_for_provider(provider);
                }
                custom_providers::models_of(provider)
                    .into_iter()
                    .map(|model| custom_providers::enrich_model(&model).0)
                    .collect()
            });
            let lookup_id = providers::catalog::split_provider_prefixed_model(&id)
                .map(|(_, inner)| inner);
            let lookup = lookup_id.as_deref().unwrap_or(&id);
            let target = if custom {
                custom_providers::wire_model_for(provider, lookup).0
            } else {
                providers::catalog::wire_target_for_provider(lookup, provider, None).model
            };
            manifest.iter().find(|model| model_id(model).eq_ignore_ascii_case(&target))
        };
        // 公开清单把未声明的布尔能力转成 false；编辑器必须从原始能力保留三态。
        // 数值上限在公开清单里只在真实存在时才会输出，raw 未命中时可安全回退到公开条目。
        let capabilities = raw.map(capability::effective);
        let field = |name: &str, public_name: &str| {
            if grouped {
                item.get(public_name)
            } else {
                capabilities.as_ref().and_then(|caps| caps.get(name))
            }
        };
        let token_field = |name: &str, public_name: &str| {
            field(name, public_name)
                .filter(|value| !value.is_null())
                .or_else(|| item.get(public_name))
        };
        let mut levels = raw
            .and_then(|model| model.get("reasoningLevels"))
            .filter(|value| value.is_array())
            .or_else(|| item.get("reasoning_efforts").filter(|value| value.is_array()))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|level| !level.trim().is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        levels.retain(|level| seen.insert(level.clone()));
        let supports_reasoning = field("supportsReasoning", "supports_reasoning")
            .and_then(Value::as_bool)
            .or_else(|| {
                levels
                    .iter()
                    .any(|level| !matches!(level.as_str(), "none" | "off" | "disabled"))
                    .then_some(true)
            });
        let (member_count, group_summary) = if grouped { group_meta(&id) } else { (None, None) };
        let catalog_providers = if grouped {
            Vec::new()
        } else {
            build_catalog_providers(provider, owner_ids)
        };
        result.push(CatalogModel {
            model: Model {
                name: item.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()).unwrap_or(&id).to_string(),
                id,
                context_window: token_field("maxInputTokens", "max_input_tokens")
                    .and_then(|value| capability::normalize_value("maxInputTokens", value))
                    .and_then(|value| value.as_u64()),
                max_output_tokens: token_field("maxOutputTokens", "max_output_tokens")
                    .and_then(|value| capability::normalize_value("maxOutputTokens", value))
                    .and_then(|value| value.as_u64()),
                supports_tools: field("supportsToolCall", "supports_tool_call").and_then(Value::as_bool),
                supports_images: field("supportsImages", "supports_images").and_then(Value::as_bool),
                supports_video: field("supportsVideo", "supports_video").and_then(Value::as_bool),
                supports_reasoning,
                reasoning_levels: levels,
                effort: String::new(),
            },
            routing_group: grouped,
            member_count,
            group_summary,
            providers: catalog_providers,
        });
    }
    result.sort_by_cached_key(|entry| (!entry.routing_group, entry.model.id.to_lowercase()));
    result
}

fn id_available_in_catalog(ids: &HashSet<String>, id: &str) -> bool {
    if ids.contains(&id.to_lowercase()) {
        return true;
    }
    if let Some((prov, inner)) = providers::catalog::split_provider_prefixed_model(id) {
        let label = providers::label_of(&prov);
        let label_trimmed = label.trim();
        if !label_trimmed.is_empty()
            && ids.contains(&format!("{inner}/{label_trimmed}").to_lowercase())
        {
            return true;
        }
        if ids.contains(&format!("{inner}/{prov}").to_lowercase()) {
            return true;
        }
    }
    false
}

pub fn validate_profile_against_ids(profile: &Profile, ids: &HashSet<String>) -> Result<(), String> {
    if profile.kind != "gateway" || profile.auth_mode != "gateway" {
        return Ok(());
    }
    let _ = validate::gateway_credential(&profile.gateway_key_id)?;
    let wanted = profile.models.iter().map(|model| model.id.as_str()).chain([
        profile.model.as_str(),
        profile.claude_models.opus.as_str(),
        profile.claude_models.sonnet.as_str(),
        profile.claude_models.haiku.as_str(),
        profile.claude_models.subagent.as_str(),
    ]);
    let unavailable = wanted
        .filter(|id| !id.is_empty() && !id_available_in_catalog(ids, id))
        .collect::<Vec<_>>();
    if !unavailable.is_empty() {
        return Err(format!(
            "以下模型已不可用或所选网关 Key 无权使用，请重新选择：{}",
            unavailable.join("、")
        ));
    }
    Ok(())
}

pub fn validate_profile(store: &AccountStore, profile: &Profile) -> Result<(), String> {
    if profile.kind != "gateway" || profile.auth_mode != "gateway" {
        return Ok(());
    }
    let (_, scope) = validate::gateway_credential(&profile.gateway_key_id)?;
    let available = providers::catalog::models_response(store, scope.as_ref());
    let ids = available.get("data").and_then(Value::as_array).into_iter().flatten()
        .filter(|item| !matches!(item.get("kind").and_then(Value::as_str), Some("image") | Some("embedding") | Some("rerank") | Some("decision")))
        .map(|item| model_id(item).to_lowercase()).collect::<HashSet<_>>();
    validate_profile_against_ids(profile, &ids)
}

fn find_model<'a>(models: &'a [Model], id: &str) -> Option<&'a Model> {
    models
        .iter()
        .find(|item| item.id == id)
        .or_else(|| models.iter().find(|item| item.id.eq_ignore_ascii_case(id)))
        .or_else(|| {
            let (target_prov, target_inner) =
                providers::catalog::split_provider_prefixed_model(id)?;
            let target_key = (target_prov.to_lowercase(), target_inner.to_lowercase());
            models.iter().find(|item| {
                providers::catalog::split_provider_prefixed_model(&item.id).is_some_and(
                    |(item_prov, item_inner)| {
                        (item_prov.to_lowercase(), item_inner.to_lowercase()) == target_key
                    },
                )
            })
        })
}

fn should_sync_option<T: PartialEq>(
    current: &Option<T>,
    previous: Option<&Option<T>>,
    sync_all_fields: bool,
) -> bool {
    sync_all_fields
        || current.is_none()
        || previous.is_some_and(|old| current == old)
}

/// 将指向本网关的配置模型元数据与当前网关目录对齐，打破「从旧客户端目录读回陈旧/空档位后再原样写回」的闭环。
///
/// - 非网关配置（`profile.kind != "gateway"`）不改动；
/// - `sync_all_fields = true`（如主动点击「同步模型目录」）全部按网关目录刷新；
/// - `sync_all_fields = false`（编辑表单保存 / 切换使用配置）保留用户在编辑中显式改过或已自定义的思考档位，
///   仅对缺失字段、未动过的陈旧元数据和未显式关闭的空档位按网关目录自愈，
///   未开放思考档位编辑的客户端仍以网关目录为准。
pub fn sync_profile_models(
    def: &ClientDef,
    path: Option<&Path>,
    profile: &mut Profile,
    previous: Option<&Profile>,
    sync_all_fields: bool,
    catalog: &[Model],
) {
    if profile.kind != "gateway" || catalog.is_empty() {
        return;
    }
    model_config::normalize_at(def, path, profile);
    let editable_reasoning =
        model_config::supports_field(def, path, &profile.protocol, "supportsReasoning");
    let editable_levels = model_config::supports_reasoning_levels(def, path);
    for model in &mut profile.models {
        let Some(fresh) = find_model(catalog, &model.id) else {
            continue;
        };
        let prev = previous.and_then(|old| find_model(&old.models, &model.id));
        if fresh.context_window.is_some()
            && should_sync_option(&model.context_window, prev.map(|p| &p.context_window), sync_all_fields)
        {
            model.context_window = fresh.context_window;
        }
        if fresh.max_output_tokens.is_some()
            && should_sync_option(&model.max_output_tokens, prev.map(|p| &p.max_output_tokens), sync_all_fields)
        {
            model.max_output_tokens = fresh.max_output_tokens;
        }
        if fresh.supports_tools.is_some()
            && should_sync_option(&model.supports_tools, prev.map(|p| &p.supports_tools), sync_all_fields)
        {
            model.supports_tools = fresh.supports_tools;
        }
        if fresh.supports_images.is_some()
            && should_sync_option(&model.supports_images, prev.map(|p| &p.supports_images), sync_all_fields)
        {
            model.supports_images = fresh.supports_images;
        }
        if fresh.supports_video.is_some()
            && should_sync_option(&model.supports_video, prev.map(|p| &p.supports_video), sync_all_fields)
        {
            model.supports_video = fresh.supports_video;
        }

        let fresh_levels =
            model_config::levels_for(def.id, &profile.protocol, &fresh.reasoning_levels);
        let keep_user_levels = editable_levels
            && !sync_all_fields
            && (!model.reasoning_levels.is_empty()
                || model.supports_reasoning == Some(false)
                || prev.is_some_and(|old| !old.reasoning_levels.is_empty())
                || (def.id == "kimi-code"
                    && prev.is_none()
                    && model.supports_reasoning.is_none()
                    && fresh.supports_reasoning == Some(true)));
        let explicit_disable_reasoning = editable_reasoning
            && !sync_all_fields
            && model.supports_reasoning == Some(false)
            && match prev {
                Some(old) => old.supports_reasoning != Some(false),
                None => fresh.supports_reasoning != Some(false),
            };
        if keep_user_levels {
            if !model.reasoning_levels.is_empty()
                && model.supports_reasoning.is_none()
                && def.id != "kimi-code"
            {
                model.supports_reasoning = Some(
                    model
                        .reasoning_levels
                        .iter()
                        .any(|level| !matches!(level.as_str(), "none" | "off" | "disabled")),
                );
            }
        } else if !explicit_disable_reasoning {
            let sync_reasoning_flag = !editable_reasoning
                || should_sync_option(
                    &model.supports_reasoning,
                    prev.map(|p| &p.supports_reasoning),
                    sync_all_fields,
                );
            if !fresh_levels.is_empty() {
                model.reasoning_levels = fresh_levels;
                if sync_reasoning_flag {
                    model.supports_reasoning = fresh.supports_reasoning.or_else(|| {
                        Some(
                            model
                                .reasoning_levels
                                .iter()
                                .any(|level| !matches!(level.as_str(), "none" | "off" | "disabled")),
                        )
                    });
                }
            } else if fresh.supports_reasoning == Some(false) {
                model.reasoning_levels.clear();
                if sync_reasoning_flag {
                    model.supports_reasoning = Some(false);
                }
            } else if fresh.supports_reasoning.is_some() && sync_reasoning_flag {
                model.supports_reasoning = fresh.supports_reasoning;
            }
        }

        if !model.effort.is_empty() && model.effort != "default" {
            let valid_levels =
                model_config::levels_for(def.id, &profile.protocol, &model.reasoning_levels);
            if model.supports_reasoning == Some(false)
                || (!valid_levels.is_empty() && !valid_levels.contains(&model.effort))
            {
                model.effort.clear();
            }
        }
    }

    // 若旧配置里的默认模型顶层思考等级已不被最新档位支持，且用户本次未主动改过该项，则一并清零避免阻塞自愈。
    if !profile.effort.is_empty() && profile.effort != "default" {
        let effort_untouched = sync_all_fields
            || previous.is_some_and(|old| old.effort == profile.effort);
        if effort_untouched {
            if let Some(default_model) = find_model(&profile.models, &profile.model) {
                let level = if def.id == "dsh" && profile.effort == "none" {
                    "off"
                } else {
                    profile.effort.as_str()
                };
                let valid_levels = model_config::levels_for(
                    def.id,
                    &profile.protocol,
                    &default_model.reasoning_levels,
                );
                if default_model.supports_reasoning == Some(false)
                    || (!valid_levels.is_empty() && !valid_levels.iter().any(|v| v == level))
                {
                    profile.effort.clear();
                }
            }
        }
    }
    model_config::normalize_at(def, path, profile);
}

pub fn sync_profile(
    store: &AccountStore,
    def: &ClientDef,
    path: Option<&Path>,
    profile: &mut Profile,
    previous: Option<&Profile>,
    sync_all_fields: bool,
) -> Result<(), String> {
    if profile.kind != "gateway" {
        return Ok(());
    }
    let key_id = (profile.auth_mode == "gateway").then_some(profile.gateway_key_id.as_str());
    let catalog: Vec<Model> = models(store, key_id)?
        .into_iter()
        .map(|entry| entry.model)
        .collect();
    sync_profile_models(def, path, profile, previous, sync_all_fields, &catalog);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::agents::{clients, registry};
    use serde_json::json;

    #[test]
    fn codex_gateway_profile_heals_stale_empty_levels_and_context_window() {
        let def = registry::find("codex").expect("codex def");
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");

        let stale_model = Model {
            id: "gpt-6.3-astra".into(),
            name: "gpt-6.3-astra".into(),
            context_window: Some(128_000),
            supports_tools: Some(false),
            supports_images: Some(false),
            supports_reasoning: None,
            reasoning_levels: Vec::new(),
            effort: String::new(),
            ..Default::default()
        };
        let mut stale_profile = Profile::new(
            "agent2api-main",
            "Agent2API",
            "responses",
            "http://127.0.0.1:3065/v1",
        );
        stale_profile.kind = "gateway".into();
        stale_profile.auth_mode = "preserve".into();
        stale_profile.model = "gpt-6.3-astra".into();
        stale_profile.effort = "none".into();
        stale_profile.models = vec![stale_model];

        let catalog = vec![Model {
            id: "gpt-6.3-astra".into(),
            name: "GPT 6.3 Astra".into(),
            context_window: Some(1_050_000),
            max_output_tokens: Some(128_000),
            supports_tools: Some(true),
            supports_images: Some(true),
            supports_reasoning: Some(true),
            reasoning_levels: vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
                "max".into(),
            ],
            ..Default::default()
        }];

        // 先模拟旧磁盘目录里写死了空档位和 128000 上下文
        let old_catalog_path = config_path.with_file_name(format!(
            "agent2api-codex-{}.json",
            &super::super::store::digest(b"agent2api-main")[..16]
        ));
        std::fs::write(
            &old_catalog_path,
            serde_json::to_vec_pretty(&json!({
                "_agent2api": { "provider": "agent2api-main" },
                "models": [{
                    "slug": "gpt-6.3-astra",
                    "display_name": "gpt-6.3-astra",
                    "context_window": 128000,
                    "max_context_window": 128000,
                    "input_modalities": ["text"],
                    "shell_type": "disabled",
                    "supported_reasoning_levels": [],
                    "default_reasoning_level": null
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        // 模拟编辑提交：用户未手动改字段，直接把旧 profile 回传
        let mut edited = stale_profile.clone();
        sync_profile_models(def, Some(&config_path), &mut edited, Some(&stale_profile), false, &catalog);

        let astra = &edited.models[0];
        assert_eq!(astra.context_window, Some(1_050_000));
        assert_eq!(astra.supports_images, Some(true));
        assert_eq!(astra.supports_tools, Some(true));
        assert_eq!(astra.supports_reasoning, Some(true));
        assert_eq!(
            astra.reasoning_levels,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        // 旧 config.toml 里的 "none" 已被新档位否定，自动清零避免校验卡死
        assert!(edited.effort.is_empty());

        // 真正走一次 Codex 规划生成，确认落盘的 JSON 目录文件被刷新自愈
        let plan = clients::plan(def, &config_path, &edited, "default", 3065).unwrap();
        let catalog_change = plan
            .changes
            .iter()
            .find(|c| c.path == old_catalog_path)
            .expect("codex catalog change");
        let rendered: Value =
            serde_json::from_slice(catalog_change.after.as_deref().unwrap()).unwrap();
        let entry = &rendered["models"][0];
        assert_eq!(entry["context_window"], json!(1_050_000));
        assert_eq!(entry["max_context_window"], json!(1_050_000));
        assert_eq!(entry["supports_reasoning_summaries"], json!(true));
        assert_eq!(entry["input_modalities"], json!(["text", "image"]));
        assert_eq!(entry["shell_type"], json!("shell_command"));
        let efforts: Vec<&str> = entry["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.get("effort").and_then(Value::as_str))
            .collect();
        assert_eq!(efforts, vec!["low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn edit_preserves_explicit_context_override_while_still_healing_reasoning_levels() {
        let def = registry::find("codex").expect("codex def");
        let mut old = Profile::new("p1", "Agent2API", "responses", "http://127.0.0.1:3065/v1");
        old.kind = "gateway".into();
        old.model = "gpt-6.3-astra".into();
        old.models = vec![Model {
            id: "gpt-6.3-astra".into(),
            name: "gpt-6.3-astra".into(),
            context_window: Some(128_000),
            ..Default::default()
        }];

        let mut edited = old.clone();
        // 用户明确在表单里手改了上下文窗口
        edited.models[0].context_window = Some(512_000);

        let catalog = vec![Model {
            id: "gpt-6.3-astra".into(),
            name: "gpt-6.3-astra".into(),
            context_window: Some(1_050_000),
            supports_reasoning: Some(true),
            reasoning_levels: vec!["low".into(), "medium".into(), "high".into()],
            ..Default::default()
        }];

        sync_profile_models(def, None, &mut edited, Some(&old), false, &catalog);
        // 用户手改的上下文窗口被保留，但不可编辑的思考档位仍按网关目录补齐
        assert_eq!(edited.models[0].context_window, Some(512_000));
        assert_eq!(edited.models[0].reasoning_levels, vec!["low", "medium", "high"]);
    }

    #[test]
    fn non_gateway_profile_is_never_mutated_by_catalog_sync() {
        let def = registry::find("codex").expect("codex def");
        let mut relay = Profile::new("r1", "Custom Relay", "responses", "https://relay.example.com/v1");
        relay.kind = "relay".into();
        relay.model = "gpt-6.3-astra".into();
        relay.models = vec![Model {
            id: "gpt-6.3-astra".into(),
            name: "gpt-6.3-astra".into(),
            context_window: Some(128_000),
            ..Default::default()
        }];
        let catalog = vec![Model {
            id: "gpt-6.3-astra".into(),
            name: "gpt-6.3-astra".into(),
            context_window: Some(1_050_000),
            reasoning_levels: vec!["low".into(), "high".into()],
            ..Default::default()
        }];
        sync_profile_models(def, None, &mut relay, None, true, &catalog);
        assert_eq!(relay.models[0].context_window, Some(128_000));
        assert!(relay.models[0].reasoning_levels.is_empty());
    }

    #[test]
    fn codex_edit_preserves_custom_reasoning_levels_and_writes_catalog_json() {
        let def = registry::find("codex").expect("codex def");
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");

        let mut old = Profile::new("p1", "Agent2API", "responses", "http://127.0.0.1:3065/v1");
        old.kind = "gateway".into();
        old.auth_mode = "preserve".into();
        old.model = "deepseek-v4.1-flash-1214-max-trae".into();
        old.models = vec![Model {
            id: "deepseek-v4.1-flash-1214-max-trae".into(),
            name: "deepseek-v4.1-flash-1214-max-trae".into(),
            context_window: Some(1_000_000),
            supports_tools: Some(true),
            supports_images: Some(true),
            supports_reasoning: Some(true),
            reasoning_levels: vec!["high".into()],
            ..Default::default()
        }];

        let catalog = vec![Model {
            id: "deepseek-v4.1-flash-1214-max-trae".into(),
            name: "deepseek-v4.1-flash-1214-max-trae".into(),
            context_window: Some(1_000_000),
            supports_tools: Some(true),
            supports_images: Some(true),
            supports_reasoning: Some(true),
            reasoning_levels: vec!["high".into()],
            ..Default::default()
        }];

        // 用户在编辑页自定义扩展为 high / xhigh / max，并把默认思考等级设为 max
        let mut edited = old.clone();
        edited.models[0].reasoning_levels = vec!["high".into(), "xhigh".into(), "max".into()];
        edited.models[0].effort = "max".into();

        sync_profile_models(def, Some(&config_path), &mut edited, Some(&old), false, &catalog);
        assert_eq!(edited.models[0].reasoning_levels, vec!["high", "xhigh", "max"]);
        assert_eq!(edited.models[0].effort, "max");

        // 下次编辑其它字段时，先前自定义的档位也不得被回滚为网关默认值
        let prev_custom = edited.clone();
        let mut edited_again = prev_custom.clone();
        edited_again.name = "Agent2API-Renamed".into();
        sync_profile_models(def, Some(&config_path), &mut edited_again, Some(&prev_custom), false, &catalog);
        assert_eq!(edited_again.models[0].reasoning_levels, vec!["high", "xhigh", "max"]);
        assert_eq!(edited_again.models[0].effort, "max");

        // 真正走一次 Codex 目录生成，确认 3 个档位均写入磁盘 JSON
        let plan = clients::plan(def, &config_path, &edited_again, "default", 3065).unwrap();
        let target = clients::native_id(&edited_again);
        let catalog_path = config_path.with_file_name(format!(
            "agent2api-codex-{}.json",
            &super::super::store::digest(target.as_bytes())[..16]
        ));
        let catalog_change = plan
            .changes
            .iter()
            .find(|c| c.path == catalog_path)
            .expect("codex catalog change");
        let rendered: Value =
            serde_json::from_slice(catalog_change.after.as_deref().unwrap()).unwrap();
        let entry = &rendered["models"][0];
        let efforts: Vec<&str> = entry["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.get("effort").and_then(Value::as_str))
            .collect();
        assert_eq!(efforts, vec!["high", "xhigh", "max"]);
        assert_eq!(entry["default_reasoning_level"], json!("max"));
    }

    #[test]
    fn codex_edit_preserves_explicit_clear_non_reasoning_override_and_use_vs_sync() {
        let def = registry::find("codex").expect("codex def");
        let mut old = Profile::new("p1", "Agent2API", "responses", "http://127.0.0.1:3065/v1");
        old.kind = "gateway".into();
        old.model = "deepseek-v4".into();
        old.models = vec![
            Model {
                id: "deepseek-v4".into(),
                name: "deepseek-v4".into(),
                supports_reasoning: Some(true),
                reasoning_levels: vec!["high".into()],
                ..Default::default()
            },
            Model {
                id: "plain-model".into(),
                name: "plain-model".into(),
                supports_reasoning: Some(false),
                reasoning_levels: Vec::new(),
                ..Default::default()
            },
        ];

        let catalog = vec![
            Model {
                id: "deepseek-v4".into(),
                name: "deepseek-v4".into(),
                supports_reasoning: Some(true),
                reasoning_levels: vec!["high".into()],
                ..Default::default()
            },
            Model {
                id: "plain-model".into(),
                name: "plain-model".into(),
                supports_reasoning: Some(false),
                reasoning_levels: Vec::new(),
                ..Default::default()
            },
        ];

        // 1) 清空 deepseek-v4 的思考等级，同时给网关标为不支持思考的模型手工开启思考档位
        let mut edited = old.clone();
        edited.models[0].reasoning_levels.clear();
        edited.models[0].supports_reasoning = Some(false);
        edited.models[1].reasoning_levels = vec!["high".into(), "xhigh".into()];
        edited.models[1].supports_reasoning = Some(true);

        sync_profile_models(def, None, &mut edited, Some(&old), false, &catalog);
        assert!(edited.models[0].reasoning_levels.is_empty());
        assert_eq!(edited.models[0].supports_reasoning, Some(false));
        assert_eq!(edited.models[1].reasoning_levels, vec!["high", "xhigh"]);
        assert_eq!(edited.models[1].supports_reasoning, Some(true));

        // 2) 直接“使用此配置”（sync_all_fields = false, previous = None）应保留已保存自定义
        let mut used = edited.clone();
        sync_profile_models(def, None, &mut used, None, false, &catalog);
        assert!(used.models[0].reasoning_levels.is_empty());
        assert_eq!(used.models[0].supports_reasoning, Some(false));
        assert_eq!(used.models[1].reasoning_levels, vec!["high", "xhigh"]);

        // 3) 主动点击“同步模型目录”（sync_all_fields = true）应强制按网关目录重置
        let mut synced = edited.clone();
        sync_profile_models(def, None, &mut synced, None, true, &catalog);
        assert_eq!(synced.models[0].reasoning_levels, vec!["high"]);
        assert_eq!(synced.models[0].supports_reasoning, Some(true));
        assert!(synced.models[1].reasoning_levels.is_empty());
        assert_eq!(synced.models[1].supports_reasoning, Some(false));
    }
}
