//! Kimi Code 订阅（`api.kimi.com/coding`）用量接口
//! `GET /coding/v1/usages` 的响应解析与文档组装。
//!
//! 官方无公开文档 —— 端点与响应结构出自 Kimi 官方开源 CLI
//! （MoonshotAI/kimi-code）的 /usage 实现，2026-12-25 经国内站订阅 Key 实测可查：
//!
//! ```jsonc
//! {
//!   "usages": {
//!     "limit_5h":          { "used_ratio": 0.06,  "reset_time": … },
//!     "limit_month_total": { "used_ratio": 0.645, "reset_time": … }
//!   },
//!   "limits": [ … ]   // 内部滚动计数（limit/used/remaining），与官方百分比对不上，不展示
//! }
//! ```
//!
//! 官方只回百分比（`used_ratio` 0~1 + `reset_time`），没有绝对额度 —— 读数只出
//! 百分比窗口，绝不折算或臆造绝对数；解析不出任何窗口就报错，不拿零冒充。
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：非测试代码零 unwrap / expect / panic。

use serde_json::{json, Map, Value};

use super::balance_parse::{
    document, map_of, number_at, percent_text, reset_text, shorten, unix_to_ms, wallet,
};

/// (usages 字段, 窗口 key, 展示名, window 代码)
const WINDOWS: [(&str, &str, &str, &str); 2] = [
    ("limit_5h", "tokens_5h", "5 小时窗口", "5h"),
    ("limit_month_total", "tokens_monthly", "月度窗口", "monthly"),
];

/// 重置时刻：秒/毫秒时间戳或 RFC3339 文本 → Unix 毫秒；非法给 None
fn reset_ms(value: Option<&Value>) -> Option<i64> {
    if let Some(raw) = value.and_then(Value::as_str) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed.parse::<f64>().is_err() {
            return chrono::DateTime::parse_from_rfc3339(trimmed)
                .ok()
                .map(|at| at.timestamp_millis())
                .filter(|ms| *ms > 0);
        }
    }
    unix_to_ms(value)
}

/// 从响应里取业务错误文案（Anthropic 兼容形状优先，逐层回落）
fn error_text(body: &Map<String, Value>) -> Option<String> {
    let error = body.get("error");
    error
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .or_else(|| body.get("message").and_then(Value::as_str))
        .or_else(|| error.and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| shorten(text, 120))
}

/// 业务错误是不是鉴权一族（这些才归「凭证无效」文案，别的错误不冒充）
fn auth_error(body: &Map<String, Value>) -> bool {
    let kind = body
        .get("error")
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        kind.as_str(),
        "authentication_error" | "invalid_api_key" | "permission_error"
    )
}

/// 单个百分比窗口
struct ParsedWindow {
    key: &'static str,
    label: &'static str,
    window: &'static str,
    remaining_percent: f64,
    used_percent: f64,
    resets_at_ms: Option<i64>,
}

/// 百分比保留 2 位小数，避免浮点尾数（如 (1-0.06)*100 = 93.9999…）进 JSON
fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// 限制器消费的 wallet 明细（与 zhipu_coding 的 `build_wallet_row` 同口径）
fn wallet_row(window: &ParsedWindow) -> Option<Value> {
    let mut parts = vec![
        format!("剩 {}%", percent_text(window.remaining_percent)),
        format!("已用 {}%", percent_text(window.used_percent)),
    ];
    if let Some(text) = reset_text(window.resets_at_ms) {
        parts.push(format!("{text} 重置"));
    }
    let mut row = wallet(
        window.key,
        window.label,
        Some(window.remaining_percent),
        "%",
    )?;
    if let Some(object) = row.as_object_mut() {
        object.insert("balanceView".to_string(), Value::String(parts.join(" · ")));
        if let Some(at) = window.resets_at_ms {
            object.insert("resetsAt".to_string(), Value::from(at));
        }
    }
    Some(row)
}

/// 解析 Kimi Code 用量响应（`GET /coding/v1/usages`）。
pub(super) fn parse_kimi_usage(payload: &Value, invalid_credential: &str) -> Result<Value, String> {
    let body = map_of(payload).ok_or_else(|| "Kimi Code 用量响应不是 JSON 对象".to_string())?;
    let Some(usages) = body.get("usages").and_then(map_of) else {
        if let Some(text) = error_text(body) {
            return Err(if auth_error(body) {
                format!("{invalid_credential}：{text}")
            } else {
                format!("Kimi Code 用量接口返回错误：{text}")
            });
        }
        return Err("Kimi Code 用量响应缺少 usages 字段".to_string());
    };
    let mut parsed: Vec<ParsedWindow> = Vec::new();
    for (field, key, label, window_code) in WINDOWS {
        let Some(entry) = usages.get(field).and_then(map_of) else {
            continue;
        };
        let Some(ratio) = number_at(entry, "used_ratio").filter(|value| (0.0..=1.0).contains(value))
        else {
            continue;
        };
        let used_percent = round2(ratio * 100.0);
        let remaining_percent = round2((1.0 - ratio) * 100.0);
        parsed.push(ParsedWindow {
            key,
            label,
            window: window_code,
            remaining_percent,
            used_percent,
            resets_at_ms: reset_ms(entry.get("reset_time")),
        });
    }
    if parsed.is_empty() {
        return Err("Kimi Code 用量响应解析不出任何窗口（结构可能已变）".to_string());
    }
    // 主读数取第一个有效窗口（5 小时档优先；缺了才轮到月度档）
    let available = parsed.first().map(|window| window.remaining_percent);
    let mut windows = Vec::new();
    let mut wallets = Vec::new();
    for window in &parsed {
        let mut row = Map::new();
        row.insert("key".to_string(), Value::String(window.key.to_string()));
        row.insert("label".to_string(), Value::String(window.label.to_string()));
        row.insert(
            "window".to_string(),
            Value::String(window.window.to_string()),
        );
        row.insert(
            "remainingPercent".to_string(),
            json!(window.remaining_percent),
        );
        row.insert("usedPercent".to_string(), json!(window.used_percent));
        row.insert(
            "view".to_string(),
            Value::String(format!(
                "剩余 {}%",
                percent_text(window.remaining_percent)
            )),
        );
        if let Some(at) = window.resets_at_ms {
            row.insert("resetsAt".to_string(), Value::from(at));
        }
        windows.push(Value::Object(row));
        if let Some(wallet_row) = wallet_row(window) {
            wallets.push(wallet_row);
        }
    }
    let mut doc = document(available, "%", wallets, payload);
    if let Some(object) = doc.as_object_mut() {
        object.insert("windows".to_string(), Value::Array(windows));
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_five_hour_and_monthly_percentage_windows() {
        let payload = json!({
            "usages": {
                "limit_5h": { "used_ratio": 0.06, "reset_time": 1798799280_i64 },
                "limit_month_total": { "used_ratio": 0.645, "reset_time": "2027-01-01T12:00:00Z" }
            },
            "limits": [{ "detail": { "limit": 100, "used": 10, "remaining": 90 } }]
        });
        let report = parse_kimi_usage(&payload, "无效").expect("should parse");
        assert_eq!(report["available"], json!(94.0));
        assert_eq!(report["unit"], json!("%"));
        let windows = report["windows"].as_array().expect("windows");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0]["key"], json!("tokens_5h"));
        assert_eq!(windows[0]["window"], json!("5h"));
        assert_eq!(windows[0]["label"], json!("5 小时窗口"));
        assert_eq!(windows[0]["remainingPercent"], json!(94.0));
        assert_eq!(windows[0]["usedPercent"], json!(6.0));
        assert_eq!(windows[0]["resetsAt"], json!(1798799280000_i64));
        assert_eq!(windows[0]["view"], json!("剩余 94%"));
        assert_eq!(windows[1]["key"], json!("tokens_monthly"));
        assert_eq!(windows[1]["window"], json!("monthly"));
        assert_eq!(windows[1]["remainingPercent"], json!(35.5));
        assert_eq!(windows[1]["usedPercent"], json!(64.5));
        // ISO 文本 reset_time 也认
        assert_eq!(windows[1]["resetsAt"], json!(1798804800000_i64));
        // 只有百分比，绝不出绝对额度字段
        assert!(windows[0].get("remaining").is_none());
        assert!(windows[0].get("limit").is_none());
        // wallet 明细供限制器消费
        let wallets = report["wallets"].as_array().expect("wallets");
        assert_eq!(wallets.len(), 2);
        assert_eq!(wallets[0]["type"], json!("tokens_5h"));
        assert_eq!(wallets[0]["balance"], json!(94.0));
        assert_eq!(wallets[0]["unit"], json!("%"));
    }

    #[test]
    fn boundaries_and_partial_windows() {
        let payload = json!({
            "usages": {
                "limit_5h": { "used_ratio": 0.0 },
                "limit_month_total": { "used_ratio": 1.0 }
            }
        });
        let report = parse_kimi_usage(&payload, "无效").expect("should parse");
        let windows = report["windows"].as_array().expect("windows");
        assert_eq!(windows[0]["remainingPercent"], json!(100.0));
        assert_eq!(windows[1]["remainingPercent"], json!(0.0));
        assert_eq!(windows[1]["usedPercent"], json!(100.0));
        assert_eq!(report["available"], json!(100.0));

        // 只有月度窗口时仍可解析，主读数取它
        let only_month = json!({ "usages": { "limit_month_total": { "used_ratio": 0.5 } } });
        let report = parse_kimi_usage(&only_month, "无效").expect("should parse");
        assert_eq!(report["available"], json!(50.0));
        assert_eq!(report["windows"].as_array().expect("windows").len(), 1);
    }

    #[test]
    fn rejects_missing_windows_and_never_fakes_zero() {
        // 只有 limits[] 内部计数 → 不出窗口，报结构错误
        let only_limits = json!({ "limits": [{ "detail": { "limit": 100, "used": 10, "remaining": 90 } }] });
        assert!(parse_kimi_usage(&only_limits, "无效").is_err());
        // used_ratio 越界跳过该窗口 → 无窗口即报错
        let out_of_range = json!({ "usages": { "limit_5h": { "used_ratio": 1.5 } } });
        assert!(parse_kimi_usage(&out_of_range, "无效").is_err());
        assert!(parse_kimi_usage(&json!({}), "无效").is_err());
        assert!(parse_kimi_usage(&json!([]), "无效").is_err());
    }

    #[test]
    fn auth_error_envelope_maps_to_invalid_credential_message() {
        let auth = json!({ "type": "error", "error": { "type": "authentication_error", "message": "invalid api key" } });
        let message = parse_kimi_usage(&auth, "Kimi Code API Key 无效或无订阅用量查询权限")
            .expect_err("should fail");
        assert!(message.contains("无效或无订阅用量查询权限"));
        // 非鉴权业务错误原样带消息，不冒充凭证无效
        let other = json!({ "error": { "type": "api_error", "message": "upstream boom" } });
        let message = parse_kimi_usage(&other, "不应出现").expect_err("should fail");
        assert!(message.contains("upstream boom"));
        assert!(!message.contains("不应出现"));
    }
}
