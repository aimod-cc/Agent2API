use std::collections::{BTreeMap, HashMap};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Extensions, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::account_order_balance::AccountSortBalance;
use crate::server::core::key_scope::KeyScope;
use crate::server::core::{limiter, routing, usage_records};
use crate::server::{config, errors, http, ServerState};

/// Read cached balances only. This deliberately uses read-only authentication:
/// metadata must not consume key usage limits or model-call capacity.
pub async fn quota(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let auth_result = super::model_access::authenticate(&headers, "");
    crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
    let access = match auth_result {
        Ok(access) => access,
        Err(error) => return error.payload_response(),
    };
    if !config::quota_api_enabled() {
        return errors::GatewayError::with_status(
            403,
            "额度快照 API 未启用，请先在管理面开启 quotaApiEnabled",
        )
        .with_code("quota_api_disabled")
        .payload_response();
    }

    let accounts = state.store().routing_snapshot();
    let records = usage_records::cached_snapshot();
    let visible = accounts
        .public_accounts
        .iter()
        .map(|account| account.as_ref())
        .filter(|account| {
            crate::server::core::account_store::store_view::account_visible(routing::provider_of(
                account,
            ))
        });
    http::raw_json(build_quota(visible, &records, access.scope.as_ref()))
}

/// Management endpoints, protected by the panel router alongside /api/cors.
pub async fn get_settings(State(_state): State<ServerState>) -> Response {
    http::ok_json(json!({ "quotaApiEnabled": config::quota_api_enabled() }))
}

pub async fn put_settings(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match http::parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return errors::management_error(400, error.message),
    };
    let Some(enabled) = payload
        .as_object()
        .and_then(|object| object.get(config::KEY_QUOTA_API_ENABLED))
        .and_then(Value::as_bool)
    else {
        return errors::management_error(400, "quotaApiEnabled 必须是 true 或 false");
    };
    if !config::set_quota_api_enabled(enabled) {
        crate::server::logging::log(
            "[Config]",
            "⚠️  额度快照 API 设置写入失败，本次运行内仍生效",
        );
    }
    http::ok_json(json!({ "quotaApiEnabled": config::quota_api_enabled() }))
}

#[derive(Default)]
struct ProviderTotal {
    accounts: usize,
    with_reading: usize,
    remaining: f64,
    total: f64,
    total_complete: bool,
    unit: String,
    incompatible_units: bool,
    updated_at: i64,
    stale: bool,
}

fn build_quota<'a>(
    accounts: impl IntoIterator<Item = &'a Value>,
    records: &HashMap<String, usage_records::UsageRecord>,
    scope: Option<&KeyScope>,
) -> Value {
    let mut totals: BTreeMap<String, ProviderTotal> = BTreeMap::new();
    for account in accounts {
        if account.get("enabled") == Some(&Value::Bool(false))
            || account.get("hasCredentials") != Some(&Value::Bool(true))
            || account.get("isGuest") == Some(&Value::Bool(true))
        {
            continue;
        }
        let provider = routing::provider_of(account);
        let Some(id) = routing::account_id(account) else {
            continue;
        };
        if scope.is_some_and(|scope| !scope.allows_provider(provider) || !scope.allows_account(id))
        {
            continue;
        }
        let total = totals.entry(provider.to_string()).or_default();
        total.accounts += 1;
        if total.accounts == 1 {
            total.total_complete = true;
        }

        let Some(record) = records.get(id) else {
            total.stale = true;
            continue;
        };
        if record.error.is_some()
            || (!record.query_config.is_empty()
                && account.get("usageConfigKey").and_then(Value::as_str)
                    != Some(record.query_config.as_str()))
        {
            total.stale = true;
        }
        let Some(usage) = record.usage.as_ref().filter(|_| record.last_success_at > 0) else {
            total.stale = true;
            continue;
        };
        let balance = AccountSortBalance::from_usage(usage);
        let Some(remaining) = balance.comparable() else {
            total.stale = true;
            continue;
        };

        total.with_reading += 1;
        total.remaining += remaining;
        total.updated_at = total.updated_at.max(record.last_success_at);
        if total.unit.is_empty() {
            total.unit = balance.unit.clone();
        } else if total.unit != balance.unit {
            total.incompatible_units = true;
        }
        if let Some(value) = primary_total(usage, &balance) {
            total.total += value;
        } else {
            total.total_complete = false;
        }
    }

    let providers = totals
        .into_iter()
        .map(|(provider, value)| {
            let complete = value.with_reading == value.accounts && !value.incompatible_units;
            let remaining = complete
                .then_some(value.remaining)
                .filter(|value| value.is_finite());
            let total = (value.total_complete && remaining.is_some())
                .then_some(value.total)
                .filter(|value| value.is_finite() && *value > 0.0);
            let ratio = total.and_then(|capacity| {
                let ratio = (value.remaining / capacity).clamp(0.0, 1.0);
                ratio.is_finite().then_some(ratio)
            });
            (
                provider,
                json!({
                    "remaining": remaining,
                    "total": total,
                    "unit": (!value.unit.is_empty()).then_some(value.unit),
                    "ratio": ratio,
                    "updatedAt": (value.updated_at > 0).then_some(value.updated_at),
                    "accounts": value.accounts,
                    "accountsWithReading": value.with_reading,
                    "stale": value.stale,
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({ "providers": providers })
}

/// Only an explicit account source supplies a capacity for the same primary
/// balance. Credit packs, rolling windows, and provider-specific totals are not
/// safe substitutes, so absence is intentionally represented by `None`.
fn primary_total(usage: &Value, balance: &AccountSortBalance) -> Option<f64> {
    if usage.get("available").is_some() || usage.get("totalLeft").is_some() {
        return None;
    }
    let remaining = balance.comparable()?;
    let mut sources = limiter::sources::parse(usage)
        .sources
        .into_iter()
        .filter(|source| source.id == "account");
    let source = sources.next()?;
    if sources.next().is_some() {
        return None;
    }
    let same_unit = source.unit == balance.unit
        || ((source.unit.eq_ignore_ascii_case("credit")
            || source.unit.eq_ignore_ascii_case("credits"))
            && balance.unit == "积分");
    (source.remaining == Some(remaining)
        && same_unit
        && !source.unlimited
        && !source.local_only
        && !source.local_estimate
        && source.resets_at <= 0
        && source.window.is_none())
    .then_some(source.total)
    .flatten()
    .filter(|total| total.is_finite() && *total > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, provider: &str) -> Value {
        json!({ "id": id, "provider": provider, "enabled": true, "hasCredentials": true, "usageConfigKey": "v1" })
    }

    fn record(usage: Value, at: i64) -> usage_records::UsageRecord {
        usage_records::UsageRecord {
            usage: Some(usage),
            error: None,
            diagnostics: None,
            code: None,
            remaining: None,
            unlimited: false,
            last_success_at: at,
            // A newer attempt alone must not invalidate a successful reading.
            last_attempt_at: at + 1,
            query_config: "v1".into(),
            query_request_id: String::new(),
        }
    }

    fn reading(value: f64, total: Option<f64>, unit: &str) -> Value {
        json!({ "quotaSources": [{ "id": "account", "label": "Account", "remaining": value, "total": total, "unit": unit }] })
    }

    #[test]
    fn sums_only_compatible_complete_readings_and_scopes_accounts() {
        let accounts = [
            account("a", "demo"),
            account("b", "demo"),
            account("other", "other"),
            {
                let mut disabled = account("disabled", "demo");
                disabled["enabled"] = json!(false);
                disabled
            },
        ];
        let records = HashMap::from([
            (
                "a".into(),
                record(reading(80.0, Some(100.0), "credits"), 10),
            ),
            ("b".into(), record(reading(70.0, Some(100.0), "credit"), 20)),
            (
                "other".into(),
                record(
                    json!({
                        "available": 999, "unit": "credits", "name": "__account_name__",
                        "subscriptionId": "__subscription_id__", "token": "__api_token__",
                    }),
                    30,
                ),
            ),
            (
                "disabled".into(),
                record(reading(1000.0, Some(1000.0), "credits"), 40),
            ),
        ]);
        let scope =
            KeyScope::from_allowlists_full(&["demo".into()], &["a".into(), "b".into()], &[], &[]);
        let body = build_quota(accounts.iter(), &records, Some(&scope));
        assert_eq!(body["providers"]["demo"]["remaining"].as_f64(), Some(150.0));
        assert_eq!(body["providers"]["demo"]["total"].as_f64(), Some(200.0));
        assert_eq!(body["providers"]["demo"]["ratio"], 0.75);
        assert_eq!(body["providers"]["demo"]["unit"], "积分");
        assert_eq!(body["providers"]["demo"]["updatedAt"], 20);
        assert_eq!(body["providers"]["demo"]["accounts"], 2);
        assert_eq!(body["providers"]["demo"]["stale"], false);
        assert!(body["providers"].get("other").is_none());
        for marker in [
            "a",
            "other",
            "disabled",
            "__account_name__",
            "__subscription_id__",
            "__api_token__",
        ] {
            assert!(
                !serde_json::to_string(&body)
                    .unwrap()
                    .contains(&format!("\"{marker}\"")),
                "leaked {marker}"
            );
        }
    }

    #[test]
    fn incomplete_or_mixed_units_do_not_become_partial_totals() {
        let accounts = [
            account("a", "demo"),
            account("b", "demo"),
            account("c", "demo"),
        ];
        let mut failed = record(reading(1.0, Some(2.0), "credits"), 10);
        failed.error = Some("upstream private diagnostic".into());
        let records = HashMap::from([
            ("a".into(), failed),
            ("b".into(), record(reading(2.0, Some(4.0), "tokens"), 20)),
            (
                "c".into(),
                record(json!({ "available": null, "unit": "credits" }), 30),
            ),
        ]);
        let body = build_quota(accounts.iter(), &records, None);
        let quota = &body["providers"]["demo"];
        assert_eq!(quota["remaining"], Value::Null);
        assert_eq!(quota["total"], Value::Null);
        assert_eq!(quota["ratio"], Value::Null);
        assert_eq!(quota["accounts"], 3);
        assert_eq!(quota["accountsWithReading"], 2);
        assert_eq!(quota["stale"], true);
        assert!(!body.to_string().contains("upstream private diagnostic"));
    }

    #[test]
    fn total_requires_the_same_unambiguous_non_rolling_source() {
        for input in [
            json!({ "available": 7, "unit": "credits", "quotaSources": [{ "id": "account", "label": "Account", "remaining": 7, "total": 10, "unit": "credits" }] }),
            reading(1.0, Some(0.0), "credits"),
            json!({ "quotaSources": [{ "id": "account", "label": "Account", "remaining": 1, "total": 2, "unit": "credits", "resetsAt": 100 }] }),
            json!({ "quotaSources": [
                { "id": "account", "label": "Account", "remaining": 1, "total": 2, "unit": "credits" },
                { "id": "account", "label": "Account", "remaining": 1, "total": 3, "unit": "credits" },
            ] }),
        ] {
            assert_eq!(
                primary_total(&input, &AccountSortBalance::from_usage(&input)),
                None
            );
        }
        let input = reading(7.0, Some(10.0), "credits");
        assert_eq!(
            primary_total(&input, &AccountSortBalance::from_usage(&input)),
            Some(10.0)
        );
    }

    #[test]
    fn remaining_can_exist_without_an_invented_capacity() {
        let accounts = [account("a", "demo")];
        let usage =
            json!({ "quotaSources": [{ "id": "only-source", "remaining": 42, "unit": "tokens" }] });
        let records = HashMap::from([("a".into(), record(usage, 10))]);
        let body = build_quota(accounts.iter(), &records, None);
        assert_eq!(body["providers"]["demo"]["remaining"].as_f64(), Some(42.0));
        assert_eq!(body["providers"]["demo"]["total"], Value::Null);
        assert_eq!(body["providers"]["demo"]["ratio"], Value::Null);
    }

    #[test]
    fn excludes_guest_accounts_from_public_snapshot() {
        let mut guest = account("guest-acc", "demo");
        guest["isGuest"] = json!(true);
        let regular = account("regular-acc", "demo");
        let records = HashMap::from([
            (
                "guest-acc".into(),
                record(reading(500.0, Some(500.0), "credits"), 10),
            ),
            (
                "regular-acc".into(),
                record(reading(40.0, Some(100.0), "credits"), 20),
            ),
        ]);
        let body = build_quota([regular, guest].iter(), &records, None);
        assert_eq!(body["providers"]["demo"]["accounts"], 1);
        assert_eq!(body["providers"]["demo"]["accountsWithReading"], 1);
        assert_eq!(body["providers"]["demo"]["remaining"].as_f64(), Some(40.0));
        assert_eq!(body["providers"]["demo"]["total"].as_f64(), Some(100.0));
        assert_eq!(body["providers"]["demo"]["ratio"], 0.4);
    }

    #[test]
    fn public_snapshot_retains_is_guest_field_for_quota_filtering() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("quota-guest-check");
        let store = crate::server::core::account_store::AccountStore::with_db(Some(db));
        let id = store
            .plugin_upsert_account(
                "quota-guest-1",
                "chatglm",
                "guest",
                &json!({ "token": "guest-tok" }),
                &json!({ "isGuest": true }),
                false,
            )
            .expect("插件访客账号应能落库")["id"]
            .as_str()
            .expect("公开形态应带 id")
            .to_string();
        let snapshot = store.routing_snapshot();
        let public = snapshot
            .public_accounts
            .iter()
            .find(|item| routing::account_id(item) == Some(id.as_str()))
            .expect("public_accounts should include created account");
        assert_eq!(public.get("isGuest"), Some(&Value::Bool(true)));
        let route = snapshot
            .accounts
            .iter()
            .find(|item| routing::account_id(item) == Some(id.as_str()))
            .expect("accounts should include created account");
        assert!(route.get("isGuest").is_none());
    }
}
