//! 本机直连请求详情的按需对话原文预览（不落库，按 `agent_id` 委派给对应已安装的采集插件）。

use serde_json::{json, Value};

use crate::server::request_stats::LocalDirectRef;

use super::{manifest, roots, sandbox, settings};

#[derive(Debug)]
pub struct PreviewError {
    pub status: u16,
    pub message: String,
}

impl PreviewError {
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: 404,
            message: msg.into(),
        }
    }
}

/// 按需调用对应采集插件的 `collector.preview` 读取并格式化本机对话原文（不落库）。
pub fn build_live_preview(reference: &LocalDirectRef) -> Result<Value, PreviewError> {
    let cfg = settings::load();
    let custom_paths = cfg.custom_paths_for(&reference.agent_id).to_vec();
    build_live_preview_with_custom_paths(reference, &custom_paths)
}

/// 使用显式传入的自定义目录列表执行实时原文预览（供桌面端远端模式不依赖本机数据库复用）。
pub fn build_live_preview_with_custom_paths(
    reference: &LocalDirectRef,
    custom_paths: &[String],
) -> Result<Value, PreviewError> {
    let Some(pack) = manifest::find_by_collector_id(&reference.agent_id) else {
        return Err(PreviewError::not_found(format!(
            "未安装「{}」本机采集插件，请先在「插件 → 本机采集」中安装后再预览对话原文",
            reference.agent_id
        )));
    };
    let resolved = roots::discover_for_manifest(&pack.allowed_roots, custom_paths);

    let wasm_path = manifest::pack_wasm_path(&pack);
    let wasm_manifest = manifest::pack_wasm_manifest(&pack);
    let params = json!({
        "reference": reference,
        "roots": resolved.primary,
        "auxiliaryRoots": resolved.auxiliary,
    });

    let result = sandbox::invoke_collector(
        &wasm_path,
        &wasm_manifest,
        &resolved.guard,
        "collector.preview",
        params,
        sandbox::PREVIEW_FUEL_BUDGET,
    )
    .map_err(PreviewError::not_found)?;

    let request_body = match result.get("requestBody") {
        Some(Value::String(s)) => s.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => json!({ "messages": [] }).to_string(),
    };
    let response_body = match result.get("responseBody") {
        Some(Value::String(s)) => s.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => json!({ "choices": [] }).to_string(),
    };
    let truncated = result
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source_file = result
        .get("sourceFile")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| reference.transcript_path.clone());

    Ok(json!({
        "id": reference.request_id,
        "requestBody": request_body,
        "responseBody": response_body,
        "truncated": truncated,
        "liveLocal": true,
        "sourceFile": source_file,
        "conversationId": reference.conversation_id,
        "conversationTitle": reference.conversation_title,
        "workspaceUri": reference.workspace_uri,
        "stepIndex": reference.step_index,
    }))
}
