use axum::http::HeaderMap;
use serde_json::{json, Value};

use crate::server::config;
use crate::server::core::api_keys;
use crate::server::core::key_scope::KeyScope;
use crate::server::core::key_usage::{self, KeyUsageLease};
use crate::server::errors::GatewayError;
use crate::server::request_stats::{ApiKeyIdentity, RequestSource};

pub const MODEL_TEST: &str = "model_test";
pub const ASSISTANT: &str = "assistant";
pub const ASSISTANT_IMAGES: &str = "assistant_images";
pub const ASSISTANT_TITLE: &str = "assistant_title";
pub const ENV_KEY_ID: &str = "env";

pub fn is_model_endpoint(path: &str) -> bool {
    matches!(path, "/api/models/test" | "/api/model-access/models" | "/api/assistant/chat" | "/api/assistant/images/generations" | "/api/assistant/images/edits")
        || path.strip_prefix("/api/assistant/sessions/").is_some_and(|tail| tail.ends_with("/title"))
        // 工具端点自行校验网关 Key；账号型搜索在运行时校验提供商权限，
        // 独立搜索 API 和网页抓取不使用模型白名单。
        || path.starts_with("/api/web-search")
        || path.starts_with("/skill/")
        || path.starts_with("/mcp/")
}

pub struct ModelAccess {
    pub scope: Option<KeyScope>,
    pub key_source: Option<std::sync::Arc<config::model_key_source::Source>>,
    pub source: RequestSource,
    pub usage_lease: Option<std::sync::Arc<KeyUsageLease>>,
}

pub fn authenticate(headers: &HeaderMap, client: &str) -> Result<ModelAccess, GatewayError> {
    // 显式选择的 x-api-key 不得被 Authorization 中的管理凭证兜底替换。
    let presented = if let Some(value) = headers.get("x-api-key") {
        value.to_str().ok()
    } else {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(crate::server::http::strip_bearer_prefix)
    };
    verify_presented_key(presented, client)
}

/// `/v1beta/*` 专用只读鉴权：按 `x-goog-api-key` → `x-api-key` → `Bearer` → `?key=` 顺序提取，
/// 严格 fail-closed，绝不回落面板会话；且 `?key=` 仅限 `/v1beta/*`。
pub fn authenticate_gemini(
    headers: &HeaderMap,
    query: Option<&str>,
    client: &str,
) -> Result<ModelAccess, GatewayError> {
    let owned = extract_gemini_key(headers, query);
    verify_presented_key(owned.as_deref(), client)
}

/// `/v1beta/*` 真实生成调用鉴权：校验 Key 有效并预占该 Key 的用量限额。
pub fn authenticate_gemini_call(
    headers: &HeaderMap,
    query: Option<&str>,
    client: &str,
) -> Result<ModelAccess, GatewayError> {
    let mut access = authenticate_gemini(headers, query, client)?;
    access.usage_lease = check_usage_limit(access.scope.as_ref())?;
    Ok(access)
}

/// 判断 `/v1beta/models` 探测请求是否显式携带了任意 Gemini 认证凭证。
pub fn has_gemini_credential(headers: &HeaderMap, query: Option<&str>) -> bool {
    headers.contains_key("x-goog-api-key")
        || headers.contains_key("x-api-key")
        || headers.contains_key(axum::http::header::AUTHORIZATION)
        || query_key_param(query).is_some()
}

fn extract_gemini_key(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(value) = headers.get("x-goog-api-key") {
        return value.to_str().ok().map(|text| text.trim().to_string());
    }
    if let Some(value) = headers.get("x-api-key") {
        return value.to_str().ok().map(|text| text.trim().to_string());
    }
    if let Some(value) = headers.get(axum::http::header::AUTHORIZATION) {
        return value
            .to_str()
            .ok()
            .map(|text| crate::server::http::strip_bearer_prefix(text).trim().to_string());
    }
    query_key_param(query)
}

fn query_key_param(query: Option<&str>) -> Option<String> {
    let query = query?;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == "key" {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn verify_presented_key(presented: Option<&str>, client: &str) -> Result<ModelAccess, GatewayError> {
    let key = presented.filter(|key| !key.is_empty()).ok_or_else(|| {
        GatewayError::with_status(401, "模型调用必须选择并携带 API Key，请先在「网关 Key」页创建并启用一把 Key")
            .with_code("model_api_key_required")
    })?;
    let (scope, key_source, identity) = if config::parse::env_api_key_value()
        .is_some_and(|env| crate::server::access::constant_time_eq(env.as_bytes(), key.as_bytes()))
    {
        (None, None, ApiKeyIdentity { source: "env".to_string(), ..Default::default() })
    } else {
        let (scope, source) = config::model_key_source::authenticate_key(key).map_err(|err| match err {
            config::model_key_source::AuthError::Expired => GatewayError::with_status(
                401,
                "所选 API Key 已过期，请在「网关 Key」页延长有效期或更换其他可用 Key",
            )
            .with_code("api_key_expired"),
            config::model_key_source::AuthError::Invalid => GatewayError::with_status(
                401,
                "所选 API Key 已失效、停用或不可用，请重新选择一把启用的 Key",
            )
            .with_code("invalid_api_key"),
        })?;
        let identity = source.log_identity();
        (Some(scope), Some(std::sync::Arc::new(source)), identity)
    };
    Ok(ModelAccess {
        scope,
        key_source,
        source: RequestSource { client: client.to_string(), api_key: identity, ..Default::default() },
        usage_lease: None,
    })
}

/// 真实模型调用入口的鉴权：除校验 Key 有效外，同时核对并预占该 Key 的用量限额。
/// 只读查询（`/v1/models`、`count_tokens`、管理面探测）应继续使用 [`authenticate`]。
pub fn authenticate_call(headers: &HeaderMap, client: &str) -> Result<ModelAccess, GatewayError> {
    let mut access = authenticate(headers, client)?;
    access.usage_lease = check_usage_limit(access.scope.as_ref())?;
    Ok(access)
}

pub fn check_usage_limit(scope: Option<&KeyScope>) -> Result<Option<std::sync::Arc<KeyUsageLease>>, GatewayError> {
    let Some(scope) = scope else {
        return Ok(None);
    };
    let Some(key_id) = scope.key_id() else {
        return Ok(None);
    };
    let lease = key_usage::check_and_reserve(
        key_id,
        scope.key_name().unwrap_or(""),
        scope.usage_limit(),
        scope.max_concurrent(),
    )?;
    Ok(Some(std::sync::Arc::new(lease)))
}

pub async fn models(
    axum::extract::State(state): axum::extract::State<crate::server::ServerState>,
    headers: HeaderMap,
) -> axum::response::Response {
    match authenticate(&headers, "") {
        Ok(access) => crate::server::http::ok_json(
            crate::server::core::providers::catalog::models_response(state.store(), access.scope.as_ref()),
        ),
        Err(error) => error.payload_response(),
    }
}

pub async fn list_keys() -> axum::response::Response {
    crate::server::http::ok_json(json!({
        "keys": key_choices(),
        "routingGroups": routing_group_choices(),
    }))
}

pub fn routing_group_choices() -> Vec<Value> {
    config::routing_profiles()
        .groups
        .values()
        .map(|group| {
            let members: Vec<Value> = group
                .members
                .iter()
                .filter(|member| member.included)
                .map(|member| {
                    json!({
                        "provider": member.provider,
                        "model": member.model,
                    })
                })
                .collect();
            json!({
                "id": group.id,
                "model": group.model,
                "members": members,
            })
        })
        .collect()
}

pub fn key_choices() -> Vec<Value> {
    let mut choices: Vec<Value> = api_keys::list()
        .into_iter()
        .filter(api_keys::ApiKeyEntry::is_usable)
        .map(|entry| {
            let mut value = entry.public_json();
            value["source"] = json!("key");
            value
        })
        .collect();
    if let Some(key) = config::parse::env_api_key_value() {
        choices.push(json!({
            "id": ENV_KEY_ID,
            "name": "环境变量 Key",
            "masked": api_keys::mask(&key),
            "key": key,
            "source": "env",
            "enabled": true,
            "allowedProviders": [],
            "allowedAccounts": [],
            "allowedRoutingGroups": [],
            "allowedModels": [],
            "providerListMode": "allow",
            "accountListMode": "allow",
            "routingGroupListMode": "allow",
            "modelListMode": "allow",
            "usageLimit": null,
            "maxConcurrent": null,
        }));
    }
    choices
}
