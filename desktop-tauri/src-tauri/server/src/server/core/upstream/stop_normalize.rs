//! Chat 出站请求体顶层 `stop` 字段形态归一化。
//!
//! OpenAI Chat Completions 规范允许 `stop` 为单个字符串或字符串数组（`string | string[]`），
//! 但部分严格上游（如腾讯 WorkBuddy / WorkBuddy 国际版的 Go 结构体 `Request.Stop []string`）
//! 只接受数组，收到单字符串会稳定返回 HTTP 400（业务码 11101）。
//!
//! 归一规则（仅作用在 Chat 形态请求体，不影响 Anthropic `stop_sequences` 或 Gemini `stopSequences`）：
//! - 非空字符串 `s`（保留空白字符，不做 trim，如 `"\n\n"`）→ `[s]`；
//! - 空字符串 `""` 或空数组 `[]` → 移除 `stop` 字段；
//! - 含空字符串的数组 → 过滤掉空字符串，若过滤后为空则移除 `stop` 字段；
//! - 非空且不含空字符串的数组、`null`、缺失或其它类型 → 原样透传（零拷贝）。

use serde_json::Value;

/// 判断顶层 `stop` 字段是否需要改写（只读预检，用于保持零拷贝路径）。
fn needs_normalize(body: &Value) -> bool {
    let Some(stop) = body.as_object().and_then(|object| object.get("stop")) else {
        return false;
    };
    match stop {
        Value::String(_) => true,
        Value::Array(items) => {
            items.is_empty()
                || items
                    .iter()
                    .any(|item| matches!(item, Value::String(text) if text.is_empty()))
        }
        _ => false,
    }
}

/// 归一化副本中的顶层 `stop` 字段；无需改动时返回 `None` 以保持零拷贝。
pub(super) fn normalize_stop(body: &Value) -> Option<Value> {
    if !needs_normalize(body) {
        return None;
    }
    let mut next = body.clone();
    normalize_stop_in_place(&mut next).then_some(next)
}

/// 原地归一化顶层 `stop` 字段，返回是否发生了改写。
pub(super) fn normalize_stop_in_place(body: &mut Value) -> bool {
    let Some(object) = body.as_object_mut() else {
        return false;
    };
    let Some(stop) = object.get("stop") else {
        return false;
    };
    match stop {
        Value::String(text) if text.is_empty() => {
            object.remove("stop");
            true
        }
        Value::String(text) => {
            let single = Value::String(text.clone());
            object.insert("stop".to_string(), Value::Array(vec![single]));
            true
        }
        Value::Array(items) if items.is_empty() => {
            object.remove("stop");
            true
        }
        Value::Array(items)
            if items
                .iter()
                .any(|item| matches!(item, Value::String(text) if text.is_empty())) =>
        {
            let filtered: Vec<Value> = items
                .iter()
                .filter(|item| !matches!(item, Value::String(text) if text.is_empty()))
                .cloned()
                .collect();
            if filtered.is_empty() {
                object.remove("stop");
            } else {
                object.insert("stop".to_string(), Value::Array(filtered));
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn single_non_empty_string_wraps_into_array_and_is_idempotent() {
        let raw = json!({
            "model": "kimi-k3.2-flash",
            "stop": "\n\n",
            "messages": [{"role": "user", "content": "hi"}]
        });
        let normalized = normalize_stop(&raw).expect("string stop should normalize");
        assert_eq!(normalized["stop"], json!(["\n\n"]));
        // 幂等性：再次调用应零改动返回 None
        assert!(normalize_stop(&normalized).is_none());
    }

    #[test]
    fn whitespace_only_stop_string_is_preserved_not_trimmed() {
        let mut body = json!({ "stop": "   " });
        assert!(normalize_stop_in_place(&mut body));
        assert_eq!(body["stop"], json!(["   "]));
    }

    #[test]
    fn empty_string_and_empty_array_remove_stop_field() {
        let empty_str = json!({ "model": "m", "stop": "" });
        let normalized = normalize_stop(&empty_str).expect("empty string stop should be removed");
        assert!(normalized.get("stop").is_none());

        let empty_arr = json!({ "model": "m", "stop": [] });
        let normalized = normalize_stop(&empty_arr).expect("empty array stop should be removed");
        assert!(normalized.get("stop").is_none());

        let only_empty_items = json!({ "model": "m", "stop": ["", ""] });
        let normalized = normalize_stop(&only_empty_items)
            .expect("array containing only empty strings should be removed");
        assert!(normalized.get("stop").is_none());
    }

    #[test]
    fn array_with_mixed_empty_strings_filters_empty_only() {
        let mut body = json!({ "stop": ["\n\n", "", "END", ""] });
        assert!(normalize_stop_in_place(&mut body));
        assert_eq!(body["stop"], json!(["\n\n", "END"]));
        assert!(!normalize_stop_in_place(&mut body));
    }

    #[test]
    fn valid_array_null_and_missing_stop_are_untouched() {
        for body in [
            json!({ "model": "m", "stop": ["\n\n", "END"] }),
            json!({ "model": "m", "stop": null }),
            json!({ "model": "m" }),
            json!({ "model": "m", "stop": 123 }),
        ] {
            assert!(normalize_stop(&body).is_none());
            let mut cloned = body.clone();
            assert!(!normalize_stop_in_place(&mut cloned));
            assert_eq!(cloned, body);
        }
    }
}
