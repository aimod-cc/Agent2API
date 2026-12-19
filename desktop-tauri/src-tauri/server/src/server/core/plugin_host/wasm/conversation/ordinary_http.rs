//! Tabbit 的固定 runs 投递先冻结本次真实对话；没有回执不能恢复重放机会。
//! WorkBuddy 国内固定对话使用独立封闭发送票，不借用CatPaw来源或JSON代理。
//! 这只记录已进入提交准备，不证明上游已收到或执行，也不授予网络或任务权限。

#[path = "workbuddy_http.rs"]
mod workbuddy_http;
#[path = "http_rejection.rs"]
mod http_rejection;
pub(in crate::server::core::plugin_host) use workbuddy_http::{WorkBuddyExecution, MAX_BODY as WORKBUDDY_MAX_BODY};
pub(super) use workbuddy_http::MAX_IN_CALL_RETRIES as WORKBUDDY_MAX_IN_CALL_RETRIES;
pub(in crate::server::core::plugin_host::wasm) use http_rejection::{
    supports_http_200_rejection_inspection, HttpRejectionObserver,
};

use std::sync::Arc;

use agent2api_provider_protocol as proto;
use serde_json::Value;

use super::{unavailable, ConversationCall};
use crate::server::core::plugin_host::wasm::context::{Context, Shared};

impl Context {
    pub(in crate::server::core::plugin_host::wasm) fn finish_http_submission(
        &mut self,
        result: &Result<
            (Value, crate::server::core::plugin_host::script::HttpHandle),
            crate::server::core::plugin_host::script::SubmissionOpenError,
        >,
    ) {
        let Some(call) = self.conversation.as_ref() else { return };
        let Ok(state) = call.signal.state.lock() else { return };
        if !state.http_submission { return; }
        drop(state);
        settle_http_submission(
            &self.shared.options.provider,
            &call.preparation,
            &mut self.http_rejection,
            result,
        );
    }

    pub(in crate::server::core::plugin_host::wasm) fn attach_http_rejection_observer(
        &mut self,
        handle_id: &str,
        result: &Value,
    ) {
        let Some(call) = self.conversation.as_ref() else { return };
        let Ok(state) = call.signal.state.lock() else { return };
        if !state.http_submission { return; }
        drop(state);
        if let Some(observer) = HttpRejectionObserver::for_response(
            &self.shared.options.provider,
            handle_id,
            result,
            call.preparation.clone(),
        ) {
            self.http_rejection = Some(observer);
        }
    }

    pub(in crate::server::core::plugin_host::wasm) fn observe_http_rejection(
        &mut self,
        handle_id: &str,
        result: &Result<Value, proto::WireError>,
    ) {
        let granted = self
            .http_rejection
            .as_mut()
            .filter(|observer| observer.matches(handle_id))
            .is_some_and(|observer| observer.observe(result));
        if granted {
            if let Some(call) = self.conversation.as_ref() {
                call.allow_workbuddy_unapproved_channel_retry();
            }
        }
    }

    pub(in crate::server::core::plugin_host::wasm) fn close_http_rejection(&mut self, handle_id: &str) {
        if self.http_rejection.as_ref().is_some_and(|observer| observer.matches(handle_id)) {
            if let Some(mut observer) = self.http_rejection.take() {
                if observer.finish_on_close() {
                    if let Some(call) = self.conversation.as_ref() {
                        call.allow_workbuddy_unapproved_channel_retry();
                    }
                }
            }
        }
    }

    pub(in crate::server::core::plugin_host::wasm) fn lock_http_rejection_for(&mut self, handle_id: &str) {
        if self.http_rejection.as_ref().is_some_and(|observer| observer.matches(handle_id)) {
            if let Some(mut observer) = self.http_rejection.take() {
                observer.lock();
            }
        }
    }

    pub(in crate::server::core::plugin_host::wasm) fn confirm_stream_started(&mut self) {
        if let Some(mut observer) = self.http_rejection.take() {
            observer.lock();
        }
        if let Some(call) = self.conversation.as_ref() {
            call.revoke_workbuddy_retry();
            call.preparation.lock_permanent_replay_block_with_reason(
                "已开始接收上游响应流，保持不可重放，不重发不换号",
            );
        }
    }

    pub(in crate::server::core::plugin_host::wasm) fn guard_http_submission(
        &self,
        params: &Value,
    ) -> Result<(), proto::WireError> {
        let origin = match self.shared.options.provider.as_str() {
            "tabbit" => "https://web.tabbit.com",
            "tabbit-intl" => "https://web.tabbit.ai",
            "codearts" if url_path(params)? == "/api/v2/chat/completions" => {
                self.conversation.as_ref().ok_or_else(unavailable)?
                    .freeze_http_submission(&self.shared, &self.account)?;
                return Ok(());
            }
            "doubaowork" if url_path(params)? == "/chat/completion" => {
                self.conversation.as_ref().ok_or_else(unavailable)?
                    .freeze_http_submission(&self.shared, &self.account)?;
                return Ok(());
            }
            _ => return Ok(()),
        };
        let method =
            reqwest::Method::from_bytes(params["method"].as_str().unwrap_or("GET").as_bytes())
                .map_err(|_| invalid())?;
        if method != reqwest::Method::POST {
            return Ok(());
        }
        let url = params["url"].as_str().ok_or_else(invalid)?;
        let url = url::Url::parse(url).map_err(|_| invalid())?;
        if url.origin().ascii_serialization() != origin {
            return Ok(());
        }
        let path = decoded_path(url.path())?;
        let Some(room) = path
            .strip_prefix("/api/v3/chat/rooms/")
            .and_then(|path| path.strip_suffix("/runs"))
        else {
            return Ok(());
        };
        if room.is_empty() {
            return Err(invalid());
        }
        self.conversation
            .as_ref()
            .ok_or_else(unavailable)?
            .freeze_http_submission(&self.shared, &self.account)
    }
}

impl ConversationCall {
    fn freeze_http_submission(
        &self,
        shared: &Arc<Shared>,
        account: &str,
    ) -> Result<(), proto::WireError> {
        let mut state = self.signal.state.lock().map_err(|_| unavailable())?;
        if !state.guard_issued
            || state.consumer
            || state.execution.is_some()
            || state.task_issued
            || state.source_issued
            || state.record.is_some()
            || account.is_empty()
            || account != self.account
            || !matches!(self.provider.as_str(), "tabbit" | "tabbit-intl" | "codearts" | "doubaowork")
            || shared.options.provider != self.provider
            || !std::ptr::eq(self.shared.as_ptr(), Arc::as_ptr(shared))
        {
            return Err(unavailable());
        }
        if state.http_submission {
            return Err(proto::WireError::with_code(
                "本次 Tabbit 对话已进入消息提交，未再次提交；上游结果仍以原请求为准",
                "request_replay_blocked",
            ));
        }
        self.with_current(|| self.preparation.freeze())
            .map_err(|_| unavailable())?;
        state.http_submission = true;
        Ok(())
    }
}

fn url_path(params: &Value) -> Result<String, proto::WireError> {
    let raw = params["url"].as_str().ok_or_else(invalid)?;
    let url = url::Url::parse(raw).map_err(|_| invalid())?;
    decoded_path(url.path())
}

fn decoded_path(path: &str) -> Result<String, proto::WireError> {
    if path.len() > 8192 {
        return Err(invalid());
    }
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = if bytes[index] == b'%' {
            let high = *bytes.get(index + 1).ok_or_else(invalid)?;
            let low = *bytes.get(index + 2).ok_or_else(invalid)?;
            index += 3;
            hex(high).ok_or_else(invalid)? * 16 + hex(low).ok_or_else(invalid)?
        } else {
            let byte = bytes[index];
            index += 1;
            byte
        };
        if byte.is_ascii_control() || byte == b'\\' {
            return Err(invalid());
        }
        decoded.push(byte);
    }
    String::from_utf8(decoded).map_err(|_| invalid())
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(in crate::server::core::plugin_host::wasm) fn is_safe_http_rejection(status: u16) -> bool {
    matches!(status, 400 | 401 | 402 | 403 | 404 | 409 | 413 | 422 | 429 | 501 | 503 | 507)
}

fn settle_http_submission(
    provider: &str,
    preparation: &crate::server::core::upstream::replay_guard::PreparationRef,
    http_rejection: &mut Option<HttpRejectionObserver>,
    result: &Result<
        (Value, crate::server::core::plugin_host::script::HttpHandle),
        crate::server::core::plugin_host::script::SubmissionOpenError,
    >,
) {
    match result {
        Ok((value, handle)) => {
            if value["status"].as_u64().is_some_and(|status| is_safe_http_rejection(status as u16)) {
                preparation.confirm_unsubmitted_http_rejection();
                return;
            }
            if let Some(observer) = HttpRejectionObserver::for_response(
                provider,
                handle.id(),
                value,
                preparation.clone(),
            ) {
                *http_rejection = Some(observer);
                return;
            }
            preparation.lock_permanent_replay_block_with_reason(
                "已收到上游非安全拒收状态，无法确认未受理；保持不可重放，不重发不换号",
            );
        }
        Err(failure)
            if failure.kind
                == crate::server::core::plugin_host::script::SubmissionFailureKind::ConfirmedNotSent =>
        {
            preparation.confirm_unsubmitted_before_send();
        }
        Err(_) => {
            preparation.lock_permanent_replay_block_with_reason(
                "请求在发送或等待上游响应阶段失败，无法确认未提交；保持不可重放，不重发不换号",
            );
        }
    }
}

fn invalid() -> proto::WireError {
    proto::WireError::with_code("Tabbit 消息提交地址或方法格式无效", "bad_params")
}

#[cfg(test)]
mod tests {
    use super::settle_http_submission;
    use crate::server::core::plugin_host::script::{open_pinned_submission, HttpDeadline};
    use crate::server::core::upstream::replay_guard::ReplayError;
    use crate::server::core::upstream::usage::RequestTelemetry;
    use serde_json::json;

    #[tokio::test]
    async fn settle_http_submission_unlocks_connect_failure_and_locks_post_send_disconnect() {
        // 1. 确认未发出（端口未监听 / 建连被拒）→ 租约关闭后放行外层重试与换号
        let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);

        let telemetry = RequestTelemetry::new();
        let guard = telemetry.replay_guard().clone();
        let lease = guard.open_call().unwrap();
        let prep = lease.preparation();
        prep.freeze().unwrap();
        let mut observer = None;
        let refused = open_pinned_submission(
            &json!({
                "id": "ordinary-connect-refused",
                "method": "POST",
                "url": format!("http://{closed_addr}/api/v2/chat/completions"),
                "provider": "codearts",
            }),
            None,
            reqwest::Client::new(),
            HttpDeadline::default(),
        )
        .await;
        settle_http_submission("codearts", &prep, &mut observer, &refused);
        lease.close();
        assert!(!guard.blocked(), "建连阶段确认未提交后必须允许后续重试或换号");

        // 2. 已写出请求头后连接断开（结果不确定）→ 保持永久不可重放并记录依据
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            use tokio::io::AsyncReadExt;
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let read = socket.read(&mut buf).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buf[..read]);
            }
            drop(socket);
        });

        let lease2 = guard.open_call().unwrap();
        let prep2 = lease2.preparation();
        prep2.freeze().unwrap();
        let mut observer2 = None;
        let disconnected = open_pinned_submission(
            &json!({
                "id": "ordinary-post-send-disconnect",
                "method": "POST",
                "url": format!("http://{addr}/api/v2/chat/completions"),
                "provider": "codearts",
            }),
            None,
            reqwest::Client::new(),
            HttpDeadline::default(),
        )
        .await;
        settle_http_submission("codearts", &prep2, &mut observer2, &disconnected);
        lease2.close();
        server.await.unwrap();

        assert!(guard.blocked(), "已写出请求但结果不确定必须永久锁死重放");
        assert_eq!(guard.open_call().err(), Some(ReplayError::Blocked));
        assert!(guard.block_reason().is_some_and(|reason| reason.contains("发送或等待上游响应阶段失败")));
    }
}
