//! 重排（Rerank）模型识别与候选过滤。
//!
//! 与 `embeddings.rs` 对称，统一处理三件事：
//!   1. `looks_like_rerank_model`：常见重排模型 ID 的命名识别；
//!   2. `model_is_rerank` / `provider_model_is_rerank`：条目或渠道配置是否声明为重排模型；
//!   3. `rerank_providers`：`/v1/rerank` 请求可使用的候选提供商。

use serde_json::Value;

use crate::server::core::custom_providers;

/// 根据模型 ID 启发式判断是否像重排（Rerank）模型。
pub fn looks_like_rerank_model(model_id: &str) -> bool {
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
    bare.contains("rerank") || bare.contains("re-rank")
}

/// 判断一条目录模型记录是否属于重排模型。
pub fn model_is_rerank(model: &Value) -> bool {
    model
        .get("kind")
        .or_else(|| model.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("rerank"))
        || model
            .get("protocol")
            .and_then(Value::as_str)
            .is_some_and(|protocol| protocol.eq_ignore_ascii_case(custom_providers::PROTOCOL_RERANK))
        || model.get("supports_rerank").and_then(Value::as_bool) == Some(true)
}

/// 判断某个提供商下的指定请求模型是否配置为重排模型。
pub fn provider_model_is_rerank(provider: &str, requested: &str) -> bool {
    if custom_providers::is_custom_provider_id(provider) {
        return custom_providers::effective_protocol_for(provider, Some(requested)).as_deref()
            == Some(custom_providers::PROTOCOL_RERANK);
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(model_is_rerank)
}

/// 返回承载指定重排模型的可用提供商 ID 列表。
pub fn rerank_providers(model: &str) -> Vec<String> {
    super::catalog::forwarding_providers(model)
        .into_iter()
        .filter(|provider| {
            custom_providers::is_custom_provider_id(provider)
                && provider_model_is_rerank(provider, model)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn looks_like_rerank_model_matches_common_models_and_excludes_others() {
        for positive in [
            "Qwen/Qwen3-Reranker-8B",
            "Qwen/Qwen3-VL-Reranker-8B",
            "BAAI/bge-reranker-v2-m3",
            "Pro/BAAI/bge-reranker-v2-m3",
            "netease-youdao/bce-reranker-base_v1",
            "jina-reranker-v2-base-multilingual",
            "rerank-multilingual-v3.0",
            "gte-rerank",
            "bge-re-rank-v2",
        ] {
            assert!(looks_like_rerank_model(positive), "应识别为重排模型: {positive}");
        }

        for negative in [
            "",
            "   ",
            "Qwen/Qwen3-VL-Embedding-8B",
            "BAAI/bge-m3",
            "deepseek-ai/DeepSeek-V3",
            "gpt-5",
        ] {
            assert!(!looks_like_rerank_model(negative), "不应识别为重排模型: {negative}");
        }
    }

    #[test]
    fn model_is_rerank_checks_kind_type_protocol_and_flag() {
        assert!(model_is_rerank(&json!({ "id": "x", "kind": "rerank" })));
        assert!(model_is_rerank(&json!({ "id": "x", "type": "Rerank" })));
        assert!(model_is_rerank(&json!({ "id": "x", "protocol": "rerank" })));
        assert!(model_is_rerank(&json!({ "id": "x", "supports_rerank": true })));
        assert!(!model_is_rerank(&json!({ "id": "x", "kind": "chat" })));
        assert!(!model_is_rerank(&json!({ "id": "x", "kind": "embedding" })));
    }
}
