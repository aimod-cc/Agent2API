//! 视频生成模型识别与插件能力路由（与 images.rs 同层；只提供通用协议，不含厂商逻辑）。
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VideoOperation {
    Generate,
    Retrieve,
}

impl VideoOperation {
    pub fn method(self) -> &'static str {
        match self {
            Self::Generate => "videos.generate",
            Self::Retrieve => "videos.retrieve",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Generate => "视频生成",
            Self::Retrieve => "视频任务查询",
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::Generate => "/v1/videos",
            Self::Retrieve => "/v1/videos/{id}",
        }
    }
}

pub fn model_is_video(model: &Value) -> bool {
    model
        .get("kind")
        .or_else(|| model.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("video"))
        || model
            .get("supports_video_generation")
            .and_then(Value::as_bool)
            == Some(true)
        || model
            .get("supports_image_to_video")
            .and_then(Value::as_bool)
            == Some(true)
        || model
            .get("output_modalities")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("video")))
}

pub fn provider_model_is_video(provider: &str, requested: &str) -> bool {
    if crate::server::core::custom_providers::is_custom_provider_id(provider) {
        return false;
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(model_is_video)
}

pub fn provider_model_supports_video(provider: &str, requested: &str) -> bool {
    super::adapter::adapter_by_id(provider)
        .is_some_and(|adapter| adapter.supports_video_generation())
        && provider_model_is_video(provider, requested)
}

pub fn video_providers(model: &str) -> Vec<String> {
    super::catalog::forwarding_providers(model)
        .into_iter()
        .filter(|provider| provider_model_supports_video(provider, model))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_video_models_by_kind_or_capability() {
        assert!(model_is_video(&json!({ "id": "v1", "kind": "video" })));
        assert!(model_is_video(&json!({ "id": "v2", "supports_video_generation": true })));
        assert!(model_is_video(&json!({ "id": "v3", "output_modalities": ["video"] })));
        assert!(!model_is_video(&json!({ "id": "c1", "kind": "chat" })));
        assert!(!model_is_video(&json!({ "id": "i1", "kind": "image" })));
    }
}
