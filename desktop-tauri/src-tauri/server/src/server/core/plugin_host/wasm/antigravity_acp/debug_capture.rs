//! Antigravity ACP 调试模式上游报文采集器：接入统一的 `debug_traffic` 表。
//! 调试模式关闭时零开销，不构造任何 JSON/字符串；开启时完整记录 ACP 请求体、工具定义与响应事件流，
//! 并在正常结束、失败或中途取消（Drop 兜底）时自动落盘，经由统一脱敏流程保护敏感字段。

use std::sync::Arc;

use serde_json::{json, Value};

use super::super::context::Context;
use crate::server::core::debug_traffic::TrafficCapture;

pub(super) struct AcpDebugCapture {
    capture: Option<Arc<TrafficCapture>>,
    request_recorded: bool,
    flushed: bool,
    final_status: u16,
    events: Vec<String>,
    pending_kind: Option<&'static str>,
    pending_text: String,
}

impl AcpDebugCapture {
    pub(super) fn from_context(context: &Context) -> Self {
        let capture = context
            .trace
            .as_str()
            .and_then(crate::server::core::plugin_host::script::capture_for_trace);
        Self {
            capture,
            request_recorded: false,
            flushed: false,
            final_status: 200,
            events: Vec::new(),
            pending_kind: None,
            pending_text: String::new(),
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.capture.is_some()
    }

    /// 记录一次发往 `agy acp` 的请求（重试或无感重建进程时可再次调用，以最后一次为准）。
    pub(super) fn record_request(
        &mut self,
        mode: &str,
        model: &str,
        effort: Option<&str>,
        agent_mode: &str,
        reused_process: bool,
        session_id: &str,
        body: Value,
    ) {
        let Some(capture) = &self.capture else {
            return;
        };
        // 重试重放时清空上一轮事件缓冲，保持与 HTTP `reset_request`「最后一次为准」一致。
        self.events.clear();
        self.pending_kind = None;
        self.pending_text.clear();
        self.flushed = false;
        self.final_status = 200;

        let url = if mode == "tool_resume" {
            "acp://agy/mcp/tool-result"
        } else {
            "acp://agy/session/prompt"
        };
        let mut headers = vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("x-acp-transport".to_string(), "stdio".to_string()),
            ("x-acp-mode".to_string(), mode.to_string()),
            ("x-acp-agent-mode".to_string(), agent_mode.to_string()),
            (
                "x-acp-reused".to_string(),
                if reused_process { "true" } else { "false" }.to_string(),
            ),
            ("x-acp-model".to_string(), model.to_string()),
        ];
        if let Some(level) = effort.filter(|s| !s.is_empty()) {
            headers.push(("x-acp-effort".to_string(), level.to_string()));
        }
        if !session_id.is_empty() {
            // sessionId 字段由统一脱敏器脱敏，这里仅留非敏感的短前 8 位便于核对是否复用同一会话。
            let short: String = session_id.chars().take(8).collect();
            headers.push(("x-acp-session-prefix".to_string(), short));
        }
        capture.reset_request(url, "antigravity", &headers, &body);
        self.request_recorded = true;
    }

    pub(super) fn note_text(&mut self, chunk: &str) {
        if !self.is_enabled() || chunk.is_empty() {
            return;
        }
        self.append_stream_text("text", chunk);
    }

    pub(super) fn note_thought(&mut self, chunk: &str) {
        if !self.is_enabled() || chunk.is_empty() {
            return;
        }
        self.append_stream_text("thought", chunk);
    }

    pub(super) fn note_event(&mut self, kind: &str, payload: Value) {
        if !self.is_enabled() {
            return;
        }
        self.flush_pending_text();
        let line = json!({
            "type": kind,
            "data": payload,
        })
        .to_string();
        self.events.push(line);
    }

    pub(super) fn finish_ok(&mut self) {
        self.final_status = 200;
        self.commit();
    }

    pub(super) fn finish_err(&mut self, status: u16, code: &str, message: &str) {
        if self.is_enabled() {
            self.note_event(
                "error",
                json!({
                    "status": status,
                    "code": code,
                    "message": message,
                }),
            );
        }
        self.final_status = status;
        self.commit();
    }

    fn append_stream_text(&mut self, kind: &'static str, chunk: &str) {
        if self.pending_kind == Some(kind) {
            self.pending_text.push_str(chunk);
        } else {
            self.flush_pending_text();
            self.pending_kind = Some(kind);
            self.pending_text.push_str(chunk);
        }
    }

    fn flush_pending_text(&mut self) {
        let Some(kind) = self.pending_kind.take() else {
            return;
        };
        let text = std::mem::take(&mut self.pending_text);
        if text.is_empty() {
            return;
        }
        self.events.push(
            json!({
                "type": kind,
                "text": text,
            })
            .to_string(),
        );
    }

    fn commit(&mut self) {
        if self.flushed || !self.request_recorded {
            return;
        }
        self.flushed = true;
        self.flush_pending_text();
        let Some(capture) = &self.capture else {
            return;
        };
        let mut resp_headers = reqwest::header::HeaderMap::new();
        resp_headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/x-ndjson"),
        );
        resp_headers.insert(
            reqwest::header::HeaderName::from_static("x-acp-protocol"),
            reqwest::header::HeaderValue::from_static("jsonrpc-2.0"),
        );
        capture.attach_response(self.final_status, &resp_headers);
        if !self.events.is_empty() {
            let mut joined = self.events.join("\n");
            joined.push('\n');
            capture.push(joined.as_bytes());
        }
    }
}

impl Drop for AcpDebugCapture {
    fn drop(&mut self) {
        self.commit();
    }
}

/// 从 `WireError` 提取用于调试报文展示的 HTTP 状态码与业务码。
pub(super) fn error_status_and_code(err: &agent2api_provider_protocol::WireError) -> (u16, String) {
    if let Some(raw_code) = err.code.as_deref() {
        if let Some(rest) = raw_code.strip_prefix("provider_http:") {
            if let Ok(parsed) = serde_json::from_str::<Value>(rest) {
                let status = parsed["status"]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|s| (100..600).contains(s))
                    .unwrap_or(502);
                let code = parsed["code"]
                    .as_str()
                    .unwrap_or("antigravity_upstream")
                    .to_string();
                return (status, code);
            }
        }
        let status = match raw_code {
            "aborted" => 499,
            "bad_params" | "local_precondition" => 400,
            "forbidden" => 403,
            "antigravity_credentials" | "antigravity_scope_relogin" => 401,
            "antigravity_quota" => 429,
            "antigravity_overloaded" => 503,
            "antigravity_transient" => 504,
            _ => 502,
        };
        return (status, raw_code.to_string());
    }
    (502, "antigravity_upstream".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_stream_chunks_and_commits_ndjson() {
        let raw = Arc::new(TrafficCapture::begin("acp-debug-test"));
        let mut cap = AcpDebugCapture {
            capture: Some(raw.clone()),
            request_recorded: false,
            flushed: false,
            final_status: 200,
            events: Vec::new(),
            pending_kind: None,
            pending_text: String::new(),
        };
        cap.record_request(
            "new_session",
            "gemini-4-hydrogen",
            Some("high"),
            "default",
            false,
            "12345678-abcd",
            json!({ "prompt": [{ "type": "text", "text": "hello" }] }),
        );
        cap.note_thought("think ");
        cap.note_thought("more");
        cap.note_text("hi ");
        cap.note_text("there");
        cap.note_event("prompt_done", json!({ "stopReason": "end_turn" }));
        cap.finish_ok();

        let body = raw.captured_body();
        let lines: Vec<Value> = body
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json line"))
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["type"], "thought");
        assert_eq!(lines[0]["text"], "think more");
        assert_eq!(lines[1]["type"], "text");
        assert_eq!(lines[1]["text"], "hi there");
        assert_eq!(lines[2]["type"], "prompt_done");
    }
}
