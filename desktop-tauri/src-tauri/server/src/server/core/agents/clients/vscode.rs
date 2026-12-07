use serde_json::{json, Map, Value};
use std::collections::HashSet;

use super::super::{store, Model, Profile};
use super::{native_entry, remove, set, string};

const DEFAULT_MAX_INPUT_TOKENS: u64 = 128_000;
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 16_000;

fn is_custom_endpoint(entry: &Value) -> bool {
    string(entry, "vendor") == "customendpoint"
}

fn is_secret_ref(value: &str) -> bool {
    value.starts_with("${input:") && value.ends_with('}')
}

fn api_type_for_protocol(protocol: &str) -> &'static str {
    match protocol {
        "anthropic" => "messages",
        "responses" => "responses",
        _ => "chat-completions",
    }
}

fn protocol_for_api_type(api_type: &str, url: &str) -> &'static str {
    match api_type {
        "messages" => "anthropic",
        "responses" => "responses",
        "chat-completions" => "openai_chat",
        _ if url.contains("/messages") => "anthropic",
        _ if url.contains("/responses") => "responses",
        _ => "openai_chat",
    }
}

pub(super) fn endpoint_url(base_url: &str, protocol: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    match protocol {
        "anthropic" => {
            if base.ends_with("/messages") {
                base.into()
            } else if has_version_suffix(base) {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            }
        }
        "responses" => {
            if base.ends_with("/responses") {
                base.into()
            } else {
                format!("{base}/responses")
            }
        }
        _ => {
            if base.ends_with("/chat/completions") {
                base.into()
            } else {
                format!("{base}/chat/completions")
            }
        }
    }
}

fn has_version_suffix(base: &str) -> bool {
    base.rsplit_once('/').is_some_and(|(_, tail)| {
        tail.strip_prefix('v')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    })
}

pub(super) fn extract_base_url(url: &str, protocol: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    match protocol {
        "anthropic" => trimmed
            .strip_suffix("/v1/messages")
            .or_else(|| trimmed.strip_suffix("/messages"))
            .unwrap_or(trimmed)
            .to_string(),
        "responses" => trimmed
            .strip_suffix("/responses")
            .unwrap_or(trimmed)
            .to_string(),
        _ => trimmed
            .strip_suffix("/chat/completions")
            .unwrap_or(trimmed)
            .to_string(),
    }
}

fn is_auth_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization" | "x-api-key" | "api-key"
    )
}

fn extract_header_key(item: &Value) -> Option<String> {
    let headers = item.get("requestHeaders").and_then(Value::as_object)?;
    for (name, value) in headers {
        let Some(raw) = value.as_str() else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if lower == "authorization" {
            let trimmed = raw.trim();
            if let Some(rest) = trimmed
                .strip_prefix("Bearer ")
                .or_else(|| trimmed.strip_prefix("bearer "))
            {
                let token = rest.trim();
                if !token.is_empty() {
                    return Some(token.into());
                }
            } else if !trimmed.is_empty() {
                return Some(trimmed.into());
            }
        } else if matches!(lower.as_str(), "x-api-key" | "api-key") {
            let token = raw.trim();
            if !token.is_empty() {
                return Some(token.into());
            }
        }
    }
    None
}

fn group_effort(entry: &Value, model_id: &str) -> String {
    entry
        .get("settings")
        .and_then(|settings| settings.get(model_id))
        .and_then(|item| item.get("reasoningEffort"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .into()
}

pub fn read(value: &Value) -> Result<Vec<Profile>, String> {
    let entries = value
        .as_array()
        .ok_or_else(|| "VS Code chatLanguageModels.json 必须是数组".to_string())?;
    let mut profiles = Vec::new();
    for entry in entries {
        if !entry.is_object() || !is_custom_endpoint(entry) {
            continue;
        }
        let name = string(entry, "name");
        if name.trim().is_empty() {
            continue;
        }
        let group_api_type = string(entry, "apiType");
        let group_api_key = string(entry, "apiKey");
        let models = entry
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut protocols = HashSet::new();
        let mut bases = HashSet::new();
        let mut first_protocol = if group_api_type.is_empty() {
            "openai_chat"
        } else {
            protocol_for_api_type(&group_api_type, "")
        };
        let mut first_base = String::new();
        let mut extracted_key: Option<String> = None;
        let mut parsed_models = Vec::new();

        for item in &models {
            let id = string(item, "id");
            if id.is_empty() {
                continue;
            }
            let url = string(item, "url");
            let model_api_type = string(item, "apiType");
            let effective_api_type = if model_api_type.is_empty() {
                group_api_type.as_str()
            } else {
                model_api_type.as_str()
            };
            let protocol = protocol_for_api_type(effective_api_type, &url);
            let base = if url.is_empty() {
                String::new()
            } else {
                extract_base_url(&url, protocol)
            };
            if parsed_models.is_empty() {
                first_protocol = protocol;
                first_base = base.clone();
            }
            protocols.insert(protocol);
            if !base.is_empty() {
                bases.insert(base);
            }
            if extracted_key.is_none() {
                extracted_key = extract_header_key(item);
            }

            let mut model = Model {
                id: id.clone(),
                name: string(item, "name"),
                context_window: item
                    .get("maxInputTokens")
                    .or_else(|| item.get("contextWindow"))
                    .and_then(Value::as_u64),
                max_output_tokens: item.get("maxOutputTokens").and_then(Value::as_u64),
                supports_tools: item.get("toolCalling").and_then(Value::as_bool),
                supports_images: item.get("vision").and_then(Value::as_bool),
                supports_video: None,
                supports_reasoning: item.get("thinking").and_then(Value::as_bool),
                reasoning_levels: item
                    .get("supportsReasoningEffort")
                    .and_then(Value::as_array)
                    .map(|levels| {
                        levels
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                effort: group_effort(entry, &id),
            };
            if !model.effort.is_empty() && !model.reasoning_levels.contains(&model.effort) {
                model.reasoning_levels.push(model.effort.clone());
            }
            parsed_models.push(model);
        }

        let mixed = protocols.len() > 1 || bases.len() > 1;
        let profile_protocol = if mixed { "native" } else { first_protocol };
        let stable = store::digest(name.as_bytes());
        let mut profile = Profile::new(
            &format!("vsc-{}", &stable[..16]),
            &name,
            profile_protocol,
            &first_base,
        );
        profile.native.source_id = name.clone();
        profile.native.entry = entry.clone();
        profile.enabled = true;
        profile.default = false;
        profile.models = parsed_models;
        profile.model = profile
            .models
            .first()
            .map(|m| m.id.clone())
            .unwrap_or_default();

        if let Some(key) = extracted_key {
            profile.api_key = key;
            profile.auth_mode = "preserve".into();
        } else if is_secret_ref(&group_api_key) {
            profile.api_key.clear();
            profile.auth_mode = "preserve".into();
        } else {
            profile.api_key.clear();
            profile.auth_mode = "none".into();
        }

        profiles.push(profile);
    }
    Ok(profiles)
}

fn find_group_index(entries: &[Value], name: &str) -> Option<usize> {
    entries
        .iter()
        .position(|entry| is_custom_endpoint(entry) && string(entry, "name") == name)
}

fn update_request_headers(
    item: &mut Value,
    protocol: &str,
    auth_mode: &str,
    resolved_key: Option<&str>,
) -> Result<(), String> {
    if auth_mode == "preserve" && resolved_key.is_none() {
        return Ok(());
    }
    let mut headers = item
        .get("requestHeaders")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    headers.retain(|name, _| !is_auth_header(name));

    if let Some(key) = resolved_key.filter(|key| !key.is_empty()) {
        if protocol == "anthropic" {
            headers.insert("x-api-key".into(), json!(key));
        } else {
            headers.insert("Authorization".into(), json!(format!("Bearer {key}")));
        }
    }

    if headers.is_empty() {
        remove(item, &["requestHeaders"]);
    } else {
        set(item, &["requestHeaders"], Value::Object(headers))?;
    }
    Ok(())
}

fn update_model_effort_setting(
    entry: &mut Value,
    model_id: &str,
    effort: Option<&str>,
) -> Result<(), String> {
    match effort {
        Some(level) => set(entry, &["settings", model_id, "reasoningEffort"], json!(level))?,
        None => {
            remove(entry, &["settings", model_id, "reasoningEffort"]);
            let remove_model = entry
                .get("settings")
                .and_then(|s| s.get(model_id))
                .and_then(Value::as_object)
                .is_some_and(Map::is_empty);
            if remove_model {
                remove(entry, &["settings", model_id]);
            }
            let remove_settings = entry
                .get("settings")
                .and_then(Value::as_object)
                .is_some_and(Map::is_empty);
            if remove_settings {
                remove(entry, &["settings"]);
            }
        }
    }
    Ok(())
}

pub fn write(value: &mut Value, profile: &Profile) -> Result<String, String> {
    let entries = value
        .as_array_mut()
        .ok_or_else(|| "VS Code chatLanguageModels.json 必须是数组".to_string())?;
    let target_name = profile.name.trim().to_string();
    if target_name.is_empty() {
        return Err("请填写配置名称".into());
    }
    let source_name = profile.native.source_id.trim();
    let existing_index = if source_name.is_empty() {
        if find_group_index(entries, &target_name).is_some() {
            return Err(format!(
                "VS Code 中已存在名为「{target_name}」的自定义接口配置，请更换配置名称或直接编辑已有配置"
            ));
        }
        None
    } else {
        let index = find_group_index(entries, source_name);
        if target_name != source_name && find_group_index(entries, &target_name).is_some() {
            return Err(format!(
                "VS Code 中已存在名为「{target_name}」的自定义接口配置，请更换配置名称"
            ));
        }
        index
    };

    let existing_entry = existing_index.map(|i| &entries[i]);
    let mut entry = native_entry(existing_entry, &profile.native.entry)?;
    let key = super::super::validate::credential(profile)?;

    if profile.auth_mode == "preserve"
        && key.is_none()
        && !is_secret_ref(&string(&entry, "apiKey"))
        && source_name.is_empty()
    {
        return Err("新配置没有可保留的认证，请选择网关 Key、API Key 或无需认证".into());
    }

    set(&mut entry, &["name"], json!(target_name))?;
    set(&mut entry, &["vendor"], json!("customendpoint"))?;
    set(
        &mut entry,
        &["apiType"],
        json!(api_type_for_protocol(&profile.protocol)),
    )?;

    // VS Code 顶层 apiKey 仅支持 ${input:chat.lm.secret.*} 密钥库引用；
    // 除保留既有密钥库引用外，统一通过模型级 requestHeaders 发送鉴权头。
    if !(profile.auth_mode == "preserve" && key.is_none() && is_secret_ref(&string(&entry, "apiKey")))
    {
        remove(&mut entry, &["apiKey"]);
    }

    let mut models = entry
        .get("models")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let target_url = endpoint_url(&profile.base_url, &profile.protocol);

    for model in &profile.models {
        let index = models.iter().position(|item| string(item, "id") == model.id);
        let mut item = index
            .map(|i| models[i].clone())
            .unwrap_or_else(|| json!({}));

        set(&mut item, &["id"], json!(model.id))?;
        set(
            &mut item,
            &["name"],
            json!(if model.name.trim().is_empty() {
                &model.id
            } else {
                model.name.trim()
            }),
        )?;
        set(&mut item, &["url"], json!(target_url))?;
        // 统一由分组级 apiType 控制协议，避免旧模型级 apiType 残留导致切换协议失效。
        remove(&mut item, &["apiType"]);

        let tool_calling = model
            .supports_tools
            .or_else(|| item.get("toolCalling").and_then(Value::as_bool))
            .unwrap_or(true);
        let vision = model
            .supports_images
            .or_else(|| item.get("vision").and_then(Value::as_bool))
            .unwrap_or(false);
        let max_input = model
            .context_window
            .or_else(|| item.get("maxInputTokens").and_then(Value::as_u64))
            .or_else(|| item.get("contextWindow").and_then(Value::as_u64))
            .unwrap_or(DEFAULT_MAX_INPUT_TOKENS);
        let max_output = model
            .max_output_tokens
            .or_else(|| item.get("maxOutputTokens").and_then(Value::as_u64))
            .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);

        set(&mut item, &["toolCalling"], json!(tool_calling))?;
        set(&mut item, &["vision"], json!(vision))?;
        set(&mut item, &["maxInputTokens"], json!(max_input))?;
        remove(&mut item, &["contextWindow"]);
        set(&mut item, &["maxOutputTokens"], json!(max_output))?;

        if let Some(thinking) = model.supports_reasoning {
            set(&mut item, &["thinking"], json!(thinking))?;
        }

        let active_effort = if model.supports_reasoning == Some(false)
            || model.effort.is_empty()
            || model.effort == "default"
        {
            None
        } else {
            Some(model.effort.as_str())
        };

        if model.supports_reasoning == Some(false) {
            remove(&mut item, &["supportsReasoningEffort"]);
        } else {
            let mut levels = model.reasoning_levels.clone();
            if let Some(effort) = active_effort {
                if !levels.iter().any(|v| v == effort) {
                    levels.push(effort.to_string());
                }
            }
            if !levels.is_empty() {
                set(&mut item, &["supportsReasoningEffort"], json!(levels))?;
            }
        }

        update_model_effort_setting(&mut entry, &model.id, active_effort)?;

        if profile.protocol == "responses" && profile.kind == "gateway" {
            set(&mut item, &["zeroDataRetentionEnabled"], json!(true))?;
        } else if profile.protocol != "responses" && profile.kind == "gateway" {
            remove(&mut item, &["zeroDataRetentionEnabled"]);
        }

        update_request_headers(&mut item, &profile.protocol, &profile.auth_mode, key.as_deref())?;

        if let Some(i) = index {
            models[i] = item;
        } else {
            models.push(item);
        }
    }

    set(&mut entry, &["models"], Value::Array(models))?;
    if let Some(index) = existing_index {
        entries[index] = entry;
    } else {
        entries.push(entry);
    }
    Ok(target_name)
}

pub fn remove_models(
    value: &mut Value,
    group_name: &str,
    removed: &HashSet<&str>,
) {
    let Some(entries) = value.as_array_mut() else {
        return;
    };
    let Some(entry) = entries
        .iter_mut()
        .find(|entry| is_custom_endpoint(entry) && string(entry, "name") == group_name)
    else {
        return;
    };
    if let Some(models) = entry.get_mut("models").and_then(Value::as_array_mut) {
        models.retain(|model| !removed.contains(string(model, "id").as_str()));
    }
    if let Some(settings) = entry.get_mut("settings").and_then(Value::as_object_mut) {
        settings.retain(|id, _| !removed.contains(id.as_str()));
        if settings.is_empty() {
            remove(entry, &["settings"]);
        }
    }
}

pub fn delete(value: &mut Value, group_name: &str) {
    let Some(entries) = value.as_array_mut() else {
        return;
    };
    entries.retain(|entry| !(is_custom_endpoint(entry) && string(entry, "name") == group_name));
}

#[cfg(test)]
#[path = "vscode_tests.rs"]
mod tests;
