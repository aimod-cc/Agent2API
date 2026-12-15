//! 模型能力位的共享知识：六个基础能力键 + 可选思考档位覆盖键，以及归一与写入逻辑。
//!
//! ── 六个基础能力键（`KEYS`）──────────────────────────────────
//! 它们是 `list_item`（`/v1/models` 的条目）向**下游客户端**声明的基础能力字段：
//!
//!   maxInputTokens     上下文窗口（客户端按它估算截断）
//!   maxOutputTokens    单次回复的输出上限
//!   supportsToolCall   支持工具调用
//!   supportsImages     支持图片输入
//!   supportsVideo      支持视频输入
//!   supportsReasoning  支持思考
//!
//! ── 思考档位列表覆盖（`KEY_REASONING_LEVELS`）────────────────
//! 允许用户为任意模型（尤其是自定义提供商）显式声明对外通告的思考档位清单
//! （`reasoningLevels`，对应 `/v1/models` 的 `reasoning_efforts`），优先级
//! 高于上游目录与 `models.dev` 派生结果：
//!   · 缺失 / null → 不覆盖（沿用上游或 models.dev）
//!   · 非空数组    → 显式声明可用档位，并将 `reasoningSource` 标为 `"user"`
//!   · 空数组 `[]` → 显式声明无思考档位（清空 models.dev 派生出的假档位）
//!
//! ── 两份存储共用本模块 ──────────────────────────────────────
//! 内置家的覆盖存 `modelRules.capabilities`（见 `model_rules`），自定义家存
//! 提供商记录的 `models[].capabilities` 里。两边的读侧容错、写侧校验都调
//! 这里，保证同一份覆盖在两处存储的判定口径不会分叉。

use serde_json::{json, Map, Value};

/// 六个基础能力键。顺序即管理页弹窗字段与能力徽章的展示顺序。
pub const KEYS: [&str; 6] = [
    "maxInputTokens",
    "maxOutputTokens",
    "supportsToolCall",
    "supportsImages",
    "supportsVideo",
    "supportsReasoning",
];

/// 可选的思考档位列表覆盖键（与基础六键同存于 `capabilities` 覆盖对象）。
pub const KEY_REASONING_LEVELS: &str = "reasoningLevels";
/// 可选的图片生成 / 图片编辑能力覆盖键。
pub const KEY_SUPPORTS_IMAGE_GENERATION: &str = "supportsImageGeneration";
pub const KEY_SUPPORTS_IMAGE_EDITING: &str = "supportsImageEditing";

/// 全部允许写入覆盖对象的键（六项基础能力 + 图片生成/编辑 + 思考档位列表）。
pub const OVERRIDE_KEYS: [&str; 9] = [
    "maxInputTokens",
    "maxOutputTokens",
    "supportsToolCall",
    "supportsImages",
    "supportsVideo",
    "supportsReasoning",
    KEY_SUPPORTS_IMAGE_GENERATION,
    KEY_SUPPORTS_IMAGE_EDITING,
    KEY_REASONING_LEVELS,
];

/// token 数值键的上限（1 亿）。下限是 1（0 / 负数对下游没有意义）。
pub const MAX_TOKEN_VALUE: f64 = 100_000_000.0;

/// 思考档位覆盖的条目上限与单项字符数上限。
pub const MAX_REASONING_LEVELS: usize = 16;
pub const MAX_REASONING_LEVEL_CHARS: usize = 32;

/// 该键是不是 token 数值键（`maxInputTokens` / `maxOutputTokens`）。
pub fn is_token_key(key: &str) -> bool {
    key == "maxInputTokens" || key == "maxOutputTokens"
}

/// 将外部传入的能力覆盖键归一到规范键名（兼容图片生成/编辑的 snake_case 别名）。
pub fn canonical_override_key(key: &str) -> Option<&'static str> {
    match key {
        "supports_image_generation" => Some(KEY_SUPPORTS_IMAGE_GENERATION),
        "supports_image_editing" => Some(KEY_SUPPORTS_IMAGE_EDITING),
        _ => OVERRIDE_KEYS.iter().copied().find(|candidate| *candidate == key),
    }
}

/// 该键是不是布尔能力键。
pub fn is_bool_key(key: &str) -> bool {
    matches!(
        canonical_override_key(key).unwrap_or(key),
        "supportsToolCall"
            | "supportsImages"
            | "supportsVideo"
            | "supportsReasoning"
            | KEY_SUPPORTS_IMAGE_GENERATION
            | KEY_SUPPORTS_IMAGE_EDITING
    )
}

/// 该键是不是思考档位列表覆盖键。
pub fn is_reasoning_levels_key(key: &str) -> bool {
    key == KEY_REASONING_LEVELS
}

/// 该键是否属于合法的能力覆盖字段。
pub fn is_override_key(key: &str) -> bool {
    canonical_override_key(key).is_some()
}

/// 校验并归一思考档位列表：
/// 必须为字符串数组，每项非空、不含空白或控制字符且不超过 32 字符；
/// 最多 16 项，忽略大小写去重保留原顺序；允许空数组 `[]`（显式声明无档位）。
pub fn normalize_reasoning_levels(value: &Value) -> Option<Vec<String>> {
    let items = value.as_array()?;
    if items.len() > MAX_REASONING_LEVELS {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for raw in items {
        let text = raw.as_str()?.trim();
        if text.is_empty()
            || text.chars().count() > MAX_REASONING_LEVEL_CHARS
            || text.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return None;
        }
        if !out.iter().any(|existing| existing.eq_ignore_ascii_case(text)) {
            out.push(text.to_string());
        }
    }
    Some(out)
}

/// 单值归一：token 键收正整数，布尔键收 bool，`reasoningLevels` 收合法档位字符串数组；
/// 其余键名 / 非法值一律 `None`（调用方按「丢弃」或报错处理）。
pub fn normalize_value(key: &str, value: &Value) -> Option<Value> {
    if is_token_key(key) {
        let number = value.as_f64()?;
        if !number.is_finite() || number < 1.0 || number > MAX_TOKEN_VALUE {
            return None;
        }
        return Some(Value::from(number.trunc() as u64));
    }
    if is_bool_key(key) {
        return value.as_bool().map(Value::Bool);
    }
    if is_reasoning_levels_key(key) {
        return normalize_reasoning_levels(value)
            .map(|levels| Value::Array(levels.into_iter().map(Value::String).collect()));
    }
    None
}

/// 从任意 JSON 对象里挑出合法覆盖键，返回**稀疏表**（没给的键不出现；非法
/// 键名 / 非法值丢弃；null 值丢弃 —— 存储层不存在「显式 null」这一档，
/// 清除覆盖靠删键表达）。
pub fn normalize_object(value: Option<&Value>) -> Map<String, Value> {
    let mut result = Map::new();
    let Some(object) = value.and_then(Value::as_object) else {
        return result;
    };
    for (raw_key, raw_value) in object {
        if let Some(canonical) = canonical_override_key(raw_key) {
            if let Some(found) = normalize_value(canonical, raw_value) {
                result.insert(canonical.to_string(), found);
            }
        }
    }
    result
}

/// 把稀疏覆盖写进目录条目（原地），并同步维护思考档位与来源一致性。
///
/// 覆盖表里不会出现 null（见 `normalize_object`），所以这里只做「有则改写」：
/// - 显式覆盖了 `reasoningLevels` 时，将 `reasoningSource` 标为 `"user"`，清除
///   `modelsDevLevelsProvider` 与固定档，并校验默认档是否仍在新列表中；
/// - 显式把 `supportsReasoning` 设为 `false` 且未给非空 `reasoningLevels` 时，
///   清空档位列表并标明 `"user"`，避免残留 models.dev 派生档位。
pub fn apply_overrides(item: &mut Value, overrides: &Map<String, Value>) {
    if overrides.is_empty() {
        return;
    }
    let Some(object) = item.as_object_mut() else {
        return;
    };
    for (key, value) in overrides {
        object.insert(key.clone(), value.clone());
    }
    if overrides
        .get("supportsReasoning")
        .and_then(Value::as_bool)
        == Some(false)
    {
        object.insert(KEY_REASONING_LEVELS.to_string(), json!([]));
        object.insert("reasoningSource".to_string(), json!("user"));
        object.remove("modelsDevLevelsProvider");
        object.remove("reasoningDefaultLevel");
        object.remove("reasoningFixedLevel");
    } else if let Some(levels) = overrides.get(KEY_REASONING_LEVELS).and_then(Value::as_array) {
        object.insert("reasoningSource".to_string(), json!("user"));
        object.remove("modelsDevLevelsProvider");
        object.remove("reasoningFixedLevel");
        let keep_default = object
            .get("reasoningDefaultLevel")
            .and_then(Value::as_str)
            .is_some_and(|default| {
                levels
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|level| level.eq_ignore_ascii_case(default))
            });
        if !keep_default {
            object.remove("reasoningDefaultLevel");
        }
    }
}

pub fn images_for_channel(provider: &str, item: &Value) -> Option<bool> {
    let user = item.pointer("/capSources/supportsImages").and_then(Value::as_str) == Some("user")
        || item.pointer("/capabilities/supportsImages").and_then(Value::as_bool).is_some();
    // CodeArts 的福利目录固定填 false，缺字段的 agent 目录也会补 false；它们不是拒图证据。
    if provider == "codearts" && !user && item.get("supportsImages").and_then(Value::as_bool) == Some(false) { return None; }
    item.get("supportsImages").and_then(Value::as_bool)
}

/// 条目的生效基础能力：六个键齐全，未声明或非法值（如 0 / 负数）给 null，管理页不能把未知当成不支持。
pub fn effective(item: &Value) -> Value {
    let mut result = Map::new();
    for key in KEYS {
        let value = item
            .get(key)
            .and_then(|value| normalize_value(key, value))
            .unwrap_or(Value::Null);
        result.insert(key.to_string(), value);
    }
    Value::Object(result)
}

/// 生效值里被覆盖的键（按 [`OVERRIDE_KEYS`] 的顺序，含 `reasoningLevels`）。
pub fn overridden_keys(overrides: &Map<String, Value>) -> Vec<String> {
    OVERRIDE_KEYS
        .iter()
        .filter(|key| overrides.contains_key(**key))
        .map(|key| (*key).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_applies_reasoning_levels_override() {
        let raw = json!({
            "reasoningLevels": [" low ", "medium", "LOW", "xhigh"]
        });
        let overrides = normalize_object(Some(&raw));
        assert_eq!(overrides.get(KEY_REASONING_LEVELS), Some(&json!(["low", "medium", "xhigh"])));
        assert_eq!(overridden_keys(&overrides), vec!["reasoningLevels".to_string()]);

        let mut item = json!({
            "id": "qwen3.8-flash-next",
            "reasoningLevels": ["low", "medium"],
            "reasoningSource": "modelsdev",
            "modelsDevCanonical": "alibaba/qwen3.8-flash-next",
            "modelsDevLevelsProvider": "aipg",
            "reasoningFixedLevel": "medium"
        });
        apply_overrides(&mut item, &overrides);
        assert_eq!(item["reasoningLevels"], json!(["low", "medium", "xhigh"]));
        assert_eq!(item["reasoningSource"], json!("user"));
        assert!(item.get("modelsDevLevelsProvider").is_none());
        assert!(item.get("reasoningFixedLevel").is_none());
        // canonical 保留，仍可用于排障查看该模型原本命中哪条 models.dev 条目
        assert_eq!(item["modelsDevCanonical"], json!("alibaba/qwen3.8-flash-next"));
    }

    #[test]
    fn rejects_invalid_reasoning_levels_entries() {
        assert!(normalize_value(KEY_REASONING_LEVELS, &json!("low")).is_none());
        assert!(normalize_value(KEY_REASONING_LEVELS, &json!([""])).is_none());
        assert!(normalize_value(KEY_REASONING_LEVELS, &json!(["has space"])).is_none());
        assert!(normalize_value(KEY_REASONING_LEVELS, &json!([123])).is_none());
        assert_eq!(normalize_value(KEY_REASONING_LEVELS, &json!([])), Some(json!([])));
    }

    #[test]
    fn accepts_image_generation_and_editing_capability_overrides() {
        assert_eq!(
            canonical_override_key("supports_image_generation"),
            Some(KEY_SUPPORTS_IMAGE_GENERATION)
        );
        assert_eq!(
            canonical_override_key("supports_image_editing"),
            Some(KEY_SUPPORTS_IMAGE_EDITING)
        );
        assert!(is_override_key("supportsImageGeneration"));
        assert!(is_override_key("supports_image_editing"));
        let normalized = normalize_object(Some(&json!({
            "supports_image_generation": true,
            "supports_image_editing": false,
            "supportsImages": true
        })));
        assert_eq!(normalized.get(KEY_SUPPORTS_IMAGE_GENERATION), Some(&json!(true)));
        assert_eq!(normalized.get(KEY_SUPPORTS_IMAGE_EDITING), Some(&json!(false)));
        let mut item = json!({ "id": "sensenova-u1.6-lite" });
        apply_overrides(&mut item, &normalized);
        assert_eq!(item[KEY_SUPPORTS_IMAGE_GENERATION], json!(true));
        assert_eq!(item[KEY_SUPPORTS_IMAGE_EDITING], json!(false));
        assert!(crate::server::core::providers::images::model_is_image(&item));
    }
}
