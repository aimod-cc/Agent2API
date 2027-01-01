use serde_json::{json, Value};

use super::{balance::Scheme, balance_parse::{number_of, unix_to_ms}};

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(super) fn sources(provider: &str, scheme: Scheme, report: &Value) -> Vec<Value> {
    let mut sources = Vec::new();
    match scheme {
        Scheme::Opencode => {
            for window in report.get("windows").and_then(Value::as_array).into_iter().flatten() {
                sources.push(json!({ "id": format!("window:{}", text(window, "key")),
                    "provider": provider, "label": text(window, "label"), "unit": "%",
                    "remainingPercent": number_of(window.get("remainingPercent")),
                    "resetsAt": window.get("resetsAt").and_then(Value::as_i64).unwrap_or(0) }));
            }
        }
        Scheme::Sensenova => {
            let plan = report.pointer("/raw/plan").and_then(Value::as_str).unwrap_or("");
            for pool in report.pointer("/raw/pools").and_then(Value::as_array).into_iter().flatten() {
                let id = if text(pool, "id").is_empty() { text(pool, "pool_type") } else { text(pool, "id") };
                if id.is_empty() { continue; }
                let name = text(pool, "name");
                let models = pool.get("model_ids").and_then(Value::as_array).cloned().unwrap_or_default();
                for (key, label) in [("window_5h", "5 小时"), ("window_7d", "7 天")] {
                    let Some(window) = pool.get(key).filter(|value| value.is_object()) else { continue };
                    let remaining = number_of(window.get("remaining"));
                    let total = number_of(window.get("limit"));
                    let used = number_of(window.get("used"));
                    sources.push(json!({ "id": format!("pool:{id}:{key}"), "provider": provider,
                        "label": format!("{name} · {label}"), "planId": plan, "planName": plan,
                        "models": models, "unit": "积分", "remaining": remaining, "total": total,
                        "used": used, "resetsAt": unix_to_ms(window.get("reset_at")).unwrap_or(0) }));
                }
                if let Some(remaining) = number_of(pool.get("grant_balance")) {
                    sources.push(json!({ "id": format!("pool:{id}:grant"), "provider": provider,
                        "label": format!("{name} · 活动返赠"), "models": models,
                        "planId": plan, "planName": plan, "unit": "积分", "remaining": remaining }));
                }
            }
        }
        Scheme::NewApi => {
            if let Some(sub) = report.get("subscriptionQuota").filter(|value| value.is_object()) {
                let unit = text(report, "unit");
                let plan_name = report
                    .pointer("/subscription/planName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("订阅额度");
                sources.push(json!({
                    "id": "subscription",
                    "provider": provider,
                    "label": plan_name,
                    "planName": plan_name,
                    "unit": unit,
                    "remaining": number_of(sub.get("remaining")),
                    "total": number_of(sub.get("total")),
                    "used": number_of(sub.get("used")),
                    "unlimited": sub.get("unlimited").and_then(Value::as_bool).unwrap_or(false),
                    "resetsAt": sub.get("nextResetAt").and_then(Value::as_i64).unwrap_or(0),
                }));
                if let Some(wallet_row) = report
                    .get("wallets")
                    .and_then(Value::as_array)
                    .and_then(|rows| rows.iter().find(|row| text(row, "type") == "wallet"))
                {
                    sources.push(json!({
                        "id": "wallet",
                        "provider": provider,
                        "label": "钱包余额",
                        "unit": unit,
                        "remaining": number_of(wallet_row.get("balance")),
                    }));
                }
            }
        }
        Scheme::ZhipuCoding | Scheme::ZhipuZaiCoding | Scheme::KimiCode => {
            let plan_name = report
                .pointer("/subscription/planName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty());
            for window in report.get("windows").and_then(Value::as_array).into_iter().flatten() {
                let key = text(window, "key");
                if key.is_empty() {
                    continue;
                }
                let unit = {
                    let raw = text(window, "unit").trim();
                    if raw.is_empty() { "%" } else { raw }
                };
                let mut source = json!({
                    "id": format!("window:{key}"),
                    "provider": provider,
                    "label": text(window, "label"),
                    "unit": unit,
                    "remainingPercent": number_of(window.get("remainingPercent")),
                    "resetsAt": window.get("resetsAt").and_then(Value::as_i64).unwrap_or(0),
                });
                if let Some(object) = source.as_object_mut() {
                    if let Some(plan) = plan_name {
                        object.insert("planName".to_string(), Value::String(plan.to_string()));
                    }
                    if let Some(remaining) = number_of(window.get("remaining")) {
                        object.insert("remaining".to_string(), json!(remaining));
                    }
                    if let Some(total) = number_of(window.get("limit")) {
                        object.insert("total".to_string(), json!(total));
                    }
                    if let Some(used) = number_of(window.get("used")) {
                        object.insert("used".to_string(), json!(used));
                    }
                }
                sources.push(source);
            }
        }
        Scheme::Openrouter => {
            let unit = {
                let raw = text(report, "unit").trim();
                if raw.is_empty() { "USD" } else { raw }
            };
            if let Some(credits) = report.get("creditsQuota").filter(|value| value.is_object()) {
                sources.push(json!({
                    "id": "credits",
                    "provider": provider,
                    "label": "账户余额",
                    "unit": unit,
                    "remaining": number_of(credits.get("remaining")),
                    "total": number_of(credits.get("total")),
                    "used": number_of(credits.get("used")),
                }));
            }
            if let Some(key_quota) = report.get("keyQuota").filter(|value| value.is_object()) {
                sources.push(json!({
                    "id": "key_limit",
                    "provider": provider,
                    "label": "密钥限额",
                    "unit": unit,
                    "remaining": number_of(key_quota.get("remaining")),
                    "total": number_of(key_quota.get("total")),
                    "used": number_of(key_quota.get("used")),
                }));
            }
        }
        _ => {}
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::limiter::{counter, evaluate, sources as limiter_sources};
    use crate::server::core::providers::custom::balance_zhipu_coding::parse_zhipu_coding;

    #[test]
    fn zhipu_coding_quota_sources_drive_limiter_skip() {
        let payload = json!({
            "code": 200,
            "success": true,
            "data": {
                "level": "max",
                "limits": [
                    {
                        "type": "TOKENS_LIMIT",
                        "unit": 3,
                        "number": 5,
                        "percentage": 92,
                        "nextResetTime": 1_800_000_000_000_i64
                    },
                    {
                        "type": "TIME_LIMIT",
                        "unit": 5,
                        "number": 1,
                        "usage": 100,
                        "currentValue": 25,
                        "remaining": 75,
                        "percentage": 25,
                        "nextResetTime": 1_800_500_000_000_i64
                    }
                ]
            }
        });
        let mut report = parse_zhipu_coding(&payload, "invalid").expect("parse");
        let list = sources("custom-glm-cn", Scheme::ZhipuCoding, &report);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["id"], json!("window:tokens_5h"));
        assert_eq!(list[0]["unit"], json!("%"));
        assert_eq!(list[0]["remainingPercent"], json!(8.0));
        assert_eq!(list[0]["planName"], json!("Coding Max"));
        assert_eq!(list[1]["id"], json!("window:mcp_monthly"));
        assert_eq!(list[1]["unit"], json!("次"));
        assert_eq!(list[1]["remaining"], json!(75.0));
        assert_eq!(list[1]["total"], json!(100.0));
        assert_eq!(list[1]["remainingPercent"], json!(75.0));

        report["quotaSources"] = Value::Array(list);
        let mut facts = limiter_sources::Facts::new();
        facts.insert("acct-1".to_string(), limiter_sources::parse(&report));
        let counts = counter::Facts::new();

        // 默认低余额规则（< 1）：8% 余量不跳过
        let default_account = json!({ "id": "acct-1", "provider": "custom-glm-cn" });
        assert!(!evaluate::blocked(&default_account, "glm-4.7", &facts, &counts, 1_750_000_000_000));

        // 限制器配置「5 小时 Token 剩余比例 <= 10% 时跳过」：8% 应提前跳过
        let custom_limiter_account = json!({
            "id": "acct-1",
            "provider": "custom-glm-cn",
            "limiterGroups": [{
                "enabled": true,
                "action": "skip",
                "target": "account",
                "conditions": [{
                    "join": "or",
                    "sourceId": "window:tokens_5h",
                    "models": [],
                    "metric": "remaining_percent",
                    "comparison": "lte",
                    "threshold": 10.0
                }]
            }]
        });
        assert!(evaluate::blocked(&custom_limiter_account, "glm-4.7", &facts, &counts, 1_750_000_000_000));
    }

    #[test]
    fn kimi_code_quota_sources_expose_percentage_windows() {
        use crate::server::core::providers::custom::balance_kimi_code::parse_kimi_usage;
        let payload = json!({
            "usages": {
                "limit_5h": { "used_ratio": 0.94, "reset_time": 1_800_000_000_i64 },
                "limit_month_total": { "used_ratio": 0.645, "reset_time": 1_800_500_000_i64 }
            }
        });
        let report = parse_kimi_usage(&payload, "invalid").expect("parse");
        let list = sources("custom-kimi", Scheme::KimiCode, &report);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["id"], json!("window:tokens_5h"));
        assert_eq!(list[0]["label"], json!("5 小时窗口"));
        assert_eq!(list[0]["unit"], json!("%"));
        assert_eq!(list[0]["remainingPercent"], json!(6.0));
        assert_eq!(list[0]["resetsAt"], json!(1_800_000_000_000_i64));
        assert_eq!(list[1]["id"], json!("window:tokens_monthly"));
        assert_eq!(list[1]["remainingPercent"], json!(35.5));
    }
}
