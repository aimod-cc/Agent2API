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
            crate::server::core::plugin_host::script::HttpOpenError,
        >,
    ) {
        let Some(call) = self.conversation.as_ref() else { return };
        let Ok(mut state) = call.signal.state.lock() else { return };
        if !state.http_submission { return; }
        if let Ok((_, handle)) = result {
            state.http_submission_handle = Some(handle.id().to_string());
        }
        drop(state);
        match result.as_ref() {
            Ok((value, handle)) => {
                if let Some(status) = value["status"].as_u64() {
                    let status = status as u16;
                    if is_safe_http_rejection(status) {
                        call.preparation.confirm_unsubmitted_http_rejection_with_stage("http_rejected");
                        return;
                    }
                    if let Some(observer) = HttpRejectionObserver::for_response(
                        &self.shared.options.provider,
                        handle.id(),
                        value,
                        call.preparation.clone(),
                    ) {
                        self.http_rejection = Some(observer);
                        return;
                    }
                    call.preparation.lock_permanent_replay_block_with_detail(
                        "upstream_response",
                        format!("上游已返回 HTTP {status}，无法确认是否已受理或扣费"),
                    );
                    return;
                }
                call.preparation.lock_permanent_replay_block_with_detail(
                    "upstream_response",
                    "上游已返回响应，无法确认是否已受理或扣费",
                );
            }
            Err(open_error) if open_error.unsubmitted => {
                call.preparation
                    .confirm_unsubmitted_http_rejection_with_stage(open_error.stage.as_str());
            }
            Err(open_error) => {
                call.preparation.lock_permanent_replay_block_with_detail(
                    open_error.stage.as_str(),
                    open_error.stage.block_basis(),
                );
            }
        }
    }

    pub(in crate::server::core::plugin_host::wasm) fn note_http_submission_read_failure(
        &self,
        handle_id: &str,
        result: &Result<Value, proto::WireError>,
    ) {
        if result.is_ok() {
            return;
        }
        let Some(call) = self.conversation.as_ref() else { return };
        let Ok(state) = call.signal.state.lock() else { return };
        if !state.http_submission {
            return;
        }
        if state
            .http_submission_handle
            .as_deref()
            .is_some_and(|expected| expected != handle_id)
        {
            return;
        }
        drop(state);
        call.preparation.note_response_read_failure();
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
            call.preparation.lock_permanent_replay_block_with_detail(
                "stream_started",
                "已向下游开始输出响应流",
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

fn invalid() -> proto::WireError {
    proto::WireError::with_code("Tabbit 消息提交地址或方法格式无效", "bad_params")
}
