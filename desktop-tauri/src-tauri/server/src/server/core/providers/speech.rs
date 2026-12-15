//! 语音合成（TTS）模型识别与候选过滤。
//!
//! 与 `embeddings` / `rerank` 同构的三件套：
//!   1. `model_is_speech`：目录条目是否声明为语音合成模型；
//!   2. `provider_model_is_speech`：某个提供商下的该模型是否配成语音合成协议；
//!   3. `speech_providers`：`/v1/audio/speech` 可用的候选提供商。
//!
//! **只有自定义提供商能承载语音合成**：插件契约里没有 `speech` 方法
//! （宿主无法代发），所以候选集只收自定义家。

use serde_json::Value;

use crate::server::core::custom_providers;

/// 判断一条目录模型记录是否属于语音合成模型。
pub fn model_is_speech(model: &Value) -> bool {
    model
        .get("kind")
        .or_else(|| model.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("speech"))
        || model.get("protocol").and_then(Value::as_str).is_some_and(|protocol| {
            custom_providers::is_speech_protocol(protocol)
        })
}

/// 判断某个提供商下的指定请求模型是否配置为语音合成协议。
pub fn provider_model_is_speech(provider: &str, requested: &str) -> bool {
    if custom_providers::is_custom_provider_id(provider) {
        return custom_providers::effective_protocol_for(provider, Some(requested))
            .as_deref()
            .is_some_and(custom_providers::is_speech_protocol);
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(model_is_speech)
}

/// 返回承载指定语音合成模型的可用提供商 ID 列表。
pub fn speech_providers(model: &str) -> Vec<String> {
    super::catalog::forwarding_providers(model)
        .into_iter()
        .filter(|provider| {
            custom_providers::is_custom_provider_id(provider)
                && provider_model_is_speech(provider, model)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_is_speech_recognizes_kind_and_protocol() {
        assert!(model_is_speech(&json!({ "kind": "speech" })));
        assert!(model_is_speech(&json!({ "protocol": "tts" })));
        assert!(model_is_speech(&json!({ "protocol": "gemini_tts" })));
        assert!(!model_is_speech(&json!({ "protocol": "chat_completions" })));
        assert!(!model_is_speech(&json!({ "kind": "chat" })));
    }
}
