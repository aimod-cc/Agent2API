//! GitHub Copilot 模型目录缓存与按账号刷新（保留原始 `supported_endpoints` 供请求选路）。

use std::collections::{BTreeMap, HashSet};
use std::sync::{OnceLock, RwLock};

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::providers::{adapter::ModelRefreshOutcome, catalog_cache};
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{account, credentials, http, ID};

pub const CACHE_SCOPE: &str = "copilotSubscription";
const TTL_MS: i64 = 10 * 60 * 1000;

#[derive(Clone)]
struct AccountCatalog {
    models: Vec<Value>,
    fetched_at: i64,
}

#[derive(Default)]
struct Catalog {
    accounts: BTreeMap<String, AccountCatalog>,
}

static CACHE: OnceLock<RwLock<Catalog>> = OnceLock::new();

fn cache() -> &'static RwLock<Catalog> {
    CACHE.get_or_init(|| {
        let mut state = Catalog::default();
        if let Some(saved) = catalog_cache::load(CACHE_SCOPE) {
            for entry in saved.models {
                let Some(identity) = entry
                    .get("identity")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(models) = entry
                    .get("models")
                    .and_then(Value::as_array)
                    .filter(|m| !m.is_empty())
                else {
                    continue;
                };
                state.accounts.insert(
                    identity.to_string(),
                    AccountCatalog {
                        models: models.clone(),
                        fetched_at: entry
                            .get("fetchedAt")
                            .and_then(Value::as_i64)
                            .unwrap_or(saved.fetched_at),
                    },
                );
            }
        }
        RwLock::new(state)
    })
}

pub fn refresh_meta() -> (bool, i64) {
    let state = cache().read().unwrap_or_else(|e| e.into_inner());
    (
        !state.accounts.is_empty(),
        state
            .accounts
            .values()
            .map(|entry| entry.fetched_at)
            .max()
            .unwrap_or(0),
    )
}

pub(super) fn list() -> Vec<Value> {
    list_for(None)
}

fn list_for(identities: Option<&HashSet<String>>) -> Vec<Value> {
    let state = cache().read().unwrap_or_else(|e| e.into_inner());
    let mut models: BTreeMap<String, Value> = BTreeMap::new();
    for (identity, entry) in &state.accounts {
        if identities.is_some_and(|ids| !ids.contains(identity)) {
            continue;
        }
        for raw in &entry.models {
            let Some(model) = model_view(raw) else {
                continue;
            };
            let id = account::text(&model, &["id"]).to_string();
            match models.get_mut(&id) {
                Some(existing) => {
                    for key in ["maxInputTokens", "maxContextWindow", "maxOutputTokens"] {
                        if let Some(next) = model.get(key).and_then(Value::as_u64) {
                            if existing.get(key).and_then(Value::as_u64).unwrap_or(0) < next {
                                existing[key] = json!(next);
                            }
                        }
                    }
                    if model.get("supportsImages").and_then(Value::as_bool) == Some(true) {
                        existing["supportsImages"] = json!(true);
                    }
                    if model.get("supportsToolCall").and_then(Value::as_bool) == Some(true) {
                        existing["supportsToolCall"] = json!(true);
                    }
                    if existing.get("visibility").and_then(Value::as_str) == Some("hidden")
                        && model.get("visibility").and_then(Value::as_str) == Some("shown")
                    {
                        existing["visibility"] = json!("shown");
                    }
                }
                None => {
                    models.insert(id, model);
                }
            }
        }
    }
    models.into_values().collect()
}

pub(super) fn advertise(store: &AccountStore, manifest: Vec<Value>) -> Vec<Value> {
    let identities: HashSet<_> = store
        .accounts_for_provider(ID)
        .iter()
        .filter_map(|account| {
            account
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| store.plugin_account(id))
                .and_then(|value| account::Tokens::read(&value).ok())
                .map(|tokens| tokens.identity())
        })
        .collect();
    advertise_with_identities(&identities, manifest)
}

fn advertise_with_identities(identities: &HashSet<String>, manifest: Vec<Value>) -> Vec<Value> {
    let allowed: HashSet<String> = list_for(Some(identities))
        .into_iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let allowed_lower: HashSet<String> = allowed.iter().map(|id| id.to_ascii_lowercase()).collect();
    let mut seen: HashSet<String> = HashSet::new();
    manifest
        .into_iter()
        .filter(|item| {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                return false;
            };
            let id_lower = id.to_ascii_lowercase();
            let is_manual = item.get("_manualModel").and_then(Value::as_bool) == Some(true);
            let keep = if is_manual {
                !allowed_lower.contains(&id_lower)
            } else {
                allowed.contains(id)
            };
            keep && seen.insert(id_lower)
        })
        .collect()
}

fn model_view(raw: &Value) -> Option<Value> {
    let id = account::text(raw, &["id"]);
    if id.is_empty() || id.len() > 256 {
        return None;
    }
    if raw
        .pointer("/policy/state")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("disabled"))
    {
        return None;
    }
    let kind = raw
        .pointer("/capabilities/type")
        .or_else(|| raw.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("chat");
    if kind.eq_ignore_ascii_case("embeddings") {
        return None;
    }
    let name = account::text(raw, &["name"]);
    let vendor = account::text(raw, &["vendor"]);
    let mut model = json!({
        "id": id,
        "name": if name.is_empty() { id } else { name },
        "provider": ID,
        "providerName": if vendor.is_empty() { "GitHub Copilot" } else { vendor },
        "owned_by": ID,
    });
    if let Some(limits) = raw.pointer("/capabilities/limits") {
        for (source, target) in [
            ("max_context_window_tokens", "maxContextWindow"),
            ("max_prompt_tokens", "maxInputTokens"),
            ("max_output_tokens", "maxOutputTokens"),
        ] {
            if let Some(val) = limits.get(source).and_then(Value::as_u64).filter(|n| *n > 0) {
                model[target] = json!(val);
            }
        }
    }
    if let Some(supports) = raw.pointer("/capabilities/supports") {
        if let Some(vision) = supports.get("vision").and_then(Value::as_bool) {
            model["supportsImages"] = json!(vision);
        }
        if let Some(tools) = supports.get("tool_calls").and_then(Value::as_bool) {
            model["supportsToolCall"] = json!(tools);
        }
        if let Some(thinking) = supports
            .get("adaptive_thinking")
            .or_else(|| supports.get("reasoning"))
            .and_then(Value::as_bool)
        {
            model["supportsReasoning"] = json!(thinking);
        }
    }
    if raw.get("model_picker_enabled").and_then(Value::as_bool) == Some(false) {
        model["visibility"] = json!("hidden");
    } else if raw.get("model_picker_enabled").and_then(Value::as_bool) == Some(true) {
        model["visibility"] = json!("shown");
    }
    if let Some(endpoints) = raw.get("supported_endpoints").and_then(Value::as_array) {
        let eps: Vec<&str> = endpoints.iter().filter_map(Value::as_str).collect();
        if !eps.is_empty() {
            if eps.iter().any(|e| e.ends_with("/chat/completions")) {
                model["protocol"] = json!("chat_completions");
            } else if eps.iter().any(|e| e.ends_with("/responses")) {
                model["protocol"] = json!("responses");
            } else if eps.iter().any(|e| e.ends_with("/messages")) {
                model["protocol"] = json!("anthropic");
            }
        }
    }
    Some(model)
}

pub(super) fn entry(identity: &str, model: &str) -> Option<Value> {
    let state = cache().read().unwrap_or_else(|e| e.into_inner());
    state
        .accounts
        .get(identity)?
        .models
        .iter()
        .find(|raw| account::text(raw, &["id"]) == model)
        .cloned()
}

pub(super) fn known(identity: &str) -> bool {
    cache()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .accounts
        .contains_key(identity)
}

pub(super) async fn refresh(
    store: &AccountStore,
    account_id: &str,
    force: bool,
) -> ModelRefreshOutcome {
    match refresh_inner(store, account_id, force).await {
        Ok(Some(count)) => ModelRefreshOutcome::refreshed(count),
        Ok(None) => ModelRefreshOutcome::unchanged(),
        Err(error) => ModelRefreshOutcome::failed(error.message),
    }
}

async fn refresh_inner(
    store: &AccountStore,
    account_id: &str,
    force: bool,
) -> Result<Option<usize>, GatewayError> {
    let candidates = store.maintenance_accounts_for_provider(ID);
    let selected = if account_id.is_empty() {
        candidates
            .first()
            .and_then(|item| item.get("id").and_then(Value::as_str))
            .ok_or_else(|| GatewayError::bad_request("请先添加有可用凭据的 Copilot 账号"))?
    } else {
        account_id
    };
    let initial = account::snapshot(store, selected)?;
    if !candidates
        .iter()
        .any(|item| item.get("id").and_then(Value::as_str) == Some(initial.id.as_str()))
    {
        return Err(GatewayError::bad_request(
            "指定 Copilot 账号没有可用于获取模型的凭据，未改用其他账号",
        ));
    }
    let mut ids = vec![initial.id];
    if account_id.is_empty() {
        for item in candidates {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    let mut refreshed = false;
    let mut failure = None;
    for id in ids {
        match refresh_one(store, &id, force).await {
            Ok(outcome) => refreshed |= outcome.is_some(),
            Err(error) if !account_id.is_empty() => return Err(error),
            Err(error) => {
                if failure.is_none() {
                    failure = Some(error);
                }
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(refreshed.then(|| list().len()))
}

async fn refresh_one(
    store: &AccountStore,
    account_id: &str,
    force: bool,
) -> Result<Option<usize>, GatewayError> {
    let snapshot = account::snapshot(store, account_id)?;
    let identity = snapshot.tokens.identity();
    if !force {
        let fresh = cache()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .accounts
            .get(&identity)
            .is_some_and(|entry| logging::now_ms().saturating_sub(entry.fetched_at) < TTL_MS);
        if fresh {
            return Ok(None);
        }
    }
    credentials::ensure(store, &snapshot.id, false).await?;
    let mut retried = false;
    let raw = loop {
        let current = account::snapshot(store, &snapshot.id)?;
        let headers = http::copilot_headers(&current.tokens.copilot_token);
        let request = http::with_headers(
            http::client(current.proxy.as_ref(), current.system_proxy)?
                .get(format!("{}/models", current.tokens.api_base)),
            &headers,
        );
        let reply = http::request(request, 8 * 1024 * 1024, "获取模型").await?;
        if reply.status == 401 && !retried {
            credentials::ensure(store, &snapshot.id, true).await?;
            retried = true;
            continue;
        }
        if !(200..300).contains(&reply.status) {
            return Err(http::response_error("获取模型", &reply));
        }
        break reply.body;
    };
    let models = raw
        .get("data")
        .and_then(Value::as_array)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            GatewayError::with_status(502, "Copilot 没有返回模型目录，已保留上次成功的清单")
        })?;
    if models.len() > 2048 {
        return Err(GatewayError::with_status(502, "Copilot 模型目录条目过多"));
    }
    let count = models.iter().filter_map(model_view).count();
    if count == 0 {
        return Err(GatewayError::with_status(
            502,
            "Copilot 没有返回可用对话模型，已保留上次成功的清单",
        ));
    }
    let now = logging::now_ms();
    let mut state = cache().write().unwrap_or_else(|e| e.into_inner());
    state.accounts.insert(
        identity,
        AccountCatalog {
            models: models.clone(),
            fetched_at: now,
        },
    );
    let saved: Vec<_> = state
        .accounts
        .iter()
        .map(|(identity, entry)| {
            json!({
                "identity": identity,
                "models": entry.models,
                "fetchedAt": entry.fetched_at,
            })
        })
        .collect();
    catalog_cache::save(CACHE_SCOPE, &saved, now);
    drop(state);
    super::super::catalog::invalidate();
    Ok(Some(count))
}

#[cfg(test)]
pub(super) fn seed_for_test(identity: &str, models: Vec<Value>) {
    let mut state = cache().write().unwrap_or_else(|e| e.into_inner());
    state.accounts.insert(
        identity.to_string(),
        AccountCatalog {
            models,
            fetched_at: logging::now_ms(),
        },
    );
}

#[cfg(test)]
pub(super) fn clear_for_test(identity: &str) {
    let mut state = cache().write().unwrap_or_else(|e| e.into_inner());
    state.accounts.remove(identity);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_disabled_and_embedding_models_and_keeps_metadata() {
        assert!(model_view(&json!({
            "id": "disabled-model",
            "policy": { "state": "disabled" }
        }))
        .is_none());
        assert!(model_view(&json!({
            "id": "text-embedding-3-small",
            "capabilities": { "type": "embeddings" }
        }))
        .is_none());
        let item = model_view(&json!({
            "id": "gpt-5-codex",
            "name": "GPT-5 Codex",
            "vendor": "OpenAI",
            "model_picker_enabled": false,
            "supported_endpoints": ["/responses"],
            "capabilities": {
                "type": "chat",
                "limits": {
                    "max_context_window_tokens": 200000,
                    "max_prompt_tokens": 128000,
                    "max_output_tokens": 64000
                },
                "supports": {
                    "vision": true,
                    "tool_calls": true
                }
            },
            "policy": { "state": "enabled" }
        }))
        .expect("valid model");
        assert_eq!(item["protocol"], json!("responses"));
        assert_eq!(item["visibility"], json!("hidden"));
        assert_eq!(item["supportsImages"], json!(true));
        assert_eq!(item["supportsToolCall"], json!(true));
        assert_eq!(item["maxContextWindow"], json!(200000));
    }
}
