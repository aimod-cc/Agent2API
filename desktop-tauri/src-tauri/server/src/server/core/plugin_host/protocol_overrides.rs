//! 插件提供商的请求协议覆盖（宿主级）。
//!
//! ── 为什么需要这一层 ────────────────────────────────────────
//! 插件提供商的协议原本只由插件自己决定：脚本插件按模型行的
//! `scriptApi.npm` 推导（见 `script/native.rs`），WASM 插件完全在插件
//! 内部，宿主只被动接收遥测。面板既看不到也改不了，同一家插件里混着
//! Responses / Anthropic 上游时用户无法纠正。
//!
//! 本模块把覆盖值存进配置文件的 `pluginProtocols` 键：
//!
//! ```json
//! { "opencode": { "protocol": "responses",
//!                 "models": { "gpt-5": "responses" } } }
//! ```
//!
//! 解析优先级与自定义提供商一致：**模型级 > 提供商默认**。
//! 覆盖只在用户显式设置过时才存在，未设置时不写键 —— 老配置的行为
//! 与改动前逐字节一致。

use serde_json::{json, Map, Value};

use crate::server::config;

/// 配置键：`pluginProtocols`。
pub const KEY: &str = "pluginProtocols";

const MAX_PROVIDER_CHARS: usize = 64;
const MAX_MODEL_CHARS: usize = 200;
const MAX_MODELS: usize = 500;

/// 覆盖表里允许的协议名。
///
/// 前四个是宿主自己会翻译的对话协议；后三个只对插件有意义：`images` /
/// `images_edits` 走插件自己的出图与改图能力，`tts` 走插件的语音合成。
/// 宿主只负责把值原样存下来并下发给插件，不替插件拼请求地址。
pub const PROTOCOLS: &[&str] = &[
    "chat_completions",
    "responses",
    "anthropic",
    "gemini",
    "images",
    "images_edits",
    "tts",
];

fn valid_protocol(text: &str) -> Option<&'static str> {
    PROTOCOLS.iter().copied().find(|item| item.eq_ignore_ascii_case(text))
}

fn parse(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .and_then(valid_protocol)
        .map(str::to_string)
}

/// 模型键统一小写：上游模型名大小写不敏感，写进去与查出来必须同一口径。
fn model_key(model: &str) -> String {
    model.trim().to_ascii_lowercase()
}

fn entry_in<'a>(raw: &'a Map<String, Value>, provider: &str) -> Option<&'a Value> {
    raw.get(KEY)?.get(provider)
}

fn effective_in(
    raw: &Map<String, Value>,
    provider: &str,
    model: Option<&str>,
) -> Option<String> {
    let entry = entry_in(raw, provider)?;
    if let Some(model) = model.map(str::trim).filter(|text| !text.is_empty()) {
        if let Some(protocol) = entry
            .get("models")
            .and_then(|models| models.get(model_key(model)))
            .and_then(parse)
        {
            return Some(protocol);
        }
    }
    entry.get("protocol").and_then(parse)
}

/// 提供商级默认协议；没设置返回 None。
pub fn provider_default(provider: &str) -> Option<String> {
    let provider = provider.trim();
    if provider.is_empty() {
        return None;
    }
    config::with_raw(|raw| effective_in(raw, provider, None)).flatten()
}

/// 解析某个插件提供商在指定模型下的覆盖协议：模型级 > 提供商默认。
///
/// 返回 None 表示用户没有为它设过覆盖，调用方应回落到插件自己的推导。
pub fn effective(provider: &str, model: Option<&str>) -> Option<String> {
    let provider = provider.trim();
    if provider.is_empty() {
        return None;
    }
    config::with_raw(|raw| effective_in(raw, provider, model)).flatten()
}

/// 面板读的整份快照（只含用户显式设过的家）。
pub fn snapshot() -> Value {
    let table = config::with_raw(|raw| raw.get(KEY).cloned())
        .flatten()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    json!({ "providers": table })
}

fn validate_protocol(value: Option<&Value>, position: &str) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => {
            let text = text.trim();
            match valid_protocol(text) {
                Some(protocol) => Ok(Some(protocol.to_string())),
                None => Err(format!(
                    "{position}不是受支持的请求协议：{text}（可选 {}）",
                    PROTOCOLS.join(" / ")
                )),
            }
        }
        Some(_) => Err(format!("{position}必须是字符串或 null")),
    }
}

fn validate_models(value: Option<&Value>) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let Some(value) = value else { return Ok(out) };
    if value.is_null() {
        return Ok(out);
    }
    let Some(object) = value.as_object() else {
        return Err("models 必须是「模型 id → 协议」对象".to_string());
    };
    if object.len() > MAX_MODELS {
        return Err(format!("按模型覆盖最多 {MAX_MODELS} 条"));
    }
    for (model, protocol) in object {
        let model = model.trim();
        if model.is_empty() {
            return Err("按模型覆盖里的模型 id 不能为空".to_string());
        }
        if model.chars().count() > MAX_MODEL_CHARS {
            return Err(format!("模型 id 过长（最多 {MAX_MODEL_CHARS} 个字符）：{model}"));
        }
        if let Some(protocol) = validate_protocol(Some(protocol), &format!("模型「{model}」的协议"))? {
            out.insert(model_key(model), Value::String(protocol));
        }
    }
    Ok(out)
}

/// 写入/清除一家插件提供商的覆盖；`protocol` 与 `models` 都空等于删掉这家。
pub fn set(
    provider: &str,
    protocol: Option<&Value>,
    models: Option<&Value>,
) -> Result<Value, String> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Err("提供商 id 不能为空".to_string());
    }
    if provider.chars().count() > MAX_PROVIDER_CHARS {
        return Err(format!("提供商 id 过长（最多 {MAX_PROVIDER_CHARS} 个字符）"));
    }
    if provider.chars().any(char::is_control) {
        return Err("提供商 id 含有控制字符".to_string());
    }
    let default = validate_protocol(protocol, "提供商默认协议")?;
    let models = validate_models(models)?;

    let mut table = config::with_raw(|raw| raw.get(KEY).cloned())
        .flatten()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    if default.is_none() && models.is_empty() {
        table.remove(provider);
    } else {
        let mut entry = Map::new();
        if let Some(protocol) = default {
            entry.insert("protocol".to_string(), Value::String(protocol));
        }
        if !models.is_empty() {
            entry.insert("models".to_string(), Value::Object(models));
        }
        table.insert(provider.to_string(), Value::Object(entry));
    }
    if !config::update_raw_field(KEY, Value::Object(table)) {
        return Err("协议覆盖落盘失败，本次修改仅在当前进程生效".to_string());
    }
    Ok(snapshot())
}

/// 删除一家插件提供商的全部覆盖。
pub fn clear(provider: &str) -> Result<Value, String> {
    set(provider, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(protocol: Option<&str>, models: &[(&str, &str)]) -> Map<String, Value> {
        let mut entry = Map::new();
        if let Some(protocol) = protocol {
            entry.insert("protocol".into(), Value::String(protocol.into()));
        }
        if !models.is_empty() {
            entry.insert(
                "models".into(),
                Value::Object(
                    models
                        .iter()
                        .map(|(model, protocol)| (model_key(model), Value::String((*protocol).into())))
                        .collect(),
                ),
            );
        }
        let mut table = Map::new();
        table.insert("opencode".into(), Value::Object(entry));
        let mut raw = Map::new();
        raw.insert(KEY.into(), Value::Object(table));
        raw
    }

    #[test]
    fn model_override_wins_over_provider_default() {
        let raw = raw(Some("chat_completions"), &[("GPT-5", "responses")]);
        assert_eq!(effective_in(&raw, "opencode", Some("gpt-5")).as_deref(), Some("responses"));
        assert_eq!(effective_in(&raw, "opencode", Some("other")).as_deref(), Some("chat_completions"));
    }

    #[test]
    fn missing_provider_has_no_override() {
        let raw = raw(Some("responses"), &[]);
        assert_eq!(effective_in(&raw, "unknown", Some("gpt-5")), None);
        assert_eq!(effective_in(&raw, "opencode", Some("gpt-5")).as_deref(), Some("responses"));
    }

    #[test]
    fn image_and_tts_protocols_are_accepted() {
        let raw = raw(Some("images_edits"), &[("seedream", "images"), ("speech-1", "tts")]);
        assert_eq!(effective_in(&raw, "opencode", Some("seedream")).as_deref(), Some("images"));
        assert_eq!(effective_in(&raw, "opencode", Some("speech-1")).as_deref(), Some("tts"));
        assert_eq!(effective_in(&raw, "opencode", None).as_deref(), Some("images_edits"));
    }

    #[test]
    fn invalid_protocol_is_rejected() {
        let error = validate_protocol(Some(&json!("sse")), "协议").unwrap_err();
        assert!(error.contains("不是受支持的请求协议"), "{error}");
        assert_eq!(validate_protocol(Some(&json!("")), "协议").unwrap(), None);
        assert_eq!(validate_protocol(None, "协议").unwrap(), None);
    }

    #[test]
    fn model_keys_are_lowercased_and_validated() {
        let models = validate_models(Some(&json!({ "GPT-5": "responses", "empty": "" }))).unwrap();
        assert_eq!(models.get("gpt-5").and_then(Value::as_str), Some("responses"));
        assert!(!models.contains_key("empty"));
        assert!(validate_models(Some(&json!({ "": "responses" }))).is_err());
    }
}
