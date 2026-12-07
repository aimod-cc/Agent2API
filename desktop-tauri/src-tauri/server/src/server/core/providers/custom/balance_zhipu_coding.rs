//! 智谱 Coding 套餐（国内站 `open.bigmodel.cn` / 国际站 `api.z.ai`）
//! `/api/monitor/usage/quota/limit` 的响应解析与文档组装。
//!
//! 返回信封：
//! ```jsonc
//! {
//!   "code": 200,
//!   "success": true,
//!   "data": {
//!     "level": "pro",
//!     "limits": [
//!       { "type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 30, "nextResetTime": 1700000000000 },
//!       { "type": "TOKENS_LIMIT", "unit": 6, "number": 1, "percentage": 10, "nextResetTime": 1700500000000 },
//!       {
//!         "type": "TIME_LIMIT", "unit": 5, "number": 1,
//!         "usage": 100, "currentValue": 20, "remaining": 80, "percentage": 20,
//!         "nextResetTime": 1700000000000,
//!         "usageDetails": [{ "modelCode": "search-prime", "usage": 15 }]
//!       }
//!     ]
//!   }
//! }
//! ```
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：非测试代码零 unwrap / expect / panic。

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use super::balance_parse::{
    document, map_of, number_at, percent_text, reset_text, shorten, unix_to_ms, wallet,
};

struct ParsedLimit {
    key: String,
    label: String,
    window_code: String,
    is_token_window: bool,
    is_long_token_window: bool,
    show_count: bool,
    remaining_percent: Option<f64>,
    used_percent: Option<f64>,
    remaining: Option<f64>,
    total: Option<f64>,
    used: Option<f64>,
    resets_at_ms: Option<i64>,
    usage_details: Vec<(String, f64)>,
}

/// 解析智谱 / z.ai Coding 套餐 `/api/monitor/usage/quota/limit` 响应。
pub(super) fn parse_zhipu_coding(payload: &Value, invalid_credential: &str) -> Result<Value, String> {
    let body = map_of(payload).ok_or_else(|| "智谱套餐余量响应不是 JSON 对象".to_string())?;
    let code = number_at(body, "code");
    let success = body.get("success").and_then(Value::as_bool);
    let envelope_failed = matches!(code, Some(value) if (value - 200.0).abs() > f64::EPSILON)
        || success == Some(false);
    if envelope_failed {
        let message = body
            .get("msg")
            .or_else(|| body.get("message"))
            .and_then(Value::as_str)
            .map(|text| shorten(text, 120))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "未知错误".to_string());
        return Err(matches!(code, Some(401.0) | Some(1000.0) | Some(1001.0))
            .then(|| format!("{invalid_credential}：{message}"))
            .unwrap_or_else(|| {
                format!(
                    "智谱套餐余量接口返回错误（code={}）：{message}",
                    code.map(|value| value.to_string())
                        .unwrap_or_else(|| "?".to_string())
                )
            }));
    }

    let data = body
        .get("data")
        .and_then(map_of)
        .ok_or_else(|| "智谱套餐余量响应缺少 data 字段".to_string())?;
    let limits_raw = data
        .get("limits")
        .and_then(Value::as_array)
        .ok_or_else(|| "智谱套餐余量响应缺少 limits 字段".to_string())?;

    let subscription = plan_name_of(data.get("level").and_then(Value::as_str))
        .map(|plan_name| json!({ "planName": plan_name }))
        .unwrap_or(Value::Null);

    if limits_raw.is_empty() {
        let mut doc = document(None, "%", Vec::new(), payload);
        if let Some(object) = doc.as_object_mut() {
            object.insert("windows".to_string(), Value::Array(Vec::new()));
            object.insert("subscription".to_string(), subscription);
            object.insert("empty".to_string(), Value::Bool(true));
            object.insert(
                "emptyText".to_string(),
                Value::String("当前账号未查到 Coding 套餐余量".to_string()),
            );
        }
        return Ok(doc);
    }

    let mut seen_keys = HashSet::new();
    let mut parsed: Vec<ParsedLimit> = Vec::new();
    for (index, item) in limits_raw.iter().enumerate() {
        let Some(map) = map_of(item) else { continue };
        let mut entry = parse_limit_entry(map, index);
        if !seen_keys.insert(entry.key.clone()) {
            let unique = format!("{}_{}", entry.key, index + 1);
            seen_keys.insert(unique.clone());
            entry.key = unique;
        }
        parsed.push(entry);
    }

    if parsed.is_empty() {
        return Err("智谱套餐余量响应里没有可识别的限额窗口".to_string());
    }

    let exhausted_long_token = parsed.iter().any(|entry| {
        entry.is_long_token_window
            && (entry.used_percent.is_some_and(|used| used >= 100.0)
                || entry.remaining_percent.is_some_and(|rem| rem <= 0.0))
    });
    let primary = parsed
        .iter()
        .find(|entry| entry.is_token_window && entry.window_code == "5h")
        .or_else(|| parsed.iter().find(|entry| entry.is_token_window))
        .or_else(|| parsed.first());
    let available = if exhausted_long_token {
        Some(0.0)
    } else {
        primary.and_then(|entry| entry.remaining_percent)
    };

    let mut windows: Vec<Value> = Vec::new();
    let mut wallets: Vec<Value> = Vec::new();

    for entry in &parsed {
        let mut row = Map::new();
        row.insert("key".to_string(), Value::String(entry.key.clone()));
        row.insert("label".to_string(), Value::String(entry.label.clone()));
        row.insert("window".to_string(), Value::String(entry.window_code.clone()));

        if let Some(remaining_pct) = entry.remaining_percent {
            row.insert("remainingPercent".to_string(), json!(remaining_pct));
        }
        if let Some(used_pct) = entry.used_percent {
            row.insert("usedPercent".to_string(), json!(used_pct));
        }

        if entry.show_count {
            if let Some(remaining) = entry.remaining {
                row.insert("remaining".to_string(), json!(remaining));
                row.insert("unit".to_string(), Value::String("次".to_string()));
                if let Some(total) = entry.total {
                    row.insert("limit".to_string(), json!(total));
                    row.insert(
                        "view".to_string(),
                        Value::String(format!(
                            "剩余 {} / {} 次",
                            count_text(remaining),
                            count_text(total)
                        )),
                    );
                } else {
                    row.insert(
                        "view".to_string(),
                        Value::String(format!("剩余 {} 次", count_text(remaining))),
                    );
                }
            } else if let Some(remaining_pct) = entry.remaining_percent {
                row.insert(
                    "view".to_string(),
                    Value::String(format!("剩余 {}%", percent_text(remaining_pct))),
                );
            }
            if let Some(used) = entry.used {
                row.insert("used".to_string(), json!(used));
            }
        } else if let Some(remaining_pct) = entry.remaining_percent {
            row.insert(
                "view".to_string(),
                Value::String(format!("剩余 {}%", percent_text(remaining_pct))),
            );
        }

        if let Some(resets_at) = entry.resets_at_ms {
            row.insert("resetsAt".to_string(), Value::from(resets_at));
        }
        windows.push(Value::Object(row));

        if let Some(mut wallet_row) = build_wallet_row(entry) {
            if let Some(resets_at) = entry.resets_at_ms {
                if let Some(object) = wallet_row.as_object_mut() {
                    object.insert("resetsAt".to_string(), Value::from(resets_at));
                }
            }
            wallets.push(wallet_row);
        }

        for (model_code, usage) in &entry.usage_details {
            if *usage <= 0.0 {
                continue;
            }
            wallets.push(json!({
                "type": format!("mcp_detail:{model_code}"),
                "displayName": format!("MCP · {model_code}"),
                "balance": usage,
                "unit": "次",
                "snapshot": true,
                "balanceView": format!("已用 {} 次", count_text(*usage)),
            }));
        }
    }

    let mut doc = document(available, "%", wallets, payload);
    if let Some(object) = doc.as_object_mut() {
        object.insert("windows".to_string(), Value::Array(windows));
        object.insert("subscription".to_string(), subscription);
    }
    Ok(doc)
}

fn build_wallet_row(entry: &ParsedLimit) -> Option<Value> {
    let mut parts: Vec<String> = Vec::new();
    let (balance, unit) = if entry.show_count && entry.remaining.is_some() {
        let remaining = entry.remaining?;
        if let Some(total) = entry.total {
            parts.push(format!("剩 {} / {} 次", count_text(remaining), count_text(total)));
        } else {
            parts.push(format!("剩 {} 次", count_text(remaining)));
        }
        if let Some(remaining_pct) = entry.remaining_percent {
            parts.push(format!("剩 {}%", percent_text(remaining_pct)));
        }
        (remaining, "次")
    } else {
        let remaining_pct = entry.remaining_percent?;
        parts.push(format!("剩 {}%", percent_text(remaining_pct)));
        if let Some(used_pct) = entry.used_percent {
            parts.push(format!("已用 {}%", percent_text(used_pct)));
        }
        (remaining_pct, "%")
    };
    if let Some(text) = reset_text(entry.resets_at_ms) {
        parts.push(format!("{text} 重置"));
    }
    let mut row = wallet(&entry.key, &entry.label, Some(balance), unit)?;
    if let Some(object) = row.as_object_mut() {
        object.insert("balanceView".to_string(), Value::String(parts.join(" · ")));
    }
    Some(row)
}

fn parse_limit_entry(map: &Map<String, Value>, index: usize) -> ParsedLimit {
    let limit_type = map
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let unit_code = number_at(map, "unit").map(|value| value.round() as i64);
    let number = number_at(map, "number")
        .map(|value| value.round() as i64)
        .filter(|value| *value > 0);
    let total = number_at(map, "usage").filter(|value| *value >= 0.0);
    let used = number_at(map, "currentValue").filter(|value| *value >= 0.0);
    let remaining = number_at(map, "remaining")
        .filter(|value| *value >= 0.0)
        .or_else(|| match (total, used) {
            (Some(total), Some(used)) => Some((total - used).max(0.0)),
            _ => None,
        });
    let used_percent = number_at(map, "percentage")
        .map(|value| value.clamp(0.0, 100.0))
        .or_else(|| match (used, total) {
            (Some(used), Some(total)) if total > 0.0 => Some((used / total * 100.0).clamp(0.0, 100.0)),
            _ => match (remaining, total) {
                (Some(remaining), Some(total)) if total > 0.0 => {
                    Some(((total - remaining) / total * 100.0).clamp(0.0, 100.0))
                }
                _ => None,
            },
        });
    let remaining_percent = used_percent.map(|used| (100.0 - used).clamp(0.0, 100.0));
    let resets_at_ms = unix_to_ms(map.get("nextResetTime"));

    let (key, label, window_code, is_token_window, is_long_token_window, show_count) =
        classify_limit(&limit_type, unit_code, number, index);

    let usage_details = map
        .get("usageDetails")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let detail = map_of(item)?;
                    let model_code = detail
                        .get("modelCode")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())?;
                    let usage = number_at(detail, "usage").filter(|value| *value >= 0.0)?;
                    Some((model_code.to_string(), usage))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    ParsedLimit {
        key,
        label,
        window_code,
        is_token_window,
        is_long_token_window,
        show_count,
        remaining_percent,
        used_percent,
        remaining,
        total,
        used,
        resets_at_ms,
        usage_details,
    }
}

fn classify_limit(
    limit_type: &str,
    unit_code: Option<i64>,
    number: Option<i64>,
    index: usize,
) -> (String, String, String, bool, bool, bool) {
    match limit_type {
        "TOKENS_LIMIT" | "CREDIT_LIMIT" => match unit_code {
            Some(3) => {
                let hours = number.unwrap_or(5);
                let code = format!("{hours}h");
                (
                    format!("tokens_{hours}h"),
                    format!("{hours} 小时 Token"),
                    code,
                    true,
                    false,
                    false,
                )
            }
            Some(6) => {
                let weeks = number.unwrap_or(1);
                let label = if weeks == 1 {
                    "每周 Token".to_string()
                } else {
                    format!("{weeks} 周 Token")
                };
                let key = if weeks == 1 {
                    "tokens_weekly".to_string()
                } else {
                    format!("tokens_{weeks}w")
                };
                (key, label, "weekly".to_string(), true, true, false)
            }
            Some(5) => {
                let months = number.unwrap_or(1);
                let label = if months == 1 {
                    "每月 Token".to_string()
                } else {
                    format!("{months} 月 Token")
                };
                let key = if months == 1 {
                    "tokens_monthly".to_string()
                } else {
                    format!("tokens_{months}m")
                };
                (key, label, "monthly".to_string(), true, true, false)
            }
            Some(4) => {
                let days = number.unwrap_or(1);
                let label = if days == 1 {
                    "每日 Token".to_string()
                } else {
                    format!("{days} 天 Token")
                };
                let key = if days == 1 {
                    "tokens_daily".to_string()
                } else {
                    format!("tokens_{days}d")
                };
                let code = if days == 1 {
                    "daily".to_string()
                } else {
                    format!("{days}d")
                };
                (key, label, code, true, false, false)
            }
            _ => (
                format!("tokens_{}", index + 1),
                "套餐 Token".to_string(),
                "tokens".to_string(),
                true,
                false,
                false,
            ),
        },
        "TIME_LIMIT" => match unit_code {
            Some(5) => (
                "mcp_monthly".to_string(),
                "每月 MCP 工具".to_string(),
                "mcp_monthly".to_string(),
                false,
                false,
                true,
            ),
            Some(6) => (
                "mcp_weekly".to_string(),
                "每周 MCP 工具".to_string(),
                "mcp_weekly".to_string(),
                false,
                false,
                true,
            ),
            Some(4) => (
                "mcp_daily".to_string(),
                "每日 MCP 工具".to_string(),
                "mcp_daily".to_string(),
                false,
                false,
                true,
            ),
            Some(3) => {
                let hours = number.unwrap_or(5);
                (
                    format!("mcp_{hours}h"),
                    format!("{hours} 小时 MCP 工具"),
                    format!("mcp_{hours}h"),
                    false,
                    false,
                    true,
                )
            }
            _ => (
                format!("mcp_{}", index + 1),
                "MCP 工具".to_string(),
                "mcp".to_string(),
                false,
                false,
                true,
            ),
        },
        other => {
            let label = if other.is_empty() {
                "套餐限额".to_string()
            } else {
                other.to_string()
            };
            (
                format!("limit_{}", index + 1),
                label,
                "limit".to_string(),
                false,
                false,
                false,
            )
        }
    }
}

fn plan_name_of(level: Option<&str>) -> Option<String> {
    let raw = level?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let label = match lower.as_str() {
        "lite" => "Coding Lite".to_string(),
        "pro" => "Coding Pro".to_string(),
        "max" => "Coding Max".to_string(),
        "team" => "Coding Team".to_string(),
        _ if lower.contains("coding") => raw.to_string(),
        _ => format!("Coding {raw}"),
    };
    Some(label)
}

fn count_text(value: f64) -> String {
    if value.fract().abs() < 1e-6 {
        format!("{:.0}", value.round())
    } else {
        format!("{value:.1}").trim_end_matches(".0").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tokens_and_mcp_windows_with_plan_and_details() {
        let payload = json!({
            "code": 200,
            "success": true,
            "data": {
                "level": "pro",
                "limits": [
                    {
                        "type": "TOKENS_LIMIT",
                        "unit": 3,
                        "number": 5,
                        "percentage": 30,
                        "nextResetTime": 1700000000000_i64
                    },
                    {
                        "type": "TIME_LIMIT",
                        "unit": 5,
                        "number": 1,
                        "usage": 100,
                        "currentValue": 20,
                        "remaining": 80,
                        "percentage": 20,
                        "nextResetTime": 1700500000000_i64,
                        "usageDetails": [
                            { "modelCode": "search-prime", "usage": 15 },
                            { "modelCode": "web-reader", "usage": 5 },
                            { "modelCode": "zread", "usage": 0 }
                        ]
                    }
                ]
            }
        });

        let report = parse_zhipu_coding(&payload, "无效").expect("should parse");
        assert_eq!(report["available"], json!(70.0));
        assert_eq!(report["unit"], json!("%"));
        assert_eq!(report["subscription"]["planName"], json!("Coding Pro"));

        let windows = report["windows"].as_array().expect("windows");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0]["key"], json!("tokens_5h"));
        assert_eq!(windows[0]["window"], json!("5h"));
        assert_eq!(windows[0]["label"], json!("5 小时 Token"));
        assert_eq!(windows[0]["remainingPercent"], json!(70.0));
        assert_eq!(windows[0]["usedPercent"], json!(30.0));
        assert_eq!(windows[0]["resetsAt"], json!(1700000000000_i64));
        assert!(windows[0].get("remaining").is_none());

        assert_eq!(windows[1]["key"], json!("mcp_monthly"));
        assert_eq!(windows[1]["window"], json!("mcp_monthly"));
        assert_eq!(windows[1]["label"], json!("每月 MCP 工具"));
        assert_eq!(windows[1]["remainingPercent"], json!(80.0));
        assert_eq!(windows[1]["remaining"], json!(80.0));
        assert_eq!(windows[1]["limit"], json!(100.0));
        assert_eq!(windows[1]["used"], json!(20.0));
        assert_eq!(windows[1]["unit"], json!("次"));
        assert_eq!(windows[1]["view"], json!("剩余 80 / 100 次"));

        let wallets = report["wallets"].as_array().expect("wallets");
        assert!(wallets.iter().any(|row| row["type"] == "mcp_detail:search-prime" && row["snapshot"] == true));
        assert!(wallets.iter().any(|row| row["type"] == "mcp_detail:web-reader" && row["snapshot"] == true));
        assert!(!wallets.iter().any(|row| row["type"] == "mcp_detail:zread"));
    }

    #[test]
    fn exhausted_weekly_token_window_zeroes_available_but_mcp_exhaustion_does_not() {
        let weekly_exhausted = json!({
            "code": 200,
            "success": true,
            "data": {
                "limits": [
                    { "type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 20, "nextResetTime": 1700000000000_i64 },
                    { "type": "TOKENS_LIMIT", "unit": 6, "number": 1, "percentage": 100, "nextResetTime": 1700500000000_i64 }
                ]
            }
        });
        let report = parse_zhipu_coding(&weekly_exhausted, "无效").expect("should parse");
        assert_eq!(report["available"], json!(0.0));

        let mcp_exhausted = json!({
            "code": 200,
            "success": true,
            "data": {
                "limits": [
                    { "type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 20 },
                    { "type": "TIME_LIMIT", "unit": 5, "number": 1, "usage": 100, "currentValue": 100, "remaining": 0, "percentage": 100 }
                ]
            }
        });
        let report = parse_zhipu_coding(&mcp_exhausted, "无效").expect("should parse");
        assert_eq!(report["available"], json!(80.0));
    }

    #[test]
    fn handles_empty_limits_and_auth_error() {
        let empty = json!({ "code": 200, "success": true, "data": { "limits": [] } });
        let report = parse_zhipu_coding(&empty, "无效").expect("empty should succeed");
        assert_eq!(report["empty"], json!(true));
        assert!(report["available"].is_null());

        let auth_err = json!({ "code": 1001, "msg": "Authorization invalid", "success": false });
        let err = parse_zhipu_coding(&auth_err, "智谱 API Key 无效").unwrap_err();
        assert!(err.contains("智谱 API Key 无效"));
    }
}
