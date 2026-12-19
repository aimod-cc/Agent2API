//! Claude Code Auto mode 服务器端安全检查配置端点：`GET/PUT /api/safeguards`。
//!
//! 默认关闭；开启并指定 `classifierModel` 后，网关会对携带 `safeguards` 的
//! Anthropic `/v1/messages`（含 `/claude-desktop/v1/messages`）请求执行服务器端
//! 危险工具调用评估，并把 `safeguard_results` 注入响应（非流式顶层 / 流式 `message_delta.delta`）。

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Map, Value};

use crate::server::config::parse::int_in_range;
use crate::server::config::safeguards::{
    self, SafeguardsPatch, MAX_TIMEOUT_SECS, MIN_TIMEOUT_SECS,
};
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::ServerState;

/// GET /api/safeguards —— 读取当前 Claude Code Auto mode 安全检查配置
pub async fn get_safeguards(State(_state): State<ServerState>) -> Response {
    ok_json(state_json())
}

/// PUT /api/safeguards —— 部分更新 `{enabled?: bool, classifierModel?: string, timeoutSecs?: 5~120}`
pub async fn put_safeguards(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let Some(object) = payload.as_object() else {
        return errors::management_error(400, "请求体必须是 JSON 对象");
    };
    let patch = match patch_from(object) {
        Ok(patch) => patch,
        Err(message) => return errors::management_error(400, message),
    };
    if patch.is_empty() {
        return ok_json(state_json());
    }
    if !safeguards::save_patch(patch.clone()) {
        logging::log("[Config]", "⚠️  Auto mode 安全检查设置写入配置失败，本次运行内仍生效");
    }
    logging::log("[Config]", &change_note(&patch));
    ok_json(state_json())
}

fn patch_from(object: &Map<String, Value>) -> Result<SafeguardsPatch, String> {
    let mut patch = SafeguardsPatch::default();
    if let Some(value) = object.get("enabled") {
        let Some(enabled) = value.as_bool() else {
            return Err("enabled 必须是 true 或 false".to_string());
        };
        patch.enabled = Some(enabled);
    }
    if let Some(value) = object.get("classifierModel") {
        let Some(raw) = value.as_str() else {
            return Err("classifierModel 必须是字符串".to_string());
        };
        patch.classifier_model = Some(safeguards::validate_classifier_model(raw)?);
    }
    if let Some(value) = object.get("timeoutSecs") {
        let Some(secs) = int_in_range(value, MIN_TIMEOUT_SECS as i64, MAX_TIMEOUT_SECS as i64) else {
            return Err(format!(
                "timeoutSecs 必须是 {MIN_TIMEOUT_SECS}~{MAX_TIMEOUT_SECS} 的整数"
            ));
        };
        patch.timeout_secs = Some(secs as u64);
    }
    Ok(patch)
}

fn change_note(patch: &SafeguardsPatch) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(enabled) = patch.enabled {
        parts.push(if enabled {
            "Claude Code Auto mode 安全检查已开启".to_string()
        } else {
            "Claude Code Auto mode 安全检查已关闭".to_string()
        });
    }
    if let Some(model) = &patch.classifier_model {
        if model.is_empty() {
            parts.push("分类器模型已清空".to_string());
        } else {
            parts.push(format!("分类器模型已设为 {model}"));
        }
    }
    if let Some(secs) = patch.timeout_secs {
        parts.push(format!("安全检查超时已设为 {secs}s"));
    }
    parts.join(" / ")
}

fn state_json() -> Value {
    let current = safeguards::current();
    json!({
        "enabled": current.enabled,
        "classifierModel": current.classifier_model,
        "timeoutSecs": current.timeout_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_partial_updates_and_trims_model() {
        let body = json!({
            "enabled": true,
            "classifierModel": "  claude-haiku-4-5  ",
            "timeoutSecs": 30.0
        });
        let patch = patch_from(body.as_object().unwrap()).unwrap();
        assert_eq!(patch.enabled, Some(true));
        assert_eq!(patch.classifier_model.as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(patch.timeout_secs, Some(30));
    }

    #[test]
    fn rejects_null_and_invalid_ranges() {
        let bad_bool = json!({ "enabled": null });
        assert!(patch_from(bad_bool.as_object().unwrap()).is_err());

        let bad_model = json!({ "classifierModel": 123 });
        assert!(patch_from(bad_model.as_object().unwrap()).is_err());

        let bad_timeout = json!({ "timeoutSecs": 2 });
        assert!(patch_from(bad_timeout.as_object().unwrap()).is_err());
    }

    #[test]
    fn empty_object_produces_empty_patch() {
        let body = json!({});
        let patch = patch_from(body.as_object().unwrap()).unwrap();
        assert!(patch.is_empty());
    }
}
