use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::server::core::{account_store::AccountStore, limiter, routing, usage_query, usage_records};

pub(crate) fn results_revision(
    accounts: &[Value],
    records: &HashMap<String, usage_records::UsageRecord>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(usage_records::revision().to_le_bytes());
    for account in accounts {
        if account["isGuest"] == true {
            continue;
        }
        let id = routing::account_id(account).unwrap_or("");
        hasher.update(id.as_bytes());
        hasher.update([0u8]);
        if let Some(name) = account.get("name").and_then(Value::as_str) {
            hasher.update(name.as_bytes());
        }
        hasher.update([0u8]);
        if let Some(cfg) = account.get("usageConfigKey").and_then(Value::as_str) {
            hasher.update(cfg.as_bytes());
        }
        hasher.update([1u8]);
        if let Some(record) = records.get(id) {
            hasher.update(record.last_attempt_at.to_le_bytes());
            hasher.update(record.last_success_at.to_le_bytes());
            hasher.update([record.usage.is_some() as u8, record.error.is_some() as u8]);
            hasher.update(record.query_config.as_bytes());
            hasher.update([0u8]);
            hasher.update(record.query_request_id.as_bytes());
            hasher.update([0u8]);
            if let Some(code) = record.code.as_deref() {
                hasher.update(code.as_bytes());
            }
        }
        hasher.update([0xffu8]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(super) fn snapshot(store: &AccountStore, ids: &[String], expected_results_rev: Option<&str>) -> Value {
    let cached = store.routing_snapshot();
    let mut accounts = ids.iter().filter_map(|id| cached.public_by_id.get(id))
        .filter(|account| crate::server::core::account_store::store_view::account_visible(routing::provider_of(account)))
        .map(|account| account.as_ref().clone()).collect::<Vec<_>>();
    accounts.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    accounts.dedup_by(|left, right| left["id"] == right["id"]);
    let now = crate::server::logging::now_ms();
    let records = usage_records::cached_snapshot();
    let results_rev = results_revision(&accounts, &records);
    let results_unchanged = expected_results_rev == Some(results_rev.as_str());
    let mut at = 0;
    let mut results = Vec::new();
    for account in &accounts {
        if account["isGuest"] == true { continue; }
        let id = routing::account_id(account).unwrap_or("");
        let Some(record) = records.get(id) else { continue; };
        at = at.max(record.last_attempt_at);
        if results_unchanged { continue; }
        let stale = !record.query_config.is_empty() && account["usageConfigKey"].as_str() != Some(record.query_config.as_str());
        if let Some(error) = record.error.as_deref() {
            let last_usage = record.usage.as_ref().map(usage_records::compact_for_snapshot);
            results.push(json!({ "id": id, "name": account["name"], "usage": null, "error": error,
                "code": record.code, "diagnostics": record.diagnostics, "at": record.last_attempt_at, "lastUsage": last_usage,
                "lastSuccessAt": record.last_success_at, "requestId": record.query_request_id, "stale": stale }));
        } else if let Some(usage) = record.usage.as_ref() {
            results.push(json!({ "id": id, "name": account["name"], "usage": usage_records::compact_for_snapshot(usage), "error": null,
                "at": record.last_attempt_at, "lastSuccessAt": record.last_success_at, "requestId": record.query_request_id, "stale": stale }));
        }
    }
    let facts = limiter::token_facts();
    let sources = limiter::sources::facts();
    let counts = limiter::counter::facts();
    let mut token_usage = serde_json::Map::new();
    let mut states = serde_json::Map::new();
    let mut quotas = serde_json::Map::new();
    let mut models = serde_json::Map::new();
    let mut limited = serde_json::Map::new();
    for account in &accounts {
        let id = routing::account_id(account).unwrap_or("");
        let provider = routing::provider_of(account);
        token_usage.insert(id.to_string(), json!(limiter::token_usage_rows(account, &facts, now)));
        states.insert(id.to_string(), limiter::types::json_of(&limiter::evaluate::states(account, &sources, &counts, now)));
        quotas.insert(id.to_string(), limiter::sources::rows_for(account, &sources));
        models.entry(provider.to_string()).or_insert_with(|| json!(limiter::sources::account_models(provider)));
        limited.insert(id.to_string(), json!(crate::server::core::accounts_list::limited(account, &sources, &counts, now)));
    }
    let wanted = ids.iter().map(String::as_str).collect::<HashSet<_>>();
    let queries = usage_query::jobs::states(store).into_iter().filter(|query| query["id"].as_str().is_some_and(|id| wanted.contains(id))).collect::<Vec<_>>();
    let daily_burn = crate::server::core::daily_credit_burn::snapshot_for_ids(ids, now);
    let daily_burn_rev = crate::server::core::daily_credit_burn::revision();
    let mut payload = json!({ "at": at, "queries": queries, "skipped": 0, "tokenAt": now,
        "tokenUsage": token_usage, "dailyBurn": daily_burn, "dailyBurnRev": daily_burn_rev,
        "limiterStates": states, "quotaSources": quotas, "limiterModels": models,
        "listLimited": limited, "partial": true, "resultsRev": results_rev });
    if results_unchanged {
        payload["resultsUnchanged"] = Value::Bool(true);
    } else {
        payload["results"] = Value::Array(results);
    }
    payload
}
