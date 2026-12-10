//! 官方 `agy` 请求内容前置防护与坏图熔断记忆：
//! 1. 过滤并拒绝不兼容桥接模式的 `Orchestrator` 系列模型，引导改用对应底层模型；
//! 2. 将 `session/prompt` 返回的 `Invalid prompt` 精准归为 400 `invalid_prompt`（不重试、不换号、不冷却账号）；
//! 3. 当报错指明某张图片无法被官方 `agy` 解码时，按内容摘要记住该坏图（上限 256 张），
//!    后续同一对话再次携带该坏图时自动替换为文字说明，避免整段长对话被单张坏图彻底卡死。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use agent2api_provider_protocol as proto;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::acp_proto::AcpRpcError;

const UNDECODABLE_IMAGE_CAP: usize = 256;

fn undecodable_store() -> &'static Mutex<VecDeque<String>> {
    static STORE: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn digest_image_data(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

fn remember_undecodable_digest(digest: String) {
    let Ok(mut queue) = undecodable_store().lock() else {
        return;
    };
    if let Some(pos) = queue.iter().position(|item| item == &digest) {
        queue.remove(pos);
    }
    queue.push_back(digest);
    while queue.len() > UNDECODABLE_IMAGE_CAP {
        queue.pop_front();
    }
}

fn is_undecodable_digest(digest: &str) -> bool {
    undecodable_store()
        .lock()
        .map(|queue| queue.iter().any(|item| item == digest))
        .unwrap_or(false)
}

#[cfg(test)]
fn clear_undecodable_store() {
    if let Ok(mut queue) = undecodable_store().lock() {
        queue.clear();
    }
}

/// 在发送 `session/prompt` 前，把已确认无法被 `agy` 解码的坏图替换为文字说明。
/// 仅作用于发送给 `agy` 的即时分片，不改动会话历史哈希，不影响现有会话续接。
pub(super) fn leave_out_undecodable(parts: &mut [Value]) -> usize {
    let has_any_recorded = undecodable_store()
        .lock()
        .map(|q| !q.is_empty())
        .unwrap_or(false);
    if !has_any_recorded {
        return 0;
    }
    let mut replaced = 0usize;
    for part in parts.iter_mut() {
        if part["type"].as_str() != Some("image") {
            continue;
        }
        let Some(data) = part["data"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let key = digest_image_data(data);
        if is_undecodable_digest(&key) {
            let mime = part["mimeType"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("image");
            *part = json!({
                "type": "text",
                "text": format!("[An image ({mime}) was here; agy could not decode it, so it was left out]"),
            });
            replaced += 1;
        }
    }
    replaced
}

fn invalid_prompt_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\bInvalid prompt:\s").expect("valid"))
}

fn undecodable_image_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\bprompt\[(\d+)\]: image: invalid (image/[\w.+-]+) payload\b").expect("valid")
    })
}

fn build_invalid_prompt_error(message: String) -> proto::WireError {
    proto::WireError::with_code(
        message,
        format!(
            "provider_http:{}",
            json!({ "status": 400, "code": "invalid_prompt" })
        ),
    )
}

/// 识别 `agy` 在 `session/prompt` 阶段返回的 `Invalid prompt: ...` 拒绝。
/// 命中时返回 400 `invalid_prompt`（硬停止：不重试、不换号、不冷却账号），
/// 若指明了无法解码的图片则顺带记下其摘要供后续请求自动跳过。
pub(super) fn classify_prompt_refusal(
    rpc_err: &AcpRpcError,
    sent_parts: &[Value],
) -> Option<proto::WireError> {
    let extra = rpc_err
        .data
        .as_ref()
        .map(|d| d.to_string())
        .unwrap_or_default();
    let said = if extra.is_empty() {
        rpc_err.message.clone()
    } else {
        format!("{} {}", rpc_err.message, extra)
    };
    if !invalid_prompt_re().is_match(&said) {
        return None;
    }

    if let Some(caps) = undecodable_image_re().captures(&said) {
        let idx = caps.get(1).and_then(|m| m.as_str().parse::<usize>().ok());
        let mime = caps
            .get(2)
            .map(|m| m.as_str())
            .unwrap_or("image");
        let matched = idx
            .and_then(|i| sent_parts.get(i))
            .filter(|part| {
                part["type"].as_str() == Some("image")
                    && part["data"].as_str().is_some_and(|s| !s.is_empty())
            })
            .or_else(|| {
                let mut same_mime = sent_parts.iter().filter(|part| {
                    part["type"].as_str() == Some("image")
                        && part["mimeType"].as_str() == Some(mime)
                        && part["data"].as_str().is_some_and(|s| !s.is_empty())
                });
                let first = same_mime.next()?;
                same_mime.next().is_none().then_some(first)
            });
        if let Some(img) = matched {
            if let Some(data) = img["data"].as_str() {
                remember_undecodable_digest(digest_image_data(data));
            }
            let display_mime = img["mimeType"].as_str().unwrap_or(mime);
            return Some(build_invalid_prompt_error(format!(
                "官方 Antigravity CLI 无法解析请求中的图片（{display_mime}），继续原样重发仍会被拒绝；系统已记住该图片，下一次发送时会自动将其略过并保留文字占位，你也可以将图片重新保存为标准 PNG/JPEG 后再发"
            )));
        }
    }

    Some(build_invalid_prompt_error(
        "官方 Antigravity CLI 拒绝了本次请求内容（输入格式或附件无效），继续原样重发仍会失败，请调整输入内容或开启新对话后重试"
            .to_string(),
    ))
}

/// 判断是否为 `agy` 的 Orchestrator 系列模型（依赖 CLI 内置文件与命令工具，桥接模式下不可用）。
pub(super) fn is_orchestrator_model(model: &str) -> bool {
    model.trim().to_ascii_lowercase().contains("orchestrator")
}

/// 为被拦截的 Orchestrator 模型给出对应的基础规划模型名称。
pub(super) fn orchestrator_planner(model: &str) -> &'static str {
    let lower = model.trim().to_ascii_lowercase();
    if lower.contains("argon") || lower.contains("g1-pro") {
        "gemini-4-argon"
    } else if lower.contains("neon") {
        "gemini-4-neon"
    } else {
        "gemini-4-carbon"
    }
}

pub(super) fn orchestrator_refusal_error(model: &str) -> proto::WireError {
    let planner = orchestrator_planner(model);
    build_invalid_prompt_error(format!(
        "Antigravity 官方 CLI 桥接模式不提供 Orchestrator 系列模型（{model} 依赖内置文件和终端工具，桥接下无法生效）；请改用对应的基础模型 {planner}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_undecodable_image_and_leaves_it_out_on_next_prompt() {
        clear_undecodable_store();
        let mut parts = vec![
            json!({ "type": "text", "text": "describe this" }),
            json!({ "type": "image", "mimeType": "image/jpeg", "data": "BADJPEGDATA123" }),
        ];
        let rpc_err = AcpRpcError {
            code: -32602,
            message: "Invalid prompt: prompt[1]: image: invalid image/jpeg payload: missing 0xff00 sequence".into(),
            data: None,
        };
        let wire = classify_prompt_refusal(&rpc_err, &parts).expect("should classify");
        assert!(wire.code.as_deref().unwrap_or("").contains("\"status\":400"));
        assert!(wire.code.as_deref().unwrap_or("").contains("\"code\":\"invalid_prompt\""));
        assert!(wire.message.contains("image/jpeg"));

        let replaced = leave_out_undecodable(&mut parts);
        assert_eq!(replaced, 1);
        assert_eq!(parts[1]["type"], "text");
        assert!(parts[1]["text"]
            .as_str()
            .unwrap_or("")
            .contains("image/jpeg"));
    }

    #[test]
    fn falls_back_to_sole_matching_mime_when_index_shifts() {
        clear_undecodable_store();
        let mut parts = vec![
            json!({ "type": "text", "text": "hello" }),
            json!({ "type": "image", "mimeType": "image/png", "data": "GOODPNG" }),
            json!({ "type": "image", "mimeType": "image/jpeg", "data": "BADJPEGSHIFTED" }),
        ];
        let rpc_err = AcpRpcError {
            code: -32602,
            message: "Invalid prompt: prompt[9]: image: invalid image/jpeg payload: corrupt".into(),
            data: None,
        };
        let wire = classify_prompt_refusal(&rpc_err, &parts).expect("should classify");
        assert!(wire.code.as_deref().unwrap_or("").contains("invalid_prompt"));

        let replaced = leave_out_undecodable(&mut parts);
        assert_eq!(replaced, 1);
        assert_eq!(parts[1]["type"], "image");
        assert_eq!(parts[2]["type"], "text");
    }

    #[test]
    fn classifies_non_image_invalid_prompt_without_recording() {
        clear_undecodable_store();
        let parts = vec![json!({ "type": "text", "text": "bad payload" })];
        let rpc_err = AcpRpcError {
            code: -32602,
            message: "Invalid prompt: empty content block".into(),
            data: None,
        };
        let wire = classify_prompt_refusal(&rpc_err, &parts).expect("should classify");
        assert!(wire.code.as_deref().unwrap_or("").contains("\"status\":400"));
        assert!(wire.code.as_deref().unwrap_or("").contains("invalid_prompt"));
    }

    #[test]
    fn identifies_orchestrator_models_and_maps_planners() {
        assert!(is_orchestrator_model("gemini-pro-orchestrator"));
        assert!(is_orchestrator_model("gemini-pro-orchestrator-neon"));
        assert!(is_orchestrator_model("gemini-pro-orchestrator-argon"));
        assert!(!is_orchestrator_model("gemini-4-neon"));

        assert_eq!(orchestrator_planner("gemini-pro-orchestrator-neon"), "gemini-4-neon");
        assert_eq!(orchestrator_planner("gemini-pro-orchestrator-argon"), "gemini-4-argon");
        assert_eq!(orchestrator_planner("gemini-pro-orchestrator-g1-pro"), "gemini-4-argon");
        assert_eq!(orchestrator_planner("gemini-pro-orchestrator"), "gemini-4-carbon");
    }
}
