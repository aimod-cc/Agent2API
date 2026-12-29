//! GitHub Copilot 订阅额度查询：读取 `/copilot_internal/user`，兼容新版 `quota_snapshots` 与旧版配额字段。

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::errors::GatewayError;

use super::{account, http, ID};

pub(super) async fn query(store: &AccountStore, account_id: &str) -> Result<Value, GatewayError> {
    let snapshot = account::snapshot(store, account_id)?;
    let headers = http::github_headers(&snapshot.tokens.github_token);
    let request = http::with_headers(
        http::client(snapshot.proxy.as_ref(), snapshot.system_proxy)?.get(http::COPILOT_USER_URL),
        &headers,
    );
    let reply = http::request(request, 4 * 1024 * 1024, "读取额度").await?;
    if !(200..300).contains(&reply.status) {
        return Err(http::response_error("读取额度", &reply));
    }
    let current = account::snapshot(store, &snapshot.id)?;
    if current.tokens.github_token != snapshot.tokens.github_token
        || current.tokens.identity() != snapshot.tokens.identity()
    {
        return Err(GatewayError::with_status(
            409,
            "读取 Copilot 额度时凭据已变化，请重新查询",
        ));
    }
    parse(&reply.body)
}

fn number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

fn parse_reset_ms(raw: &Value) -> Option<i64> {
    for key in ["quota_reset_date_utc", "quota_reset_date", "resetDate", "reset_date"] {
        let Some(value) = raw.get(key) else { continue };
        if let Some(text) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(text) {
                return Some(dt.timestamp_millis());
            }
            if let Ok(date) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                if let Some(dt) = date.and_hms_opt(0, 0, 0) {
                    return Some(dt.and_utc().timestamp_millis());
                }
            }
        }
        if let Some(at) = value.as_i64().filter(|n| *n > 0) {
            return if at < 100_000_000_000 {
                at.checked_mul(1000)
            } else {
                Some(at)
            };
        }
    }
    None
}

fn label_for_bucket(key: &str) -> &str {
    match key {
        "premium_interactions" => "高级请求",
        "chat" => "对话额度",
        "completions" => "代码补全",
        other => other,
    }
}

fn push_snapshot_bucket(
    key: &str,
    bucket: &Value,
    fallback_reset: Option<i64>,
    windows: &mut Vec<Value>,
    wallets: &mut Vec<Value>,
    sources: &mut Vec<Value>,
) -> (bool, Option<f64>) {
    let label = label_for_bucket(key);
    let entitlement = number(bucket.get("entitlement").or_else(|| bucket.get("entitlementRequests")));
    let unlimited = bucket.get("unlimited").and_then(Value::as_bool) == Some(true)
        || entitlement.is_some_and(|e| e < 0.0);
    let remaining_count = number(bucket.get("remaining")).or_else(|| {
        let total = entitlement.filter(|e| *e >= 0.0)?;
        let used = number(bucket.get("usedRequests").or_else(|| bucket.get("used")))?;
        Some((total - used).max(0.0))
    });
    let remaining_pct = if unlimited {
        Some(100.0)
    } else {
        number(bucket.get("percent_remaining").or_else(|| bucket.get("remainingPercentage")))
            .map(|p| p.clamp(0.0, 100.0))
            .or_else(|| {
                let total = entitlement.filter(|e| *e > 0.0)?;
                let rem = remaining_count?;
                Some((rem / total * 100.0).clamp(0.0, 100.0))
            })
    };
    let used_pct = remaining_pct.map(|r| (100.0 - r).clamp(0.0, 100.0));
    let resets_at = parse_reset_ms(bucket).or(fallback_reset);

    let mut row = json!({
        "key": key,
        "label": label,
        "window": "monthly",
        "unlimited": unlimited,
    });
    if let Some(used) = used_pct {
        row["usedPercent"] = json!(used);
    }
    if let Some(rem) = remaining_pct {
        row["remainingPercent"] = json!(rem);
        row["view"] = if unlimited {
            json!("不限量")
        } else {
            json!(format!("剩 {:.1}%", rem))
        };
    }
    if let Some(total) = entitlement.filter(|e| *e >= 0.0) {
        row["limit"] = json!(total);
    }
    if let Some(rem_count) = remaining_count {
        row["remaining"] = json!(rem_count);
    }
    if let Some(ts) = resets_at {
        row["resetsAt"] = json!(ts);
    }
    windows.push(row);

    if !unlimited {
        if let Some(rem) = remaining_pct {
            wallets.push(json!({
                "type": key,
                "displayName": label,
                "balance": rem,
                "unit": "%",
                "resetsAt": resets_at,
            }));
        }
    }
    let mut source = json!({
        "id": format!("bucket:{key}"),
        "provider": ID,
        "label": label,
        "unit": "%",
        "unlimited": unlimited,
        "remainingPercent": remaining_pct,
    });
    if let Some(ts) = resets_at {
        source["resetsAt"] = json!(ts);
    }
    sources.push(source);
    (unlimited, if unlimited { None } else { remaining_pct })
}

pub(super) fn parse(raw: &Value) -> Result<Value, GatewayError> {
    if !raw.is_object()
        || ["quota_snapshots", "limited_user_quotas", "monthly_quotas", "copilot_plan"]
            .iter()
            .all(|k| raw.get(*k).is_none())
    {
        return Err(GatewayError::with_status(
            502,
            "Copilot 没有返回可识别的额度数据，未把未知额度记为零",
        ));
    }
    let plan = raw
        .get("copilot_plan")
        .or_else(|| raw.get("access_type_sku"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let fallback_reset = parse_reset_ms(raw);

    let mut windows = Vec::new();
    let mut wallets = Vec::new();
    let mut sources = Vec::new();
    let mut limited_remaining = Vec::new();
    let mut primary_remaining: Option<f64> = None;
    let mut any_unlimited = false;

    if let Some(snapshots) = raw.get("quota_snapshots").and_then(Value::as_object) {
        let preferred_order = ["premium_interactions", "chat", "completions"];
        let mut keys: Vec<&str> = preferred_order
            .into_iter()
            .filter(|k| snapshots.contains_key(*k))
            .collect();
        for key in snapshots.keys() {
            if !keys.contains(&key.as_str()) {
                keys.push(key.as_str());
            }
        }
        for key in keys {
            let Some(bucket) = snapshots.get(key).filter(|v| v.is_object()) else {
                continue;
            };
            let (unlimited, rem) = push_snapshot_bucket(
                key,
                bucket,
                fallback_reset,
                &mut windows,
                &mut wallets,
                &mut sources,
            );
            any_unlimited |= unlimited;
            if let Some(val) = rem {
                if key == "premium_interactions" {
                    primary_remaining = Some(val);
                }
                limited_remaining.push(val);
            }
        }
    } else if let (Some(limited), Some(monthly)) = (
        raw.get("limited_user_quotas").and_then(Value::as_object),
        raw.get("monthly_quotas").and_then(Value::as_object),
    ) {
        for key in ["chat", "completions"] {
            let Some(total) = number(monthly.get(key)).filter(|t| *t > 0.0) else {
                continue;
            };
            let Some(rem) = number(limited.get(key)).map(|r| r.max(0.0)) else {
                continue;
            };
            let synth = json!({
                "entitlement": total,
                "remaining": rem,
                "percent_remaining": (rem / total * 100.0).clamp(0.0, 100.0),
            });
            let (_, pct) = push_snapshot_bucket(
                key,
                &synth,
                fallback_reset,
                &mut windows,
                &mut wallets,
                &mut sources,
            );
            if let Some(val) = pct {
                limited_remaining.push(val);
            }
        }
    }

    let available = primary_remaining.or_else(|| limited_remaining.into_iter().reduce(f64::min));
    let unlimited_only = available.is_none() && any_unlimited;
    let mut report = json!({
        "available": available,
        "unit": "%",
        "windows": windows,
        "wallets": wallets,
        "quotaSources": sources,
        "subscription": if plan.is_empty() { Value::Null } else { json!({ "planName": plan }) },
        "unlimited": unlimited_only,
        "raw": {
            "copilot_plan": plan,
            "quota_reset_date": raw.get("quota_reset_date").or_else(|| raw.get("quota_reset_date_utc")),
            "quota_snapshots": raw.get("quota_snapshots"),
            "limited_user_quotas": raw.get("limited_user_quotas"),
            "monthly_quotas": raw.get("monthly_quotas"),
        }
    });
    if unlimited_only {
        report["availableView"] = json!("不限量");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modern_quota_snapshots() {
        let raw = json!({
            "copilot_plan": "pro",
            "quota_reset_date": "2027-02-01T00:00:00Z",
            "quota_snapshots": {
                "premium_interactions": {
                    "entitlement": 300,
                    "percent_remaining": 85.0,
                    "quota_reset_date": "2027-02-01T00:00:00Z"
                },
                "completions": {
                    "entitlement": -1,
                    "usedRequests": 100,
                    "remainingPercentage": 100.0
                }
            }
        });
        let report = parse(&raw).expect("parse modern quota");
        assert_eq!(report["available"], json!(85.0));
        assert_eq!(report["subscription"]["planName"], json!("pro"));
        assert_eq!(report["windows"][0]["key"], json!("premium_interactions"));
        assert_eq!(report["windows"][0]["label"], json!("高级请求"));
        assert_eq!(report["windows"][1]["unlimited"], json!(true));
    }

    #[test]
    fn parses_legacy_monthly_quotas_and_rejects_unknown_payload() {
        let legacy = json!({
            "copilot_plan": "free",
            "monthly_quotas": { "chat": 50, "completions": 2000 },
            "limited_user_quotas": { "chat": 25, "completions": 1000 }
        });
        let report = parse(&legacy).expect("parse legacy quota");
        assert_eq!(report["available"], json!(50.0));
        assert!(parse(&json!({ "login": "octocat" })).is_err());
    }
}
