//! Claude Code Auto mode 服务器端安全检查（`safeguards` / `safeguard_results`）。
//!
//! 轻量实现原则：
//! - 默认关闭（`config::safeguards::current().enabled == false` 时热路径零开销）；
//! - 仅对携带 `safeguards: [{ type: "dangerous_tool_use", ... }]` 的 Anthropic
//!   `/v1/messages`（含 `/claude-desktop/v1/messages`）请求生效；
//! - 上游转发前剥离请求体顶层 `safeguards` 及 `anthropic-beta` 中的
//!   `dangerous-tool-use-2026-09-03`（保留其他 beta 标记）；
//! - 响应返回前调用配置的 `classifierModel` 评估所有 `tool_use`，遵循 fail-closed：
//!   任何超时、上游异常、畸形 JSON、参数超限或缺失判定都不会默认放行（`not_flagged`）。

mod prompt;
mod sse;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::header::{HeaderName, HeaderValue};
use axum::http::HeaderMap;
use futures::Stream;
use serde_json::{json, Map, Value};

use crate::server::config::safeguards::{self, SafeguardsSettings};
use crate::server::core::key_scope::{self, KeyScope};
use crate::server::core::upstream::native::NativeBody;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest, UpstreamService};
use crate::server::logging;

pub use prompt::{build_bounded_transcript, parse_classifier_verdicts};
pub use sse::inject_safeguard_into_message_delta;

use prompt::{
    available_result, build_classifier_user_prompt, fail_closed_map, unsupported_result,
    CLASSIFIER_SYSTEM_PROMPT, MAX_PENDING_TOOL_CALLS_BYTES, REASON_TOOL_INPUT_TOO_LARGE,
};
use sse::{collect_chat_sse_text, extract_text_from_chat_json};

pub const BETA_FLAG: &str = "dangerous-tool-use-2026-09-03";
pub const SAFEGUARD_TYPE: &str = "dangerous_tool_use";

#[derive(Clone, Debug, PartialEq)]
pub struct ToolUseCall {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub malformed_input: bool,
}

#[derive(Clone)]
pub struct SafeguardPlan {
    settings: Arc<SafeguardsSettings>,
    transcript: String,
    classifier_context: Option<Value>,
    upstream: UpstreamService,
    key_scope: Option<KeyScope>,
}

/// 若全局开关开启且请求携带 `dangerous_tool_use` safeguard：
/// 1. 在原地剥离 `raw["safeguards"]` 与 `anthropic-beta` 中的 `dangerous-tool-use-2026-09-03`；
/// 2. 返回本次请求的 [`SafeguardPlan`]，供响应返回前评估并注入 `safeguard_results`。
pub fn prepare_request(
    raw: &mut Value,
    headers: &mut HeaderMap,
    upstream: UpstreamService,
    key_scope: Option<KeyScope>,
) -> Option<SafeguardPlan> {
    let settings = safeguards::current();
    if !settings.enabled {
        return None;
    }
    let classifier_context = extract_dangerous_tool_use_context(raw)?;
    let transcript = build_bounded_transcript(raw.get("messages"));
    if let Some(obj) = raw.as_object_mut() {
        obj.remove("safeguards");
    }
    strip_safeguard_beta_header(headers);
    Some(SafeguardPlan {
        settings,
        transcript,
        classifier_context,
        upstream,
        key_scope,
    })
}

fn extract_dangerous_tool_use_context(raw: &Value) -> Option<Option<Value>> {
    let items = raw.get("safeguards")?.as_array()?;
    let matched = items.iter().find(|item| {
        item.get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind == SAFEGUARD_TYPE)
    })?;
    Some(matched.get("classifier_context").cloned())
}

/// 仅从 `anthropic-beta` 头中剥离 `dangerous-tool-use-2026-09-03`，保留其余 beta 标记。
pub fn strip_safeguard_beta_header(headers: &mut HeaderMap) {
    let beta_name = HeaderName::from_static("anthropic-beta");
    let mut kept_tokens: Vec<String> = Vec::new();
    let mut saw_header = false;
    for value in headers.get_all(&beta_name) {
        saw_header = true;
        if let Ok(text) = value.to_str() {
            for token in text.split(',') {
                let trimmed = token.trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(BETA_FLAG) {
                    kept_tokens.push(trimmed.to_string());
                }
            }
        }
    }
    if !saw_header {
        return;
    }
    headers.remove(&beta_name);
    if !kept_tokens.is_empty() {
        if let Ok(joined) = HeaderValue::from_str(&kept_tokens.join(",")) {
            headers.insert(beta_name, joined);
        }
    }
}

pub fn extract_tool_uses_from_message(message: &Value) -> Vec<ToolUseCall> {
    let Some(blocks) = message.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let id = block
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let name = block
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
        calls.push(ToolUseCall {
            id,
            name,
            input,
            malformed_input: false,
        });
    }
    calls
}

impl SafeguardPlan {
    pub async fn evaluate(&self, tool_uses: &[ToolUseCall]) -> Value {
        let classifier_model = self.settings.classifier_model.trim();
        if classifier_model.is_empty() {
            return unsupported_result();
        }
        if !key_scope::allows_model_or_group(self.key_scope.as_ref(), classifier_model) {
            return unsupported_result();
        }
        if tool_uses.is_empty() {
            return available_result(Map::new());
        }

        let valid_calls: Vec<&ToolUseCall> = tool_uses
            .iter()
            .filter(|call| !call.malformed_input)
            .collect();
        if valid_calls.is_empty() {
            return available_result(fail_closed_map(tool_uses, "malformed_tool_input"));
        }

        let user_prompt = match build_classifier_user_prompt(
            self.classifier_context.as_ref(),
            &self.transcript,
            &valid_calls,
        ) {
            Ok(text) => text,
            Err(REASON_TOOL_INPUT_TOO_LARGE) => {
                logging::verbose(
                    "[Safeguards]",
                    &format!(
                        "待评估工具调用参数超过上限（>{MAX_PENDING_TOOL_CALLS_BYTES} 字节），已按 fail-closed 返回 unavailable"
                    ),
                );
                return available_result(fail_closed_map(tool_uses, REASON_TOOL_INPUT_TOO_LARGE));
            }
            Err(reason) => {
                return available_result(fail_closed_map(tool_uses, reason));
            }
        };

        let body = json!({
            "model": classifier_model,
            "stream": false,
            "temperature": 0,
            "max_tokens": 1024,
            "messages": [
                { "role": "system", "content": CLASSIFIER_SYSTEM_PROMPT },
                { "role": "user", "content": user_prompt }
            ]
        });

        let request = ForwardRequest {
            body,
            stream: false,
            dedupe_key: String::new(),
            client_headers: HeaderMap::new(),
            telemetry: Arc::new(RequestTelemetry::new()),
            allowed_providers: self.key_scope.clone(),
            pinned_account: None,
            ignore_model_gate: false,
            proxy_override: None,
        };

        let timeout = Duration::from_secs(self.settings.timeout_secs);
        // 使用 forward_assistant（preserve_system_prompt = true），防止全局或渠道系统提示词改写覆盖分类器指令。
        let outcome = match tokio::time::timeout(
            timeout,
            Box::pin(self.upstream.forward_assistant(request)),
        )
        .await
        {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(err)) => {
                logging::verbose(
                    "[Safeguards]",
                    &format!(
                        "分类器模型 {classifier_model} 调用失败（status={}）: {}",
                        err.status_code, err.message
                    ),
                );
                if err.status_code == 404 {
                    return unsupported_result();
                }
                return available_result(fail_closed_map(tool_uses, "classifier_error"));
            }
            Err(_) => {
                logging::verbose(
                    "[Safeguards]",
                    &format!(
                        "分类器模型 {classifier_model} 超时（{}s）",
                        self.settings.timeout_secs
                    ),
                );
                return available_result(fail_closed_map(tool_uses, "timeout"));
            }
        };

        let raw_text = match outcome {
            ForwardOutcome::Completion { body } => extract_text_from_chat_json(&body),
            ForwardOutcome::Stream { stream, .. } => {
                match tokio::time::timeout(timeout, collect_chat_sse_text(stream)).await {
                    Ok(text) => text,
                    Err(_) => {
                        return available_result(fail_closed_map(tool_uses, "timeout"));
                    }
                }
            }
            ForwardOutcome::Native(native) => match native.body {
                NativeBody::Json(body) => extract_text_from_chat_json(&body),
                NativeBody::Stream(stream) => {
                    match tokio::time::timeout(timeout, collect_chat_sse_text(stream)).await {
                        Ok(text) => text,
                        Err(_) => {
                            return available_result(fail_closed_map(tool_uses, "timeout"));
                        }
                    }
                }
            },
        };

        let verdicts = parse_classifier_verdicts(&raw_text, tool_uses);
        available_result(verdicts)
    }

    /// 非流式 Anthropic Message JSON：评估 `content` 中的所有 `tool_use` 并注入顶层 `safeguard_results`。
    pub async fn inject_non_streaming(&self, response: &mut Value) {
        let tool_uses = extract_tool_uses_from_message(response);
        let results = self.evaluate(&tool_uses).await;
        if let Some(obj) = response.as_object_mut() {
            obj.insert("safeguard_results".to_string(), results);
        }
    }

    /// 流式 Anthropic SSE：实时透传 `message_start` 与 `content_block_*`，暂存末尾
    /// `message_delta`/`message_stop`，待上游流结束后释放上游槽位、调用分类器并将
    /// `delta.safeguard_results` 注入 `message_delta` 后下发。
    pub fn wrap_anthropic_sse_stream(
        self,
        upstream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    ) -> Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin> {
        sse::wrap_anthropic_sse_stream(self, upstream)
    }
}
