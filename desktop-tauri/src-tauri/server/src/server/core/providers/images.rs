//! 可选 Images 扩展的过线形态；与插件 SDK 的 images 模块保持一致。

use serde::Deserialize;
use serde_json::Value;

pub const CAPABILITIES_METHOD: &str = "images.capabilities";
pub const GENERATE_METHOD: &str = "images.generate";
pub const EDIT_METHOD: &str = "images.edit";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageOperation {
    Generate,
    Edit,
}

impl ImageOperation {
    pub fn method(self) -> &'static str {
        match self {
            Self::Generate => GENERATE_METHOD,
            Self::Edit => EDIT_METHOD,
        }
    }

    pub fn tool(self) -> &'static str {
        match self {
            Self::Generate => "generate_images",
            Self::Edit => "edit_images",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Generate => "图片生成",
            Self::Edit => "图片编辑",
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::Generate => "/v1/images/generations",
            Self::Edit => "/v1/images/edits",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageResponseKind {
    Openai,
    Gemini,
    ModelscopeAsync,
    /// WorkBuddy：`{code, msg, data:{data:[…], usage:{credit}}}` 一层信封。
    Workbuddy,
    /// 豆包工作：出图是对话流里的一次 agent 任务（SSE 的 `gen_image_block`），
    /// 带水印的预览与**无水印原图**都在流里（后者在 `rich_media_layout_block`），
    /// 流里没给才去调官方去水印接口。见 `core/upstream/images.rs` 的 `doubao_body`。
    Doubao,
}

#[derive(Deserialize)]
pub struct ImageRequestPlan {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
    pub response: ImageResponseKind,
}

fn explicit_image_generation(model: &Value) -> Option<bool> {
    model
        .get(crate::server::core::capability::KEY_SUPPORTS_IMAGE_GENERATION)
        .or_else(|| model.get("supports_image_generation"))
        .and_then(Value::as_bool)
}

fn explicit_image_editing(model: &Value) -> Option<bool> {
    model
        .get(crate::server::core::capability::KEY_SUPPORTS_IMAGE_EDITING)
        .or_else(|| model.get("supports_image_editing"))
        .and_then(Value::as_bool)
}

pub fn model_is_image(model: &Value) -> bool {
    explicit_image_generation(model) == Some(true)
        || explicit_image_editing(model) == Some(true)
        || model
            .get("kind")
            .or_else(|| model.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("image"))
        || model
            .get("output_modalities")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("image")))
        || model
            .get("protocol")
            .and_then(Value::as_str)
            .is_some_and(|protocol| {
                protocol.eq_ignore_ascii_case(crate::server::core::custom_providers::PROTOCOL_IMAGES)
                    || protocol.eq_ignore_ascii_case(crate::server::core::custom_providers::PROTOCOL_IMAGES_EDITS)
            })
}

/// 该条目是否**只能改图、不能生图**。
///
/// `images_edits` 协议只走 /v1/images/edits：把它算成「可生图」会让模型列表、
/// 生图入口与测试入口都以为它能出图，直到转发层才被拒。
pub fn model_is_edit_only(model: &Value) -> bool {
    if model
        .get("protocol")
        .and_then(Value::as_str)
        .is_some_and(|protocol| {
            protocol.eq_ignore_ascii_case(crate::server::core::custom_providers::PROTOCOL_IMAGES_EDITS)
        })
    {
        return true;
    }
    // 能力位形态：显式「不可生图、可改图」也是只改图。
    model.get("supports_image_generation").and_then(Value::as_bool) == Some(false)
        && model.get("supports_image_editing").and_then(Value::as_bool) == Some(true)
}

pub fn provider_model_is_image(provider: &str, requested: &str) -> bool {
    if crate::server::core::custom_providers::is_custom_provider_id(provider) {
        return crate::server::core::custom_providers::effective_protocol_for(
            provider,
            Some(requested),
        )
        .as_deref()
            .is_some_and(|protocol| {
                protocol == crate::server::core::custom_providers::PROTOCOL_IMAGES
                    || protocol == crate::server::core::custom_providers::PROTOCOL_IMAGES_EDITS
            });
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(model_is_image)
}

pub fn operation_providers(model: &str, operation: ImageOperation) -> Vec<String> {
    super::catalog::forwarding_providers(model)
        .into_iter()
        .filter(|provider| {
            if crate::server::core::custom_providers::is_custom_provider_id(provider) {
                // 自定义家：能力按协议分（images 可生可改、images_edits 只改）。
                return provider_model_supports_operation(provider, model, operation);
            }
            if !super::adapter::adapter_by_id(provider).is_some_and(|adapter| match operation {
                ImageOperation::Generate => adapter.supports_image_generation(),
                ImageOperation::Edit => adapter.supports_image_editing(),
            }) {
                return false;
            }
            let wire = super::catalog::wire_target_for_provider(model, provider, None);
            super::catalog::manifest_for_provider(provider)
                .iter()
                .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
                .is_some_and(|item| match operation {
                    ImageOperation::Generate => provider_model_supports_generation(provider, item),
                    ImageOperation::Edit => provider_model_supports_editing(provider, item),
                })
        })
        .collect()
}

pub fn provider_model_supports_generation(provider: &str, model: &Value) -> bool {
    if explicit_image_generation(model) == Some(false) || !model_is_image(model) {
        return false;
    }
    // 协议说了算（与「这是不是自定义家」无关）：`images_edits` 只改图，
    // 不能生图 —— 这条口径对所有提供商一致，否则模型列表与生图入口会分叉。
    if model_is_edit_only(model) {
        return false;
    }
    if crate::server::core::custom_providers::is_custom_provider_id(provider) {
        return true;
    }
    super::adapter::adapter_by_id(provider)
        .is_some_and(|adapter| adapter.supports_image_generation())
}

pub fn provider_model_supports_editing(provider: &str, model: &Value) -> bool {
    if explicit_image_editing(model) == Some(false) || !model_is_image(model) {
        return false;
    }
    if crate::server::core::custom_providers::is_custom_provider_id(provider) {
        // 自定义家：协议说了算 —— `images` 与 `images_edits` 都能改图。
        return true;
    }
    super::adapter::adapter_by_id(provider)
        .is_some_and(|adapter| adapter.supports_image_editing())
}

pub fn provider_model_supports_operation(
    provider: &str,
    requested: &str,
    operation: ImageOperation,
) -> bool {
    if crate::server::core::custom_providers::is_custom_provider_id(provider) {
        // 自定义家：协议说了算 —— `images` 可生可改，`images_edits` 只改。
        let protocol = crate::server::core::custom_providers::effective_protocol_for(
            provider,
            Some(requested),
        );
        return match protocol.as_deref() {
            Some(crate::server::core::custom_providers::PROTOCOL_IMAGES) => true,
            Some(crate::server::core::custom_providers::PROTOCOL_IMAGES_EDITS) => {
                operation == ImageOperation::Edit
            }
            _ => false,
        };
    }
    let wire = super::catalog::wire_target_for_provider(requested, provider, None);
    super::catalog::manifest_for_provider(provider)
        .iter()
        .find(|item| super::super::models::model_id(item).eq_ignore_ascii_case(&wire.model))
        .is_some_and(|item| match operation {
            ImageOperation::Generate => provider_model_supports_generation(provider, item),
            ImageOperation::Edit => provider_model_supports_editing(provider, item),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_is_image_recognizes_kind_modalities_and_images_protocol() {
        assert!(model_is_image(&json!({ "kind": "image" })));
        assert!(model_is_image(&json!({ "output_modalities": ["image"] })));
        assert!(model_is_image(&json!({ "protocol": "images" })));
        assert!(model_is_image(&json!({ "protocol": "images_edits" })));
        assert!(!model_is_image(&json!({ "protocol": "chat_completions" })));
        assert!(!model_is_image(&json!({ "kind": "chat" })));
    }

    #[test]
    fn images_edits_protocol_is_edit_only() {
        let edit_only = json!({ "protocol": "images_edits" });
        assert!(model_is_edit_only(&edit_only));
        assert!(!model_is_edit_only(&json!({ "protocol": "images" })));
        // supports_image_generation=false + supports_image_editing=true 也算「只改图」
        assert!(model_is_edit_only(&json!({
            "supports_image_generation": false,
            "supports_image_editing": true
        })));
    }

    #[test]
    fn images_edits_protocol_blocks_generation_regardless_of_provider() {
        // `images_edits` 协议：不能生图 —— 这条判定在「是不是自定义家」之前，
        // 所以与提供商是否注册无关（否则模型列表与生图入口会分叉）。
        let edit_only = json!({ "protocol": "images_edits" });
        assert!(model_is_edit_only(&edit_only));
        assert!(!provider_model_supports_generation("custom-x", &edit_only));
        assert!(!provider_model_supports_generation("workbuddy", &edit_only));
        // `images` 协议不是只改图。
        assert!(!model_is_edit_only(&json!({ "protocol": "images" })));
    }
}
