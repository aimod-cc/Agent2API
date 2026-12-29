//! OpenRouter 余额与密钥额度（`/api/v1/credits` + `/api/v1/key`）响应解析。
//!
//! ── 上游口径 ────────────────────────────────────────────────
//! - `GET {base}/credits`：`{ "data": { "total_credits": 50, "total_usage": 0.3755, ... } }`
//!   返回账户级充值与消耗（单位美元），剩余 = `total_credits - total_usage`。
//! - `GET {base}/key`：`{ "data": { "limit": ..., "limit_remaining": ..., "usage": ..., ... } }`
//!   返回当前 API Key 自身的限额与消耗。组织普通成员或受限工作区 Key 访问 `/credits`
//!   可能返回 HTTP 403，此时可回退展示 `/key` 的单密钥剩余限额（若未设限额则保留
//!   `available: null`，不伪造余额为 0）。

use serde_json::{json, Map, Value};

use super::balance_parse::{document, map_of, number_at, wallet};

fn normalize_zero(value: f64) -> f64 {
    if value.abs() < 1e-12 { 0.0 } else { value }
}

fn unwrap_data(payload: &Value) -> Option<&Map<String, Value>> {
    let root = map_of(payload)?;
    root.get("data").and_then(map_of).or(Some(root))
}

struct CreditsRead {
    remaining: f64,
    total: f64,
    used: f64,
    grant_remaining: Option<f64>,
}

struct KeyRead {
    remaining: Option<f64>,
    limit: Option<f64>,
    usage: Option<f64>,
}

fn read_credits(payload: &Value) -> Option<CreditsRead> {
    let data = unwrap_data(payload)?;
    let total = number_at(data, "total_credits")?;
    let used = number_at(data, "total_usage")?;
    let remaining = normalize_zero(total - used);
    let grant_remaining = match (number_at(data, "grant_credits"), number_at(data, "grant_usage")) {
        (Some(grant_total), Some(grant_used)) if grant_total > 0.0 => {
            Some(normalize_zero(grant_total - grant_used))
        }
        _ => None,
    };
    Some(CreditsRead { remaining, total, used, grant_remaining })
}

fn read_key(payload: &Value) -> Option<KeyRead> {
    let data = unwrap_data(payload)?;
    let limit = number_at(data, "limit");
    let usage = number_at(data, "usage");
    let remaining = number_at(data, "limit_remaining").or_else(|| match (limit, usage) {
        (Some(limit), Some(usage)) => Some(normalize_zero(limit - usage)),
        _ => None,
    });
    if remaining.is_none() && limit.is_none() && usage.is_none() {
        return None;
    }
    Some(KeyRead { remaining, limit, usage })
}

pub(super) fn parse_openrouter(
    credits_payload: Option<&Value>,
    key_payload: Option<&Value>,
) -> Option<Value> {
    let credits = credits_payload.and_then(read_credits);
    let key = key_payload.and_then(read_key);
    if credits.is_none() && key.is_none() {
        return None;
    }

    let unit = "USD";
    let mut wallets: Vec<Value> = Vec::new();
    let available = if let Some(credits) = &credits {
        if let Some(row) = wallet("remaining", "剩余余额", Some(credits.remaining), unit) {
            wallets.push(row);
        }
        if let Some(row) = wallet("used", "已用额度", Some(credits.used), unit) {
            wallets.push(row);
        }
        if let Some(row) = wallet("total", "总额度", Some(credits.total), unit) {
            wallets.push(row);
        }
        if let Some(row) = wallet("grant_remaining", "赠送余额", credits.grant_remaining, unit) {
            wallets.push(row);
        }
        if let Some(key) = &key {
            if key.limit.is_some() || key.remaining.is_some() {
                if let Some(row) = wallet("key_remaining", "密钥剩余限额", key.remaining, unit) {
                    wallets.push(row);
                }
                if let Some(row) = wallet("key_limit", "密钥总额度", key.limit, unit) {
                    wallets.push(row);
                }
                if let Some(row) = wallet("key_usage", "密钥已用", key.usage, unit) {
                    wallets.push(row);
                }
            }
        }
        Some(credits.remaining)
    } else if let Some(key) = &key {
        if let Some(row) = wallet("key_remaining", "密钥剩余限额", key.remaining, unit) {
            wallets.push(row);
        }
        if let Some(row) = wallet("key_usage", "密钥已用", key.usage, unit) {
            wallets.push(row);
        }
        if let Some(row) = wallet("key_limit", "密钥总额度", key.limit, unit) {
            wallets.push(row);
        }
        key.remaining
    } else {
        None
    };

    let raw = match (credits_payload, key_payload) {
        (Some(credits), Some(key)) => json!({ "credits": credits, "key": key }),
        (Some(credits), None) => credits.clone(),
        (None, Some(key)) => key.clone(),
        (None, None) => Value::Null,
    };

    let mut doc = document(available, unit, wallets, &raw);
    if let Some(object) = doc.as_object_mut() {
        if let Some(credits) = &credits {
            object.insert(
                "creditsQuota".to_string(),
                json!({
                    "remaining": credits.remaining,
                    "total": credits.total,
                    "used": credits.used,
                }),
            );
        }
        if let Some(key) = &key {
            if key.remaining.is_some() || key.limit.is_some() {
                object.insert(
                    "keyQuota".to_string(),
                    json!({
                        "remaining": key.remaining,
                        "total": key.limit,
                        "used": key.usage,
                    }),
                );
            }
        }
    }
    Some(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openrouter_credits_response() {
        let credits = json!({
            "data": {
                "total_credits": 50,
                "total_usage": 0.375584773
            }
        });
        let report = parse_openrouter(Some(&credits), None).expect("parse credits");
        let available = report["available"].as_f64().expect("available");
        assert!((available - 49.624415227).abs() < 1e-9);
        assert_eq!(report["unit"], json!("USD"));
        assert_eq!(report["wallets"].as_array().map(Vec::len), Some(3));
        assert_eq!(report["creditsQuota"]["total"], json!(50.0));
    }

    #[test]
    fn appends_key_limit_and_supports_key_fallback() {
        let credits = json!({ "data": { "total_credits": 50.0, "total_usage": 10.0 } });
        let key = json!({ "data": { "limit": 15.0, "limit_remaining": 3.5, "usage": 11.5 } });

        let combined = parse_openrouter(Some(&credits), Some(&key)).expect("combined");
        assert_eq!(combined["available"], json!(40.0));
        assert_eq!(combined["keyQuota"]["remaining"], json!(3.5));
        assert_eq!(combined["wallets"].as_array().map(Vec::len), Some(6));

        let fallback = parse_openrouter(None, Some(&key)).expect("fallback");
        assert_eq!(fallback["available"], json!(3.5));
        assert_eq!(fallback["unit"], json!("USD"));
        assert_eq!(fallback["keyQuota"]["total"], json!(15.0));

        let unlimited_key = json!({ "data": { "limit": null, "limit_remaining": null, "usage": 2.4 } });
        let no_limit = parse_openrouter(None, Some(&unlimited_key)).expect("usage only");
        assert!(no_limit["available"].is_null());
        assert_eq!(no_limit["wallets"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn rejects_empty_or_unrecognized_payload() {
        assert!(parse_openrouter(Some(&json!({"data": {}})), None).is_none());
        assert!(parse_openrouter(None, Some(&json!({"data": {}}))).is_none());
    }
}
