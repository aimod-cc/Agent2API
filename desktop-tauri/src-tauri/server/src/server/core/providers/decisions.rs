//! 决策（Decision）模型识别与候选过滤。
//!
//! 统一回答四件事：
//!   1. `looks_like_decision_model`：常见专用决策模型 ID 的命名识别（如 `jev-1.14`、`*-decision`）；
//!   2. `inferred_decision_protocol`：按提供商与模型名推导默认上游协议（`decisions` 或 `systemone`）；
//!   3. `model_is_decision` / `provider_model_is_decision`：条目或渠道配置是否声明为决策模型；
//!   4. `decision_providers`：`/v1/decisions` 与 `/v1/systemone` 请求可使用的候选提供商。

use serde_json::Value;

use crate::server::core::custom_providers;

/// 根据模型 ID 启发式判断是否像专用决策模型。
///
/// 仅匹配语义明确的决策模型名（如 `jev-1.14`、`gemini-decision-1`、`gpt-6-luna-decision`、
/// `volcengine-decision`）；通用对话模型名（如未带 `-decision` 后缀的 `gpt-6-luna`）
/// 不做强制拦截，避免影响将其作为对话模型使用的用户，可通过模型管理显式切换为决策协议。
pub fn looks_like_decision_model(model_id: &str) -> bool {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let bare = trimmed
        .rsplit('/')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if bare.is_empty() {
        return false;
    }
    if bare == "jev"
        || bare.starts_with("jev-")
        || bare.starts_with("jev_")
        || bare.starts_with("jev.")
    {
        return true;
    }
    bare.split(['-', '_', '.', ':'])
        .any(|part| matches!(part, "decision" | "decisions" | "systemone"))
}

/// 针对已识别为决策模型的 ID，按提供商特征推导默认上游协议（`decisions` 或 `systemone`）。
pub fn inferred_decision_protocol(provider: &Value, model_id: &str) -> Option<&'static str> {
    if !looks_like_decision_model(model_id) {
        return None;
    }
    let trimmed = model_id.trim();
    let bare = trimmed
        .rsplit('/')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let preset = provider
        .get("presetKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let is_openai = preset.eq_ignore_ascii_case("openai")
        || base_url.contains("://api.openai.com");
    if is_openai
        || bare
            .split(['-', '_', '.', ':'])
            .any(|part| part == "decisions")
    {
        Some(custom_providers::PROTOCOL_DECISIONS)
    } else {
        Some(custom_providers::PROTOCOL_SYSTEMONE)
    }
}

/// 判断协议标识是否属于决策模型协议（`decisions` 或 `systemone`）。
pub fn is_decision_protocol(protocol: &str) -> bool {
    let trimmed = protocol.trim();
    trimmed.eq_ignore_ascii_case(custom_providers::PROTOCOL_DECISIONS)
        || trimmed.eq_ignore_ascii_case(custom_providers::PROTOCOL_SYSTEMONE)
}

/// 判断一条目录模型记录是否属于决策模型。
pub fn model_is_decision(model: &Value) -> bool {
    model
        .get("kind")
        .or_else(|| model.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("decision"))
        || model
            .get("protocol")
            .and_then(Value::as_str)
            .is_some_and(is_decision_protocol)
        || model.get("supports_decisions").and_then(Value::as_bool) == Some(true)
}

/// 判断某个提供商下的指定请求模型是否配置为决策模型。
pub fn provider_model_is_decision(provider: &str, requested: &str) -> bool {
    if custom_providers::is_custom_provider_id(provider) {
        return custom_providers::effective_protocol_for(provider, Some(requested))
            .is_some_and(|protocol| is_decision_protocol(&protocol));
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(model_is_decision)
}

/// 返回承载指定决策模型的可用提供商 ID 列表。
///
/// 无论上游模型配置为 `decisions` 还是 `systemone`，均可作为候选进入转发链路（跨协议自动互转）。
pub fn decision_providers(model: &str) -> Vec<String> {
    super::catalog::forwarding_providers(model)
        .into_iter()
        .filter(|provider| {
            custom_providers::is_custom_provider_id(provider)
                && provider_model_is_decision(provider, model)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn looks_like_decision_model_matches_dedicated_models_without_hijacking_chat() {
        for positive in [
            "jev-1.13",
            "jev-1.14",
            "typesafe/jev-1.14.0",
            "opencode-go/jev-1.14",
            "gemini-decision-1",
            "gpt-6-luna-decision",
            "gpt-6-luna-decisions",
            "volcengine-decision",
            "microsoft-decision-1",
        ] {
            assert!(
                looks_like_decision_model(positive),
                "应识别为决策模型: {positive}"
            );
        }

        for negative in [
            "",
            "   ",
            "gpt-6-luna",
            "gpt-5",
            "claude-sonnet-4-5",
            "deepseek-flash",
            "text-embedding-3-small",
            "BAAI/bge-reranker-v2-m3",
        ] {
            assert!(
                !looks_like_decision_model(negative),
                "不应强制识别为决策模型: {negative}"
            );
        }
    }

    #[test]
    fn inferred_decision_protocol_distinguishes_openai_and_systemone() {
        let openai = json!({ "presetKey": "openai", "baseUrl": "https://api.openai.com/v1" });
        let zen = json!({ "presetKey": "opencode-zen", "baseUrl": "https://opencode.ai/inference/v1" });
        assert_eq!(
            inferred_decision_protocol(&openai, "gpt-6-luna-decision"),
            Some(custom_providers::PROTOCOL_DECISIONS)
        );
        assert_eq!(
            inferred_decision_protocol(&zen, "jev-1.14"),
            Some(custom_providers::PROTOCOL_SYSTEMONE)
        );
        assert_eq!(
            inferred_decision_protocol(&zen, "gpt-6-luna-decision"),
            Some(custom_providers::PROTOCOL_SYSTEMONE)
        );
        assert_eq!(
            inferred_decision_protocol(&zen, "gpt-6-luna-decisions"),
            Some(custom_providers::PROTOCOL_DECISIONS)
        );
    }

    #[test]
    fn model_is_decision_checks_kind_protocol_and_flag() {
        assert!(model_is_decision(&json!({ "id": "x", "kind": "decision" })));
        assert!(model_is_decision(&json!({ "id": "x", "protocol": "decisions" })));
        assert!(model_is_decision(&json!({ "id": "x", "protocol": "systemone" })));
        assert!(model_is_decision(&json!({ "id": "x", "supports_decisions": true })));
        assert!(!model_is_decision(&json!({ "id": "x", "kind": "chat" })));
    }
}
