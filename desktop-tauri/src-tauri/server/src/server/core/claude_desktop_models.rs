//! Claude Desktop 3P 模式的模型 ID 校验、无状态编解码与网关辅助回退。
//!
//! Claude Desktop 的 3P profile 有两条硬约束：
//!   1. `inferenceModels[].name` 必须满足 `claude-(sonnet|opus|haiku|fable)-<非空>`
//!      （或 `anthropic/claude-...`），且不能含 `[1m]`、厂商名黑名单或末尾 8 位数字日期，
//!      否则客户端会 fail-all 拒收整组模型列表；
//!   2. 含 `supports1m: true` + `prefer1m: true` 时，内嵌 CLI 发起请求会在模型名末尾附带 `[1m]`。
//!
//! 接入 Agent2API 网关时：
//!   - 本身已合法的新式 Claude 模型原样透传；
//!   - 其余模型与路由组（GPT / DeepSeek / Gemini / Kimi / 旧式 Claude / 中文路由组等）
//!     无状态编码为 `claude-fable-a2a-<hex>x`：`fable` 前缀使桌面端保留 effort 选择器，
//!     纯小写十六进制与末尾 `x` 天然避开所有厂商黑名单和 8 位日期剥离，本地与远程网关
//!     无需共享额外路由状态即可精确解码。

use serde_json::{json, Value};

use crate::server::{
    config,
    core::{
        account_store::AccountStore,
        key_scope::{self, KeyScope},
        models::model_id,
        providers::catalog,
    },
};

const CLAUDE_ROUTE_PREFIX: &str = "claude-";
const ANTHROPIC_CLAUDE_ROUTE_PREFIX: &str = "anthropic/claude-";
const ONE_M_MARKER: &str = "[1m]";
const ENCODED_PREFIX: &str = "claude-fable-a2a-";
const ENCODED_PREFIXES: &[&str] = &[
    "claude-fable-a2a-",
    "claude-sonnet-a2a-",
    "claude-opus-a2a-",
    "claude-haiku-a2a-",
];
const ENCODED_SUFFIX: &str = "x";
const MAX_DESCRIPTION_CHARS: usize = 100;

/// 剥离 Claude Desktop / Claude Code 内嵌 CLI 附带的尾部 `[1m]` / `[1M]` 标记。
pub fn strip_one_m_suffix(model: &str) -> &str {
    let trimmed = model.trim();
    let bytes = trimmed.as_bytes();
    let marker = ONE_M_MARKER.as_bytes();
    if bytes.len() >= marker.len()
        && bytes[bytes.len() - marker.len()..].eq_ignore_ascii_case(marker)
    {
        return trimmed[..trimmed.len() - marker.len()].trim_end();
    }
    trimmed
}

/// 校验一个模型 ID 是否能直接通过 Claude Desktop 3P `inferenceModels` 校验器。
pub fn is_claude_safe_model_id(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized.contains(ONE_M_MARKER) {
        return false;
    }
    let Some(route_tail) = normalized
        .strip_prefix(ANTHROPIC_CLAUDE_ROUTE_PREFIX)
        .or_else(|| normalized.strip_prefix(CLAUDE_ROUTE_PREFIX))
    else {
        return false;
    };
    ["sonnet-", "opus-", "haiku-", "fable-"]
        .iter()
        .any(|prefix| {
            route_tail
                .strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty())
        })
}

/// 将任意网关模型 ID / 路由组 ID 转换为 Claude Desktop 可安全展示的路由 ID。
/// 本身合法且不撞编码前缀的模型名原样保留。
pub fn encode_gateway_model_id(raw_id: &str) -> String {
    let clean = strip_one_m_suffix(raw_id).trim();
    if clean.is_empty() {
        return String::new();
    }
    if is_claude_safe_model_id(clean) && decode_gateway_model_id(clean).is_none() {
        return clean.to_string();
    }
    let mut encoded = String::with_capacity(ENCODED_PREFIX.len() + clean.len() * 2 + 1);
    encoded.push_str(ENCODED_PREFIX);
    for &byte in clean.as_bytes() {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded.push_str(ENCODED_SUFFIX);
    encoded
}

/// 将 `claude-*-a2a-<hex>x` 无状态还原为原始模型 ID / 路由组 ID。
pub fn decode_gateway_model_id(route_id: &str) -> Option<String> {
    let clean = strip_one_m_suffix(route_id).trim();
    let lower = clean.to_ascii_lowercase();
    let body = ENCODED_PREFIXES
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))?;
    let hex = body.strip_suffix(ENCODED_SUFFIX)?;
    if hex.is_empty() || hex.len() % 2 != 0 {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut raw = Vec::with_capacity(hex.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        raw.push((hi << 4) | lo);
    }
    let decoded = String::from_utf8(raw).ok()?;
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.to_string())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn claude_role_keyword(model: &str) -> Option<&'static str> {
    let lower = model.to_ascii_lowercase();
    if lower.contains("opus") {
        Some("opus")
    } else if lower.contains("haiku") {
        Some("haiku")
    } else if lower.contains("fable") {
        Some("fable")
    } else if lower.contains("sonnet") {
        Some("sonnet")
    } else {
        None
    }
}

fn strip_date_suffix(model: &str) -> Option<&str> {
    let (prefix, suffix) = model.rsplit_once('-')?;
    if !prefix.is_empty() && suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_digit()) {
        Some(prefix)
    } else {
        None
    }
}

fn is_chat_model(item: &Value) -> bool {
    !matches!(
        item.get("kind").and_then(Value::as_str),
        Some("image" | "embedding" | "rerank" | "decision")
    )
}

/// 构造 `GET /claude-desktop/v1/models` 的 Anthropic 列表视图。
/// 所有条目均输出通过 Claude Desktop 校验器的安全路由 ID，并附上真实模型来源说明与 1M 标记。
pub fn desktop_models_view(body: &Value) -> Value {
    let empty: Vec<Value> = Vec::new();
    let items = body.get("data").and_then(Value::as_array).unwrap_or(&empty);
    let created_at = body
        .pointer("/meta/lastRefreshedAt")
        .and_then(Value::as_i64)
        .filter(|ts| *ts > 0)
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|utc| utc.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| "2024-01-01T00:00:00Z".to_string());

    let mut seen = std::collections::HashSet::new();
    let mut data = Vec::with_capacity(items.len());
    for item in items {
        if !is_chat_model(item) {
            continue;
        }
        let raw_id = model_id(item);
        if raw_id.is_empty() {
            continue;
        }
        let route_id = encode_gateway_model_id(&raw_id);
        if route_id.is_empty() || !seen.insert(route_id.to_ascii_lowercase()) {
            continue;
        }
        let display = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&raw_id);
        let max_input = item
            .get("max_input_tokens")
            .or_else(|| item.get("maxInputTokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let description: String = format!("Agent2API · {raw_id}")
            .chars()
            .take(MAX_DESCRIPTION_CHARS)
            .collect();
        let mut entry = json!({
            "type": "model",
            "id": route_id,
            "display_name": display,
            "description": description,
            "created_at": created_at,
        });
        if max_input >= 1_000_000 {
            entry["supports1m"] = json!(true);
        }
        data.push(entry);
    }

    let first = data.first().and_then(|item| item.get("id")).cloned().unwrap_or(Value::Null);
    let last = data.last().and_then(|item| item.get("id")).cloned().unwrap_or(Value::Null);
    json!({
        "data": data,
        "has_more": false,
        "first_id": first,
        "last_id": last,
    })
}

/// 解析 `/claude-desktop/v1/messages` 请求体中的模型名：
///   1. 剥离 `[1m]` 后缀；
///   2. 若命中 `claude-*-a2a-<hex>x`，直接还原真实模型/路由组 ID（绝不回退其他模型）；
///   3. 若为 Claude Desktop 后台发来的内置官方角色名（如 `claude-haiku-4-5-20251001`）且
///      当前 Key 目录中不存在该精确模型，依次尝试：去日期匹配 → 同角色匹配 → 当前 Key 权限内默认模型。
/// 返回 `(解析后的模型名, 是否触发了辅助模型回退)`。
pub fn normalize_desktop_request_model(
    raw_model: &str,
    store: &AccountStore,
    scope: Option<&KeyScope>,
) -> (String, bool) {
    let clean = strip_one_m_suffix(raw_model).trim();
    if clean.is_empty() {
        return (String::new(), false);
    }
    if let Some(decoded) = decode_gateway_model_id(clean) {
        return (decoded, false);
    }
    if !is_claude_safe_model_id(clean) {
        return (clean.to_string(), false);
    }

    let profiles = config::routing_profiles();
    if let Some(group) = profiles.group_for_model(clean) {
        if key_scope::allows_routing_group(scope, &group.id, clean) {
            return (clean.to_string(), false);
        }
    }

    let catalog_body = catalog::models_response(store, scope);
    let chat_ids: Vec<String> = catalog_body
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| is_chat_model(item))
        .map(model_id)
        .filter(|id| !id.is_empty())
        .collect();

    if chat_ids.iter().any(|id| id.eq_ignore_ascii_case(clean)) {
        return (clean.to_string(), false);
    }

    if let Some(without_date) = strip_date_suffix(clean) {
        if let Some(matched) = chat_ids.iter().find(|id| id.eq_ignore_ascii_case(without_date)) {
            return (matched.clone(), true);
        }
        if let Some(group) = profiles.group_for_model(without_date) {
            if key_scope::allows_routing_group(scope, &group.id, without_date) {
                return (group.model.clone(), true);
            }
        }
    }

    if let Some(role) = claude_role_keyword(clean) {
        if let Some(matched) = chat_ids
            .iter()
            .find(|id| claude_role_keyword(id) == Some(role))
        {
            return (matched.clone(), true);
        }
        if role == "fable" {
            if let Some(matched) = chat_ids
                .iter()
                .find(|id| claude_role_keyword(id) == Some("opus"))
            {
                return (matched.clone(), true);
            }
        }
    }

    // 网关未接入任何匹配 Claude 模型时，为桌面端后台辅助调用在当前 Key 权限内回退到默认/首个可用模型
    let default_model = config::current().default_model().to_string();
    if !default_model.is_empty() {
        if let Some(matched) = chat_ids
            .iter()
            .find(|id| id.eq_ignore_ascii_case(&default_model))
        {
            return (matched.clone(), true);
        }
    }
    if let Some(first) = chat_ids.first() {
        return (first.clone(), true);
    }

    (clean.to_string(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_model_id_matches_claude_desktop_validator() {
        assert!(is_claude_safe_model_id("claude-sonnet-4-6"));
        assert!(is_claude_safe_model_id("claude-opus-5"));
        assert!(is_claude_safe_model_id("claude-haiku-4-5-20251001"));
        assert!(is_claude_safe_model_id("claude-fable-5"));
        assert!(is_claude_safe_model_id("anthropic/claude-sonnet-4-6"));

        assert!(!is_claude_safe_model_id(""));
        assert!(!is_claude_safe_model_id("claude-sonnet-"));
        assert!(!is_claude_safe_model_id("claude-3-5-sonnet-20241022"));
        assert!(!is_claude_safe_model_id("claude-sonnet-4-6[1m]"));
        assert!(!is_claude_safe_model_id("gpt-5.4"));
        assert!(!is_claude_safe_model_id("deepseek-v4"));
        assert!(!is_claude_safe_model_id("kimi-k2"));
    }

    #[test]
    fn encode_decode_round_trips_arbitrary_models_and_keeps_safe_ids() {
        assert_eq!(
            encode_gateway_model_id("claude-sonnet-4-6"),
            "claude-sonnet-4-6"
        );
        assert_eq!(
            encode_gateway_model_id("claude-opus-5[1m]"),
            "claude-opus-5"
        );

        for raw in [
            "gpt-5.4",
            "deepseek-v4-pro",
            "kimi-k2",
            "claude-3-5-sonnet-20241022",
            "主力写代码",
            "openrouter/google/gemini-2.5-pro",
        ] {
            let encoded = encode_gateway_model_id(raw);
            assert!(is_claude_safe_model_id(&encoded), "must pass desktop validator: {encoded}");
            assert!(!encoded.to_ascii_lowercase().contains("kimi"));
            assert!(!encoded.to_ascii_lowercase().contains("gpt"));
            assert!(!encoded.to_ascii_lowercase().contains("deepseek"));
            assert!(encoded.ends_with('x'));
            assert_eq!(decode_gateway_model_id(&encoded).as_deref(), Some(raw));
            assert_eq!(
                decode_gateway_model_id(&format!("{encoded}[1m]")).as_deref(),
                Some(raw)
            );
            assert_eq!(
                decode_gateway_model_id(&format!("{encoded}[1M]")).as_deref(),
                Some(raw)
            );
        }
    }

    #[test]
    fn desktop_models_view_encodes_non_claude_ids_and_marks_1m() {
        let body = json!({
            "data": [
                { "id": "claude-sonnet-4-6", "name": "Claude Sonnet 4.6", "max_input_tokens": 1000000 },
                { "id": "deepseek-v4", "name": "DeepSeek V4", "max_input_tokens": 128000 },
                { "id": "dall-e-3", "name": "DALL-E 3", "kind": "image" }
            ],
            "meta": { "lastRefreshedAt": 1700000000000i64 }
        });
        let view = desktop_models_view(&body);
        let data = view["data"].as_array().unwrap();
        assert_eq!(data.len(), 2);
        assert_eq!(data[0]["id"], json!("claude-sonnet-4-6"));
        assert_eq!(data[0]["supports1m"], json!(true));
        assert_eq!(data[0]["type"], json!("model"));

        let ds_id = data[1]["id"].as_str().unwrap();
        assert!(is_claude_safe_model_id(ds_id));
        assert_eq!(decode_gateway_model_id(ds_id).as_deref(), Some("deepseek-v4"));
        assert_eq!(data[1]["display_name"], json!("DeepSeek V4"));
        assert!(data[1]["description"].as_str().unwrap().contains("deepseek-v4"));
        assert!(data[1].get("supports1m").is_none());
    }
}
