use std::sync::Arc;
use std::time::Duration;
use axum::http::HeaderMap;
use serde_json::{json, Value};

use super::{headers_json, rpc_error, wire_proxy, RpcAdapter};
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::providers::images::ImageOperation;
use crate::server::core::upstream::{usage::RequestTelemetry, ForwardOutcome};
use crate::server::errors::GatewayError;

impl RpcAdapter {
    pub(super) async fn wasm_images(
        &self, account: &str, body: &Value, headers: &HeaderMap, proxy: Option<ResolvedProxy>,
        operation: ImageOperation, telemetry: &Arc<RequestTelemetry>,
    ) -> Result<ForwardOutcome, GatewayError> {
        super::super::wasm::catalog::ensure(self, account, body["model"].as_str().unwrap_or("")).await?;
        let execution = self.execution().await?;
        let host = execution.host.clone();
        let options = host.options.wasm.as_ref().ok_or_else(|| GatewayError::with_status(501, "非 Wasm 图片通道"))?;
        if !options.allows("images.v1") { return Err(GatewayError::with_status(501, "插件未声明标准图片能力")); }
        telemetry.note_upstream_protocol(match self.id {
            "antigravity" => "gemini",
            "doubaowork" => "proprietary",
            _ => match operation {
                ImageOperation::Generate => "images_generations",
                ImageOperation::Edit => "images_edits",
            },
        });
        host.ensure().await.map_err(|message| GatewayError::with_status(503, message))?;
        let mut params = json!({ "provider": self.id, "account": account, "body": body,
            "headers": headers_json(headers), "proxy": proxy.map(wire_proxy).transpose()?.unwrap_or(Value::Null),
            "session": crate::server::core::upstream::plugin_session_id(headers, body) });
        super::super::account_egress::apply(&mut params)?;
        if let Some(trace) = super::super::script::register_trace(telemetry) { params["plugin_trace"] = json!(trace); }
        let mut owner = None;
        let call = if self.id == "doubaowork" {
            let egress = super::super::account_egress::capture_current(self.id, account, telemetry);
            let (retained, call) = super::ConversationOwner::open(&host, self.id, account, telemetry, egress)?;
            owner = Some(retained);
            Some(call)
        } else { None };
        let token = telemetry.cancel_token();
        let cancelled = async { match token { Some(token) => token.cancelled().await, None => std::future::pending().await } };
        let result = tokio::select! {
            biased;
            _ = cancelled => return Err(crate::server::core::upstream::cancellation::cancelled_error()),
            result = async {
                if let Some(call) = call { host.call_wasm_doubao_image(params, call, Duration::from_secs(3600)).await }
                else { host.call_wasm(operation.method(), params, Duration::from_secs(3600)).await }
            } => result,
        };
        drop(owner);
        let body = match result {
            Ok(body) => body,
            Err(error) => {
                let mut failure = rpc_error(self.id, error, operation.method());
                if failure.status_code >= 500 {
                    if failure.code.as_deref() == Some("image_download_failed") {
                        telemetry.note_attempt_notice("上游已返回生图结果，但下载图片失败，未自动重发以免重复扣费");
                    } else {
                        failure.code = Some("image_output_uncertain".into());
                        telemetry.note_attempt_notice("生图结果尚未确认，未自动重发，以免重复消耗额度");
                    }
                }
                return Err(failure);
            }
        };
        if let Some(usage) = body.get("usage").filter(|usage| usage.is_object()) { telemetry.report_usage(usage); }
        Ok(ForwardOutcome::Completion { body })
    }

    pub(super) async fn script_images(
        &self, account: &str, body: &Value, headers: &HeaderMap, proxy: Option<ResolvedProxy>,
        operation: ImageOperation, telemetry: &Arc<RequestTelemetry>,
    ) -> Result<ForwardOutcome, GatewayError> {
        const MAX_RESPONSE_BYTES: usize = 96 * 1024 * 1024;
        const MAX_ERROR_BYTES: usize = 2 * 1024 * 1024;
        let execution = self.execution().await?;
        let host = execution.host.clone();
        if !host.options.script {
            return Err(GatewayError::with_status(501, "非脚本插件图片通道"));
        }
        telemetry.note_upstream_protocol(match operation {
            ImageOperation::Generate => "images_generations",
            ImageOperation::Edit => "images_edits",
        });
        host.ensure().await.map_err(|message| GatewayError::with_status(503, message))?;
        let wire_model = body.get("model").and_then(Value::as_str).unwrap_or("");
        let mut params = json!({
            "provider": self.id,
            "account": account,
            "body": body,
            "wire_model": wire_model,
            "headers": headers_json(headers),
            "proxy": proxy.map(wire_proxy).transpose()?.unwrap_or(Value::Null),
            "session": crate::server::core::upstream::plugin_session_id(headers, body),
        });
        super::super::account_egress::apply(&mut params)?;
        if let Some(trace) = super::super::script::register_trace(telemetry) {
            params["script_trace"] = json!(trace);
        }
        let size = serde_json::to_vec(&params)
            .map_err(|_| GatewayError::bad_request("图片请求无法序列化"))?
            .len();
        if size > 14 * 1024 * 1024 {
            return Err(GatewayError::with_status(413, "图片请求内联数据总大小不得超过 14 MiB"));
        }
        let mut stream = host
            .open_stream(operation.method(), params)
            .await
            .map_err(|message| GatewayError::with_status(502, format!("脚本插件图片通道调用失败：{message}")))?;
        let stream_id = stream.id;
        let token = telemetry.cancel_token();
        let mut status: Option<u16> = None;
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3600);
        let result: Result<(), GatewayError> = loop {
            let next_event = async {
                tokio::time::timeout_at(deadline, stream.events.recv()).await
            };
            let cancelled = async {
                match &token {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            let event = tokio::select! {
                biased;
                _ = cancelled => {
                    let _ = host.abort(stream_id).await;
                    break Err(crate::server::core::upstream::cancellation::cancelled_error());
                }
                ev = next_event => match ev {
                    Ok(Some(ev)) => ev,
                    Ok(None) => {
                        let mut err = GatewayError::with_status(502, "脚本插件图片流提前结束");
                        err.code = Some("image_output_uncertain".into());
                        telemetry.note_attempt_notice("生图结果尚未确认，未自动重发，以免重复消耗额度");
                        break Err(err);
                    }
                    Err(_) => {
                        let _ = host.abort(stream_id).await;
                        let mut err = GatewayError::with_status(504, "脚本插件图片请求超时");
                        err.code = Some("image_output_uncertain".into());
                        telemetry.note_attempt_notice("生图结果尚未确认，未自动重发，以免重复消耗额度");
                        break Err(err);
                    }
                }
            };
            match event {
                super::super::StreamEvent::Head(head) => {
                    status = Some(head.status);
                }
                super::super::StreamEvent::Chunk(bytes) => {
                    let credit_bytes = bytes.len() + agent2api_provider_protocol::FRAME_OVERHEAD_BYTES;
                    let credit_host = host.clone();
                    tokio::spawn(async move {
                        let _ = credit_host.credit(stream_id, credit_bytes).await;
                    });
                    let limit = if status.is_some_and(|code| !(200..300).contains(&code)) {
                        MAX_ERROR_BYTES
                    } else {
                        MAX_RESPONSE_BYTES
                    };
                    if out.len().saturating_add(bytes.len()) > limit {
                        let _ = host.abort(stream_id).await;
                        break Err(GatewayError::with_status(502, "脚本插件图片响应体超过大小上限"));
                    }
                    out.extend_from_slice(&bytes);
                }
                super::super::StreamEvent::Failed(message) => {
                    let mut err = GatewayError::with_status(502, message);
                    err.code = Some("image_output_uncertain".into());
                    telemetry.note_attempt_notice("生图结果尚未确认，未自动重发，以免重复消耗额度");
                    break Err(err);
                }
                super::super::StreamEvent::Done(Ok(_)) => break Ok(()),
                super::super::StreamEvent::Done(Err(error)) => {
                    let mut failure = rpc_error(self.id, error, operation.method());
                    if failure.status_code >= 500 {
                        failure.code = Some("image_output_uncertain".into());
                        telemetry.note_attempt_notice("生图结果尚未确认，未自动重发，以免重复消耗额度");
                    }
                    break Err(failure);
                }
            }
        };
        result?;
        let http_status = status.unwrap_or(200);
        if !(200..300).contains(&http_status) {
            let parsed = serde_json::from_slice::<Value>(&out).ok();
            let detail = parsed
                .as_ref()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .or_else(|| v.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| String::from_utf8_lossy(&out).trim().to_string());
            let mut err = GatewayError::with_status(
                http_status.into(),
                if detail.is_empty() { format!("上游返回 {http_status}") } else { detail },
            );
            if http_status >= 500 {
                err.code = Some("image_output_uncertain".into());
                telemetry.note_attempt_notice("生图结果尚未确认，未自动重发，以免重复消耗额度");
            }
            return Err(err);
        }
        let body: Value = serde_json::from_slice(&out)
            .map_err(|error| GatewayError::with_status(502, format!("上游图片响应不是有效 JSON：{error}")))?;
        if !body.is_object() {
            return Err(GatewayError::with_status(502, "上游图片响应必须是 JSON 对象"));
        }
        if let Some(usage) = body.get("usage").filter(|usage| usage.is_object()) {
            telemetry.report_usage(usage);
        }
        Ok(ForwardOutcome::Completion { body })
    }
}
