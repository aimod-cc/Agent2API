//! 模型测试的生图 / 图片编辑通道辅助：
//!   - 构造最小生图或参考图编辑请求（并规整/校验参考图与尺寸）
//!   - 将上游返回的图片结果归一化并写入内存短期下载缓存（`image_assets`），
//!     只向前端返回轻量的预览地址与元数据，避免把数 MB 的 base64 塞进测试响应或日志。

use std::sync::Arc;
use std::time::Duration;

use axum::http::HeaderMap;
use base64::Engine;
use serde_json::{json, Value};

use crate::server::core::providers::images::ImageOperation;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::errors::GatewayError;
use crate::server::ServerState;

use super::{image_assets, image_input, image_output, pipeline};

/// 生图测试留空时的默认提示词（简短中性，避免触发上游内容审查）。
pub(super) const DEFAULT_IMAGE_GENERATE_PROMPT: &str = "一只坐在窗台晒太阳的橘猫";
/// 图片编辑测试留空时的默认提示词。
pub(super) const DEFAULT_IMAGE_EDIT_PROMPT: &str = "把画面改成温暖的日落色调";
/// 生图/编辑单次测试总预算（异步出图、去水印与图片下载比对话慢得多）。
pub(super) const IMAGE_TEST_TIMEOUT: Duration = Duration::from_secs(180);
/// 测试弹窗单次允许携带的参考图上限。
const MAX_TEST_REFERENCE_IMAGES: usize = 4;

pub(super) struct FinalizedImages {
    pub images: Vec<Value>,
    pub reply: String,
    pub raw_response: Option<String>,
}

/// 解析测试弹窗可选尺寸：留空或 `auto` 表示不传 `size`（遵循各家默认）。
pub(super) fn parse_size(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let Some((w, h)) = trimmed.split_once('x').or_else(|| trimmed.split_once('X')) else {
        return Err("图片尺寸格式无效，请使用 auto 或 WIDTHxHEIGHT（例如 1024x1024）".to_string());
    };
    let (Ok(width), Ok(height)) = (w.trim().parse::<u32>(), h.trim().parse::<u32>()) else {
        return Err("图片尺寸必须为正整数（例如 1024x1024）".to_string());
    };
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err("图片尺寸边长必须在 1 到 8192 之间".to_string());
    }
    Ok(Some(format!("{width}x{height}")))
}

/// 构造生图 / 图片编辑的「日志脱敏请求体」与「实际转发请求体」。
pub(super) async fn build_request(
    operation: ImageOperation,
    model: &str,
    prompt: &str,
    size: Option<&str>,
    payload: &Value,
) -> Result<(Value, Value), String> {
    let mut request = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "response_format": "b64_json",
    });
    if let Some(size) = size {
        request["size"] = Value::String(size.to_string());
    }
    let mut log_request = request.clone();
    if operation == ImageOperation::Edit {
        let raw_images = payload
            .get("images")
            .and_then(Value::as_array)
            .filter(|items| !items.is_empty())
            .ok_or_else(|| "图片编辑测试需要至少上传 1 张参考图".to_string())?;
        if raw_images.len() > MAX_TEST_REFERENCE_IMAGES {
            return Err(format!("图片编辑测试最多支持 {MAX_TEST_REFERENCE_IMAGES} 张参考图"));
        }
        let mut normalized = Vec::with_capacity(raw_images.len());
        let mut log_images = Vec::with_capacity(raw_images.len());
        for item in raw_images {
            let link = match item {
                Value::String(text) => text.trim(),
                Value::Object(map) => map
                    .get("image_url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or(""),
                _ => "",
            };
            if link.is_empty() {
                return Err("参考图内容为空，请重新选择图片".to_string());
            }
            normalized.push(json!({ "image_url": link }));
            let summary = if link.starts_with("data:") {
                format!("[inline image, {} chars]", link.len())
            } else {
                link.to_string()
            };
            log_images.push(json!({ "image_url": summary }));
        }
        request["images"] = Value::Array(normalized);
        image_input::prepare(&mut request)
            .await
            .map_err(|error| error.message)?;
        log_request["images"] = Value::Array(log_images);
    }
    Ok((log_request, request))
}

fn format_label(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "JPEG",
        "image/webp" => "WebP",
        _ => "PNG",
    }
}

/// 将上游生图响应归一化为可预览的短期图片缓存条目与可读摘要。
pub(super) async fn finalize(
    state: &ServerState,
    operation: ImageOperation,
    request_body: &Value,
    raw_body: Value,
    telemetry: &Arc<RequestTelemetry>,
    proxy_override: Option<Option<&ResolvedProxy>>,
) -> Result<FinalizedImages, GatewayError> {
    let normalized = image_output::normalize_with_proxy(
        state,
        request_body,
        raw_body,
        &HeaderMap::new(),
        telemetry,
        proxy_override,
    )
    .await?;
    let items = normalized
        .get("data")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| GatewayError::with_status(502, "上游没有返回生成图片"))?;

    let mut files: Vec<(Vec<u8>, &'static str)> = Vec::with_capacity(items.len());
    let mut metadata: Vec<Value> = Vec::with_capacity(items.len());
    let mut desc_parts: Vec<String> = Vec::with_capacity(items.len());
    let mut revised_prompts: Vec<String> = Vec::new();

    for item in items {
        let encoded = item
            .get("b64_json")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| GatewayError::with_status(502, "上游响应缺少图片数据"))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| GatewayError::with_status(502, "上游返回的图片编码无效"))?;
        let (bytes, mime, width, height) = tokio::task::spawn_blocking(move || {
            let mime = image_input::mime_of(&bytes)?;
            let (width, height) = image_input::inspect_bytes(&bytes)?;
            Ok::<_, GatewayError>((bytes, mime, width, height))
        })
        .await
        .map_err(|_| GatewayError::with_status(500, "图片解析任务异常中止"))??;

        let mut entry = json!({
            "mime": mime,
            "width": width,
            "height": height,
        });
        if let Some(revised) = item
            .get("revised_prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            entry["revised_prompt"] = Value::String(revised.to_string());
            revised_prompts.push(revised.to_string());
        }
        desc_parts.push(format!("{width}×{height} {}", format_label(mime)));
        metadata.push(entry);
        files.push((bytes, mime));
    }

    let ids = image_assets::store(files)?;
    for (entry, id) in metadata.iter_mut().zip(ids) {
        entry["url"] = Value::String(format!("/api/models/test/images/{id}"));
        entry["id"] = Value::String(id);
    }

    let action = match operation {
        ImageOperation::Generate => "已生成",
        ImageOperation::Edit => "已完成编辑并生成",
    };
    let mut reply = format!(
        "{action} {} 张图片（{}）",
        metadata.len(),
        desc_parts.join("、")
    );
    if let Some(revised) = revised_prompts.first() {
        reply.push_str("\n改写提示词：");
        reply.push_str(revised);
    }

    let mut log_body = json!({
        "created": normalized.get("created"),
        "data": metadata,
    });
    for field in [
        "usage",
        "points_consumed",
        "size",
        "quality",
        "output_format",
    ] {
        if let Some(value) = normalized.get(field).filter(|value| !value.is_null()) {
            log_body[field] = value.clone();
        }
    }
    let raw_response = pipeline::capture_raw_json(&log_body);

    Ok(FinalizedImages {
        images: metadata,
        reply,
        raw_response,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_accepts_auto_and_dimensions() {
        assert_eq!(parse_size("").unwrap(), None);
        assert_eq!(parse_size("auto").unwrap(), None);
        assert_eq!(parse_size("AUTO").unwrap(), None);
        assert_eq!(parse_size("1024x1024").unwrap(), Some("1024x1024".into()));
        assert_eq!(parse_size("1024X1536").unwrap(), Some("1024x1536".into()));
        assert!(parse_size("0x1024").is_err());
        assert!(parse_size("9000x1024").is_err());
        assert!(parse_size("1024").is_err());
    }
}
