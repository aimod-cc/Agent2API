//! 嵌入（Embedding）模型识别与候选过滤。
//!
//! 统一回答三件事：
//!   1. `looks_like_embedding_model`：常见嵌入模型 ID 的命名识别（排除 reranker）；
//!   2. `model_is_embedding` / `provider_model_is_embedding`：条目或渠道配置是否声明为嵌入模型；
//!   3. `embedding_providers`：`/v1/embeddings` 请求可使用的候选提供商。

use serde_json::Value;

use crate::server::core::custom_providers;

/// 根据模型 ID 启发式判断是否像嵌入（Embedding）模型。
///
/// 常见重排模型（如 `BAAI/bge-reranker-v2-m3`、`Qwen/Qwen3-Reranker-8B`）会显式排除。
pub fn looks_like_embedding_model(model_id: &str) -> bool {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let bare = trimmed
        .rsplit('/')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if bare.is_empty() || bare.contains("rerank") {
        return false;
    }
    if bare.contains("embedding") {
        return true;
    }
    if bare
        .split(['-', '_', '.', ':'])
        .any(|part| part == "embed")
    {
        return true;
    }
    bare.starts_with("bge-")
}

/// 判断一条目录模型记录是否属于嵌入模型。
pub fn model_is_embedding(model: &Value) -> bool {
    model
        .get("kind")
        .or_else(|| model.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("embedding"))
        || model
            .get("protocol")
            .and_then(Value::as_str)
            .is_some_and(|protocol| protocol.eq_ignore_ascii_case(custom_providers::PROTOCOL_EMBEDDINGS))
}

/// 判断某个提供商下的指定请求模型是否配置为嵌入模型。
pub fn provider_model_is_embedding(provider: &str, requested: &str) -> bool {
    if custom_providers::is_custom_provider_id(provider) {
        return custom_providers::effective_protocol_for(provider, Some(requested)).as_deref()
            == Some(custom_providers::PROTOCOL_EMBEDDINGS);
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(model_is_embedding)
}

/// 返回承载指定嵌入模型的可用提供商 ID 列表。
pub fn embedding_providers(model: &str) -> Vec<String> {
    super::catalog::forwarding_providers(model)
        .into_iter()
        .filter(|provider| {
            custom_providers::is_custom_provider_id(provider)
                && provider_model_is_embedding(provider, model)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn looks_like_embedding_model_matches_common_models_and_excludes_rerankers() {
        for positive in [
            "Qwen/Qwen3-VL-Embedding-8B",
            "Qwen/Qwen3-Embedding-8B",
            "BAAI/bge-m3",
            "BAAI/bge-large-zh-v1.5",
            "text-embedding-3-large",
            "nomic-embed-text:latest",
            "mxbai-embed-large",
            "netease-youdao/bce-embedding-base_v1",
            "snowflake-arctic-embed",
            "embed-english-v3.0",
            "embedding-3",
        ] {
            assert!(
                looks_like_embedding_model(positive),
                "应识别为嵌入模型: {positive}"
            );
        }

        for negative in [
            "",
            "   ",
            "BAAI/bge-reranker-v2-m3",
            "Qwen/Qwen3-Reranker-8B",
            "deepseek-ai/DeepSeek-V3",
            "claude-sonnet-4-5",
            "gpt-5",
        ] {
            assert!(
                !looks_like_embedding_model(negative),
                "不应识别为嵌入模型: {negative}"
            );
        }
    }

    #[test]
    fn model_is_embedding_checks_kind_type_and_protocol() {
        assert!(model_is_embedding(&json!({ "id": "x", "kind": "embedding" })));
        assert!(model_is_embedding(&json!({ "id": "x", "type": "Embedding" })));
        assert!(model_is_embedding(&json!({ "id": "x", "protocol": "embeddings" })));
        assert!(!model_is_embedding(&json!({ "id": "x", "kind": "chat" })));
        assert!(!model_is_embedding(&json!({ "id": "x", "kind": "image" })));
    }
}
