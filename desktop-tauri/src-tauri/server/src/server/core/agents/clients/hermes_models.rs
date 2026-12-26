//! Hermes Agent 模型前缀归一化与按路由作用域读取模型别名。

use serde_json::{Map, Value};
use std::collections::HashSet;

use super::super::Model;

const STANDALONE_CUSTOM_ID: &str = "custom";
const CUSTOM_PROVIDER_PREFIX: &str = "custom:";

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

pub(super) fn provider_matches_route(active_provider: &str, route: &str) -> bool {
    let trimmed = active_provider.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed == route || trimmed.strip_prefix(CUSTOM_PROVIDER_PREFIX) == Some(route)
}

/// 当模型名携带与当前命名路由同名的冗余前缀（`<route>/<bare>`）时，
/// 仅在未显式注册带前缀 ID 且已精确注册 `<bare>` ID 时剥离该前缀。
pub(super) fn normalize_route_model(
    model: &str,
    route: &str,
    known_models: &HashSet<String>,
) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() || route.is_empty() || route == STANDALONE_CUSTOM_ID {
        return trimmed.to_string();
    }
    if known_models.contains(trimmed) {
        return trimmed.to_string();
    }
    if let Some((prefix, bare)) = trimmed.split_once('/') {
        if prefix == route && !bare.is_empty() && known_models.contains(bare) {
            return bare.to_string();
        }
    }
    trimmed.to_string()
}

pub(super) fn collect_model_ids(
    models: &[Model],
    existing: Option<&Value>,
) -> HashSet<String> {
    let mut ids = HashSet::new();
    for model in models {
        let id = model.id.trim();
        if !id.is_empty() {
            ids.insert(id.to_string());
        }
    }
    match existing {
        Some(Value::Object(map)) => {
            for key in map.keys() {
                if !key.starts_with("__") && !key.trim().is_empty() {
                    ids.insert(key.trim().to_string());
                }
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(id) if !id.trim().is_empty() => {
                        ids.insert(id.trim().to_string());
                    }
                    Value::Object(map) => {
                        let id = first_str(map, &["id", "name"]);
                        if !id.is_empty() {
                            ids.insert(id.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    ids
}

/// 收集文档中声明的所有命名提供商路由键。
pub(super) fn collect_route_keys(value: &Value) -> HashSet<String> {
    let mut routes = HashSet::new();
    if let Some(providers) = value.get("providers").and_then(Value::as_object) {
        for key in providers.keys() {
            if !key.trim().is_empty() {
                routes.insert(key.trim().to_string());
            }
        }
    }
    match value.get("custom_providers") {
        Some(Value::Object(map)) => {
            for key in map.keys() {
                if !key.trim().is_empty() {
                    routes.insert(key.trim().to_string());
                }
            }
        }
        Some(Value::Array(items)) => {
            for (idx, entry) in items.iter().enumerate() {
                let Some(fields) = entry.as_object() else {
                    continue;
                };
                let key = first_str(fields, &["provider_key", "name"]);
                if key.is_empty() {
                    routes.insert(format!("custom-{}", idx + 1));
                } else {
                    routes.insert(key.to_string());
                }
            }
        }
        _ => {}
    }
    routes
}

fn alias_target_route(
    entry: &Value,
    active_provider: &str,
    known_routes: &HashSet<String>,
) -> Option<String> {
    match entry {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Some((prefix, _)) = trimmed.split_once('/') {
                let route = prefix.strip_prefix(CUSTOM_PROVIDER_PREFIX).unwrap_or(prefix);
                if route != STANDALONE_CUSTOM_ID && known_routes.contains(route) {
                    return Some(route.to_string());
                }
            }
            let active = active_provider
                .trim()
                .strip_prefix(CUSTOM_PROVIDER_PREFIX)
                .unwrap_or(active_provider.trim());
            if !active.is_empty() && active != STANDALONE_CUSTOM_ID && known_routes.contains(active)
            {
                return Some(active.to_string());
            }
            None
        }
        Value::Object(map) => {
            let provider = first_str(map, &["provider"]);
            if !provider.is_empty() {
                let route = provider
                    .strip_prefix(CUSTOM_PROVIDER_PREFIX)
                    .unwrap_or(provider);
                if route != STANDALONE_CUSTOM_ID && known_routes.contains(route) {
                    return Some(route.to_string());
                }
                return None;
            }
            let has_custom_url = !first_str(map, &["base_url", "api_base", "url", "baseUrl"]).is_empty();
            if has_custom_url {
                return None;
            }
            let model = first_str(map, &["model", "default", "name"]);
            if model.is_empty() {
                return None;
            }
            alias_target_route(&Value::String(model.to_string()), active_provider, known_routes)
        }
        _ => None,
    }
}

/// 收集归属当前命名路由 `route` 的全部模型别名 ID（顶层 `model_aliases` 优先并按大小写不敏感遮蔽嵌套 `model.aliases`）。
pub(super) fn route_alias_ids(
    value: &Value,
    route: &str,
    active_provider: &str,
    known_routes: &HashSet<String>,
) -> Vec<String> {
    if route.is_empty() || route == STANDALONE_CUSTOM_ID {
        return Vec::new();
    }
    let mut seen_lower = HashSet::new();
    let mut matched = Vec::new();
    let sources = [
        value.get("model_aliases").and_then(Value::as_object),
        value
            .get("model")
            .and_then(|model| model.get("aliases"))
            .and_then(Value::as_object),
    ];
    for source in sources.into_iter().flatten() {
        for (alias, entry) in source {
            let id = alias.trim();
            if id.is_empty() || id.starts_with("__") {
                continue;
            }
            if !seen_lower.insert(id.to_ascii_lowercase()) {
                continue;
            }
            if alias_target_route(entry, active_provider, known_routes).as_deref() == Some(route) {
                matched.push(id.to_string());
            }
        }
    }
    matched
}
