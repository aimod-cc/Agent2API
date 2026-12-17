//! Hermes Agent 模型与多提供商配置适配。
//!
//! 配置文件为 `<profile_dir>/config.yaml`，密钥写入同目录 `.env` 并通过 `key_env` 引用
//! （读取时向后兼容明文 `api_key` 与 `${ENV_VAR}` 写法）：
//! - 一期基础：`model:`（`default` / `provider` / `base_url` / `api_mode` / `context_length`）与 `.env`；
//! - 二期扩展：`providers:` 多提供商并存，支持 `openai_chat`（`chat_completions`）、
//!   `responses`（`codex_responses`）与 `anthropic`（`anthropic_messages`）三种协议。

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::Path;

use super::super::{
    files::{self, Change},
    validate, Model, Profile,
};
use super::{gemini, native_entry, native_id, remove, set};

const STANDALONE_CUSTOM_ID: &str = "custom";

fn api_mode_of(protocol: &str) -> Option<&'static str> {
    match protocol {
        "openai_chat" => Some("chat_completions"),
        "responses" => Some("codex_responses"),
        "anthropic" => Some("anthropic_messages"),
        _ => None,
    }
}

fn protocol_of(api_mode: &str, base_url: &str) -> &'static str {
    match api_mode.trim().to_ascii_lowercase().as_str() {
        "chat_completions"
        | "openai"
        | "openai_chat"
        | "openai-chat"
        | "chat-completions"
        | "chatcompletions" => "openai_chat",
        "codex_responses" | "responses" | "openai_responses" | "openai-responses" => "responses",
        "anthropic_messages" | "anthropic" | "anthropic-messages" | "messages" => "anthropic",
        "" => {
            let lower = base_url.trim().to_ascii_lowercase();
            if lower.contains("/anthropic") {
                "anthropic"
            } else {
                "openai_chat"
            }
        }
        _ => "",
    }
}

fn route_of(source: &str, profile: &Profile) -> String {
    if !source.trim().is_empty() {
        return source.trim().to_string();
    }
    let raw = native_id(profile).to_lowercase();
    let mut route = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            route.push(ch);
        } else if !route.ends_with('-') {
            route.push('-');
        }
    }
    let route = route.trim_matches(['-', '_']).to_string();
    if route.is_empty() || route == STANDALONE_CUSTOM_ID {
        "agent2api".into()
    } else {
        route
    }
}

fn env_key_of(route: &str) -> String {
    let mut name = String::new();
    for ch in route.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch.to_ascii_uppercase());
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    let trimmed = name.trim_matches('_');
    if trimmed.is_empty() {
        "AGENT2API_API_KEY".into()
    } else {
        format!("{trimmed}_API_KEY")
    }
}

fn first_str<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
    for key in keys {
        if let Some(value) = map.get(*key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    ""
}

fn normalize_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

fn read_secret(entry: &Map<String, Value>, env_text: &str) -> (String, String) {
    let key_env = first_str(entry, &["key_env", "api_key_env", "keyEnv", "apiKeyEnv"]);
    if !key_env.is_empty() {
        let secret = gemini::env_value(env_text, key_env).unwrap_or_default();
        return (key_env.to_string(), secret);
    }
    let raw_key = first_str(entry, &["api_key", "apiKey"]);
    if let Some(var_name) = raw_key
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let secret = gemini::env_value(env_text, var_name).unwrap_or_default();
        return (var_name.to_string(), secret);
    }
    (String::new(), raw_key.to_string())
}

fn read_models(value: Option<&Value>, provider_context: Option<u64>) -> Vec<Model> {
    let mut models = Vec::new();
    match value {
        Some(Value::Object(map)) => {
            for (id, meta) in map {
                if id.starts_with("__") {
                    continue;
                }
                let context_window = meta
                    .get("context_length")
                    .or_else(|| meta.get("contextLength"))
                    .and_then(Value::as_u64)
                    .or(provider_context);
                models.push(Model {
                    id: id.clone(),
                    name: meta
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    context_window,
                    ..Default::default()
                });
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(id) if !id.trim().is_empty() => {
                        models.push(Model {
                            id: id.trim().into(),
                            context_window: provider_context,
                            ..Default::default()
                        });
                    }
                    Value::Object(map) => {
                        let id = first_str(map, &["id", "name"]);
                        if !id.is_empty() {
                            let context_window = map
                                .get("context_length")
                                .or_else(|| map.get("contextLength"))
                                .and_then(Value::as_u64)
                                .or(provider_context);
                            models.push(Model {
                                id: id.into(),
                                context_window,
                                ..Default::default()
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    models
}

fn read_model_section(value: &Value) -> (String, String, String, String, Option<u64>) {
    let model = value.get("model");
    let map = model.and_then(Value::as_object);
    let provider = map
        .map(|m| first_str(m, &["provider"]))
        .filter(|s| !s.is_empty())
        .or_else(|| value.get("provider").and_then(Value::as_str).map(str::trim))
        .unwrap_or("")
        .to_string();
    let default_model = map
        .map(|m| first_str(m, &["default", "model", "name"]))
        .filter(|s| !s.is_empty())
        .or_else(|| model.and_then(Value::as_str).map(str::trim))
        .unwrap_or("")
        .to_string();
    let base_url = map
        .map(|m| first_str(m, &["base_url", "api_base", "baseUrl"]))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            value
                .get("base_url")
                .or_else(|| value.get("api_base"))
                .and_then(Value::as_str)
                .map(str::trim)
        })
        .unwrap_or("")
        .to_string();
    let api_mode = map
        .map(|m| first_str(m, &["api_mode", "transport", "apiMode"]))
        .unwrap_or("")
        .to_string();
    let context_length = map
        .and_then(|m| m.get("context_length").or_else(|| m.get("contextLength")))
        .or_else(|| value.get("context_length"))
        .and_then(Value::as_u64);
    (provider, default_model, base_url, api_mode, context_length)
}

fn parse_provider_entry(
    key: &str,
    entry: &Value,
    env_text: &str,
    model_section: &Value,
    active_provider: &str,
    active_model: &str,
    active_base_url: &str,
) -> Option<Profile> {
    let fields = entry.as_object()?;
    let base_url = first_str(fields, &["base_url", "url", "api", "baseUrl"]);
    if base_url.is_empty() {
        // 忽略仅覆盖 timeout 等参数的内置提供商条目（如 providers.anthropic: { request_timeout_seconds: 30 }）
        return None;
    }
    let api_mode = first_str(fields, &["api_mode", "transport", "apiMode"]);
    let display = first_str(fields, &["name"]);
    let display = if display.is_empty() { key } else { display };
    let mut profile = Profile::new(key, display, protocol_of(api_mode, base_url), base_url);
    let (env_key, api_key) = read_secret(fields, env_text);
    profile.env_key = env_key;
    profile.api_key = api_key;

    let provider_context = fields
        .get("context_length")
        .or_else(|| fields.get("contextLength"))
        .and_then(Value::as_u64);
    profile.models = read_models(fields.get("models"), provider_context);

    let entry_model = first_str(fields, &["model", "default_model", "defaultModel"]);
    let is_active = active_provider == key
        || (active_provider == STANDALONE_CUSTOM_ID
            && !active_base_url.is_empty()
            && normalize_url(active_base_url) == normalize_url(base_url));
    if is_active && !active_model.is_empty() {
        profile.model = active_model.to_string();
    } else if !entry_model.is_empty() {
        profile.model = entry_model.to_string();
    } else if let Some(first) = profile.models.first() {
        profile.model = first.id.clone();
    }
    if !profile.model.is_empty() && !profile.models.iter().any(|m| m.id == profile.model) {
        profile.models.insert(
            0,
            Model {
                id: profile.model.clone(),
                context_window: provider_context,
                ..Default::default()
            },
        );
    }

    profile.enabled = is_active;
    profile.default = is_active;
    profile.native.source_id = key.to_string();
    profile.native.entry = entry.clone();
    profile.native.settings = model_section.clone();
    Some(profile)
}

pub fn read(path: &Path, value: &Value) -> Result<Vec<Profile>, String> {
    if !value.is_object() && !value.is_null() {
        return Err("Hermes config.yaml 根节点必须是映射对象".into());
    }
    let env_bytes = files::read(&path.with_file_name(".env"))?;
    let env_text = files::text(env_bytes.as_deref())?;
    let model_section = value.get("model").cloned().unwrap_or(Value::Null);
    let (active_provider, active_model, active_base_url, active_api_mode, active_context) =
        read_model_section(value);

    let mut profiles = Vec::new();
    let mut seen_keys = HashSet::new();

    if let Some(providers) = value.get("providers").and_then(Value::as_object) {
        for (key, entry) in providers {
            if let Some(profile) = parse_provider_entry(
                key,
                entry,
                &env_text,
                &model_section,
                &active_provider,
                &active_model,
                &active_base_url,
            ) {
                seen_keys.insert(key.clone());
                profiles.push(profile);
            }
        }
    }

    // 向后兼容旧版 custom_providers（支持映射或数组形式）
    match value.get("custom_providers") {
        Some(Value::Object(map)) => {
            for (key, entry) in map {
                if seen_keys.contains(key) {
                    continue;
                }
                if let Some(profile) = parse_provider_entry(
                    key,
                    entry,
                    &env_text,
                    &model_section,
                    &active_provider,
                    &active_model,
                    &active_base_url,
                ) {
                    seen_keys.insert(key.clone());
                    profiles.push(profile);
                }
            }
        }
        Some(Value::Array(items)) => {
            for (idx, entry) in items.iter().enumerate() {
                let Some(fields) = entry.as_object() else {
                    continue;
                };
                let key = first_str(fields, &["provider_key", "name"]);
                let key = if key.is_empty() {
                    format!("custom-{}", idx + 1)
                } else {
                    key.to_string()
                };
                if seen_keys.contains(&key) {
                    continue;
                }
                if let Some(profile) = parse_provider_entry(
                    &key,
                    entry,
                    &env_text,
                    &model_section,
                    &active_provider,
                    &active_model,
                    &active_base_url,
                ) {
                    seen_keys.insert(key);
                    profiles.push(profile);
                }
            }
        }
        _ => {}
    }

    // 兼容仅配置了顶层 model:（provider: custom 或自定义 base_url）而未使用 providers: 的情况
    let matched_active = profiles.iter().any(|p| p.enabled);
    if !matched_active && !active_base_url.is_empty() {
        let mut profile = Profile::new(
            STANDALONE_CUSTOM_ID,
            if active_provider.is_empty() || active_provider == STANDALONE_CUSTOM_ID {
                "Hermes 自定义配置"
            } else {
                &active_provider
            },
            protocol_of(&active_api_mode, &active_base_url),
            &active_base_url,
        );
        if let Some(map) = model_section.as_object() {
            let (env_key, api_key) = read_secret(map, &env_text);
            profile.env_key = env_key;
            profile.api_key = api_key;
        }
        if profile.api_key.is_empty() && profile.env_key.is_empty() {
            if let Some(key) = gemini::env_value(&env_text, "OPENAI_API_KEY") {
                profile.env_key = "OPENAI_API_KEY".into();
                profile.api_key = key;
            }
        }
        profile.model = active_model.clone();
        if !active_model.is_empty() {
            profile.models.push(Model {
                id: active_model,
                context_window: active_context,
                ..Default::default()
            });
        }
        profile.enabled = true;
        profile.default = true;
        profile.native.source_id = STANDALONE_CUSTOM_ID.into();
        profile.native.entry = model_section.clone();
        profile.native.settings = model_section;
        profiles.push(profile);
    }

    Ok(profiles)
}

fn model_entries(models: &[Model], existing: Option<&Value>) -> Result<Value, String> {
    let existing_map = existing.and_then(Value::as_object);
    let mut map = Map::new();
    for model in models {
        let id = model.id.trim();
        if id.is_empty() {
            return Err("模型 ID 不能为空".into());
        }
        let mut meta = existing_map
            .and_then(|old| old.get(id))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(ctx) = model.context_window {
            meta.insert("context_length".into(), json!(ctx));
        } else {
            meta.remove("context_length");
        }
        map.insert(id.to_string(), Value::Object(meta));
    }
    Ok(Value::Object(map))
}

fn default_model_of(profile: &Profile) -> String {
    let direct = profile.model.trim();
    if !direct.is_empty() {
        return direct.to_string();
    }
    profile
        .models
        .first()
        .map(|model| model.id.trim().to_string())
        .unwrap_or_default()
}

fn default_context_of(profile: &Profile, default_model: &str) -> Option<u64> {
    profile
        .models
        .iter()
        .find(|model| model.id.trim() == default_model)
        .and_then(|model| model.context_window)
}

fn apply_model_section(
    value: &mut Value,
    provider: &str,
    default_model: &str,
    base_url: &str,
    api_mode: &str,
    context_length: Option<u64>,
) -> Result<(), String> {
    set(value, &["model", "provider"], json!(provider))?;
    if !default_model.is_empty() {
        set(value, &["model", "default"], json!(default_model))?;
    }
    set(value, &["model", "base_url"], json!(base_url))?;
    set(value, &["model", "api_mode"], json!(api_mode))?;
    if let Some(ctx) = context_length {
        set(value, &["model", "context_length"], json!(ctx))?;
    }
    // 清理旧别名字段，避免与 canonical 键冲突
    for legacy in ["model", "name", "api_base"] {
        remove(value, &["model", legacy]);
    }
    Ok(())
}

fn build_env_change(path: &Path, updates: &[(&str, Option<String>)]) -> Result<Change, String> {
    let mut change = Change::load(path.with_file_name(".env"))?;
    let original = files::text(change.before.as_deref())?;
    let rendered = gemini::merge_env(&original, updates)?;
    change.after = Some(rendered.into_bytes());
    Ok(change)
}

pub fn write(
    path: &Path,
    value: &mut Value,
    profile: &Profile,
    operation: &str,
    warnings: &mut Vec<String>,
) -> Result<Vec<Change>, String> {
    let api_mode = api_mode_of(&profile.protocol)
        .ok_or("Hermes Agent 只支持 OpenAI Chat Completions、OpenAI Responses 与 Anthropic Messages")?;
    let base = normalize_url(&profile.base_url);
    if base.is_empty() {
        return Err("请填写 Hermes Agent 的接口基址".into());
    }
    let default_model = default_model_of(profile);
    let default_context = default_context_of(profile, &default_model);

    // 若用户直接编辑导入的独立 model:（provider: custom）配置，则原地更新 model: 段
    if profile.native.source_id == STANDALONE_CUSTOM_ID {
        apply_model_section(
            value,
            STANDALONE_CUSTOM_ID,
            &default_model,
            &base,
            api_mode,
            default_context,
        )?;
        let existing_env = value
            .pointer("/model/key_env")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut pending: Option<(String, String)> = None;
        match validate::credential(profile)?.as_deref() {
            Some(key) if !key.is_empty() => {
                let env_var = if profile.auth_mode == "preserve" && !existing_env.is_empty() {
                    existing_env
                } else {
                    "OPENAI_API_KEY".into()
                };
                set(value, &["model", "key_env"], json!(&env_var))?;
                remove(value, &["model", "api_key"]);
                pending = Some((env_var, key.to_string()));
            }
            Some(_) => {
                remove(value, &["model", "key_env"]);
                remove(value, &["model", "api_key"]);
            }
            None if profile.auth_mode == "env" => {
                set(value, &["model", "key_env"], json!(profile.env_key))?;
                remove(value, &["model", "api_key"]);
            }
            None => {}
        }
        let mut extra = Vec::new();
        if let Some((env_var, key)) = pending {
            extra.push(build_env_change(path, &[(&env_var, Some(key))])?);
            warnings.push(
                "同时修改 config.yaml 与同目录 .env；密钥以 key_env 引用方式保存。".into(),
            );
        }
        return Ok(extra);
    }

    let route = route_of(&profile.native.source_id, profile);
    let existing = value
        .get("providers")
        .and_then(|providers| providers.get(route.as_str()));
    let mut entry = native_entry(existing, &profile.native.entry)?;

    let display = profile.name.trim();
    if !display.is_empty() && display != route {
        set(&mut entry, &["name"], json!(display))?;
    } else {
        remove(&mut entry, &["name"]);
    }
    set(&mut entry, &["base_url"], json!(&base))?;
    set(&mut entry, &["api_mode"], json!(api_mode))?;
    for legacy in ["url", "api", "baseUrl", "transport", "apiMode"] {
        remove(&mut entry, &[legacy]);
    }
    if !default_model.is_empty() {
        set(&mut entry, &["model"], json!(&default_model))?;
        remove(&mut entry, &["default_model"]);
    }
    if !profile.models.is_empty() {
        let models = model_entries(&profile.models, entry.get("models"))?;
        set(&mut entry, &["models"], models)?;
    }
    if let Some(ctx) = default_context {
        set(&mut entry, &["context_length"], json!(ctx))?;
    }

    let existing_ref = entry
        .get("key_env")
        .or_else(|| entry.get("api_key_env"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut pending: Option<(String, String)> = None;
    match validate::credential(profile)?.as_deref() {
        Some(key) if !key.is_empty() => {
            let env_var = if profile.auth_mode == "preserve" && !existing_ref.is_empty() {
                existing_ref
            } else {
                env_key_of(&route)
            };
            set(&mut entry, &["key_env"], json!(&env_var))?;
            remove(&mut entry, &["api_key"]);
            remove(&mut entry, &["api_key_env"]);
            pending = Some((env_var, key.to_string()));
        }
        Some(_) => {
            remove(&mut entry, &["key_env"]);
            remove(&mut entry, &["api_key"]);
            remove(&mut entry, &["api_key_env"]);
        }
        None if profile.auth_mode == "env" => {
            set(&mut entry, &["key_env"], json!(profile.env_key))?;
            remove(&mut entry, &["api_key"]);
            remove(&mut entry, &["api_key_env"]);
        }
        None => {}
    }

    set(value, &["providers", &route], entry)?;

    let selected = value
        .pointer("/model/provider")
        .and_then(Value::as_str)
        .is_some_and(|current| current.trim() == route);
    if (operation == "default" || selected) && !default_model.is_empty() {
        apply_model_section(
            value,
            &route,
            &default_model,
            &base,
            api_mode,
            default_context,
        )?;
        remove(value, &["model", "api_key"]);
    }

    let mut extra = Vec::new();
    if let Some((env_var, key)) = pending {
        extra.push(build_env_change(path, &[(&env_var, Some(key))])?);
        warnings.push("同时修改 config.yaml 与同目录 .env；密钥以 key_env 引用方式保存。".into());
    }
    Ok(extra)
}

pub fn delete(path: &Path, value: &mut Value, profile: &Profile) -> Result<Vec<Change>, String> {
    if profile.native.source_id == STANDALONE_CUSTOM_ID {
        for key in ["provider", "default", "model", "name", "base_url", "api_base", "api_mode", "api_key", "key_env"] {
            remove(value, &["model", key]);
        }
        return Ok(Vec::new());
    }

    let route = route_of(&profile.native.source_id, profile);
    let owned_env = value
        .pointer(&format!("/providers/{route}/key_env"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| *key == env_key_of(&route))
        .map(str::to_string);

    remove(value, &["providers", &route]);

    let selected = value
        .pointer("/model/provider")
        .and_then(Value::as_str)
        .is_some_and(|current| current.trim() == route);
    if selected {
        for key in ["provider", "default", "base_url", "api_mode"] {
            remove(value, &["model", key]);
        }
    }

    let mut extra = Vec::new();
    if let Some(env_var) = owned_env {
        let still_referenced = value
            .get("providers")
            .and_then(Value::as_object)
            .is_some_and(|providers| {
                providers.values().any(|entry| {
                    entry.get("key_env").and_then(Value::as_str) == Some(env_var.as_str())
                })
            });
        if !still_referenced && path.with_file_name(".env").is_file() {
            extra.push(build_env_change(path, &[(&env_var, None)])?);
        }
    }
    Ok(extra)
}

#[cfg(test)]
mod tests {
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

                let dir = crate::paths::config_dir().join(".hermes");
                std::fs::create_dir_all(&dir).unwrap();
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
                assert_eq!(parsed.pointer("/model/provider").and_then(|v| v.as_str()), Some("agent2api"));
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
                assert_eq!(parsed2.pointer("/model/provider").and_then(|v| v.as_str()), Some("agent2api"));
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
}
