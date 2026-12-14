//! `zenFree` 记录键的读写两侧（提供商记录上的 opt-in 开关）。
//!
//! ── 为什么是一个嵌套对象而不是布尔 ─────────────────────────────
//! 新链路需要三样东西同时声明：协议代次（`version`）、传输栈（`transport`）、
//! 以及桶池预算。把它们塞进一个可选对象，**缺键 = 旧行为**（存量记录与旧版
//! 本写入的记录天然不启用），且将来加字段不改变"有没有开"的判据。
//!
//! 形状：
//! ```json
//! "zenFree": {
//!   "version": "v2",
//!   "transport": "bun",
//!   "pool": { "bucketIds": [], "requestBudget": 32, "freeTierBlockSeconds": 900 }
//! }
//! ```
//!
//! ── 两侧分工（与 `custom_providers` 的既有口径一致）───────────
//! 读侧（[`normalize`]）：面向盘上的数据 —— 坏值按缺省丢弃、不 panic；
//!   未开启（缺键 / 非对象 / version 不认识）一律返回空对象。
//! 写侧（[`validate`]）：面向用户输入 —— 非法值明确报错，不静默忽略
//!   （"保存成功但没生效"比一条 400 难排查得多）。
//!
//! **重要**：`custom_providers::item_of` 是白名单重建，新增键必须同时进
//! item_of 与 create/update，否则读侧会静默丢键（见该文件模块头）。

use serde_json::{json, Value};

pub const VERSION_V2: &str = "v2";
pub const TRANSPORT_BUN: &str = "bun";
pub const DEFAULT_REQUEST_BUDGET: u64 = 32;
pub const DEFAULT_FREE_TIER_BLOCK_SECONDS: u64 = 900;
pub const MAX_BUCKET_IDS: usize = 16;
pub const MAX_REQUEST_BUDGET: u64 = 1000;
pub const MAX_BLOCK_SECONDS: u64 = 86_400;

/// 读侧归一：未开启 / 坏形状 → 空对象（`{}` 表示"没有开"）。
pub fn normalize(value: Option<&Value>) -> Value {
    let Some(object) = value.and_then(Value::as_object) else {
        return json!({});
    };
    let version = object
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !version.eq_ignore_ascii_case(VERSION_V2) {
        return json!({});
    }
    let transport = match object
        .get("transport")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some(text) if text.eq_ignore_ascii_case(TRANSPORT_BUN) => TRANSPORT_BUN,
        _ => TRANSPORT_BUN,
    };
    let pool = object.get("pool").and_then(Value::as_object);
    let mut bucket_ids: Vec<Value> = Vec::new();
    if let Some(pool) = pool {
        if let Some(items) = pool.get("bucketIds").and_then(Value::as_array) {
            for item in items.iter().take(MAX_BUCKET_IDS) {
                let Some(id) = item.as_str().map(str::trim).filter(|t| !t.is_empty()) else {
                    continue;
                };
                if !bucket_ids.iter().any(|existing| existing == id) {
                    bucket_ids.push(Value::String(id.to_string()));
                }
            }
        }
    }
    let request_budget = pool
        .and_then(|pool| pool.get("requestBudget"))
        .and_then(Value::as_u64)
        .filter(|value| (1..=MAX_REQUEST_BUDGET).contains(value))
        .unwrap_or(DEFAULT_REQUEST_BUDGET);
    let block_seconds = pool
        .and_then(|pool| pool.get("freeTierBlockSeconds"))
        .and_then(Value::as_u64)
        .filter(|value| (1..=MAX_BLOCK_SECONDS).contains(value))
        .unwrap_or(DEFAULT_FREE_TIER_BLOCK_SECONDS);
    json!({
        "version": VERSION_V2,
        "transport": transport,
        "pool": {
            "bucketIds": bucket_ids,
            "requestBudget": request_budget,
            "freeTierBlockSeconds": block_seconds,
        }
    })
}

/// 写侧校验：`None` / `null` / 空对象 = 关闭（写回 `{}`）。
pub fn validate(value: Option<&Value>) -> Result<Value, String> {
    let Some(value) = value else {
        return Ok(json!({}));
    };
    if value.is_null() {
        return Ok(json!({}));
    }
    let object = value
        .as_object()
        .ok_or_else(|| "zenFree 必须是对象（或 null 表示关闭）".to_string())?;
    if object.is_empty() {
        return Ok(json!({}));
    }
    let version = object
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !version.eq_ignore_ascii_case(VERSION_V2) {
        return Err(format!("zenFree.version 只支持 \"{VERSION_V2}\""));
    }
    if let Some(transport) = object.get("transport") {
        let text = transport.as_str().map(str::trim).unwrap_or("");
        if !text.eq_ignore_ascii_case(TRANSPORT_BUN) {
            return Err(format!("zenFree.transport 只支持 \"{TRANSPORT_BUN}\""));
        }
    }
    if let Some(pool) = object.get("pool") {
        let pool = pool
            .as_object()
            .ok_or_else(|| "zenFree.pool 必须是对象".to_string())?;
        if let Some(ids) = pool.get("bucketIds") {
            let items = ids
                .as_array()
                .ok_or_else(|| "zenFree.pool.bucketIds 必须是字符串数组".to_string())?;
            if items.len() > MAX_BUCKET_IDS {
                return Err(format!(
                    "zenFree.pool.bucketIds 最多 {MAX_BUCKET_IDS} 条"
                ));
            }
            for item in items {
                let text = item.as_str().map(str::trim).unwrap_or("");
                if text.is_empty() {
                    return Err("zenFree.pool.bucketIds 不能含空字符串".to_string());
                }
            }
        }
        for (key, max) in [
            ("requestBudget", MAX_REQUEST_BUDGET),
            ("freeTierBlockSeconds", MAX_BLOCK_SECONDS),
        ] {
            if let Some(value) = pool.get(key) {
                value
                    .as_u64()
                    .filter(|number| (1..=max).contains(number))
                    .ok_or_else(|| format!("zenFree.pool.{key} 必须是 1..={max} 的整数"))?;
            }
        }
    }
    let mut unknown: Vec<&str> = Vec::new();
    for key in object.keys() {
        if !matches!(key.as_str(), "version" | "transport" | "pool") {
            unknown.push(key.as_str());
        }
    }
    if !unknown.is_empty() {
        return Err(format!(
            "zenFree 含未知字段：{}（只支持 version / transport / pool）",
            unknown.join(", ")
        ));
    }
    Ok(normalize(Some(value)))
}

/// 这条记录是否启用了新链路（读侧判据）。
pub fn enabled(value: &Value) -> bool {
    value
        .get("version")
        .and_then(Value::as_str)
        .is_some_and(|version| version.eq_ignore_ascii_case(VERSION_V2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_key_means_disabled() {
        assert!(!enabled(&normalize(None)));
        assert!(!enabled(&normalize(Some(&json!(null)))));
        assert!(!enabled(&normalize(Some(&json!("v2")))));
        assert!(!enabled(&normalize(Some(&json!({"version": "v3"})))));
    }

    #[test]
    fn minimal_enable_gets_defaults() {
        let record = normalize(Some(&json!({"version": "v2"})));
        assert!(enabled(&record));
        assert_eq!(record["transport"], "bun");
        assert_eq!(record["pool"]["requestBudget"], DEFAULT_REQUEST_BUDGET);
        assert_eq!(
            record["pool"]["freeTierBlockSeconds"],
            DEFAULT_FREE_TIER_BLOCK_SECONDS
        );
        assert_eq!(record["pool"]["bucketIds"], json!([]));
    }

    #[test]
    fn read_side_drops_bad_values_without_failing() {
        let record = normalize(Some(&json!({
            "version": "V2",
            "transport": "weird",
            "pool": {
                "bucketIds": ["a", "", "a", "b"],
                "requestBudget": 0,
                "freeTierBlockSeconds": 999999
            }
        })));
        assert!(enabled(&record));
        assert_eq!(record["transport"], "bun");
        assert_eq!(record["pool"]["bucketIds"], json!(["a", "b"]));
        assert_eq!(record["pool"]["requestBudget"], DEFAULT_REQUEST_BUDGET);
        assert_eq!(
            record["pool"]["freeTierBlockSeconds"],
            DEFAULT_FREE_TIER_BLOCK_SECONDS
        );
    }

    #[test]
    fn write_side_rejects_bad_input() {
        assert!(validate(Some(&json!({"version": "v3"}))).is_err());
        assert!(validate(Some(&json!({"version": "v2", "transport": "reqwest"}))).is_err());
        assert!(validate(Some(&json!({"version": "v2", "pool": {"requestBudget": 0}}))).is_err());
        assert!(validate(Some(&json!({"version": "v2", "surprise": true}))).is_err());
        assert!(validate(Some(&json!({"version": "v2", "pool": {"bucketIds": [""]}}))).is_err());
    }

    #[test]
    fn write_side_accepts_valid_and_disables_cleanly() {
        let record = validate(Some(&json!({
            "version": "v2",
            "pool": {"bucketIds": ["px_1"], "requestBudget": 32}
        })))
        .unwrap();
        assert!(enabled(&record));
        assert_eq!(record["pool"]["bucketIds"], json!(["px_1"]));
        assert_eq!(validate(None).unwrap(), json!({}));
        assert_eq!(validate(Some(&json!({}))).unwrap(), json!({}));
    }
}
