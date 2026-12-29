//! 视频插件通道：Wasm 提供商通过 `videos.capabilities/generate/retrieve` 承接异步视频任务。
//! 与 rpc_images.rs 对称：账号/模型校验、取消、超时与错误分类复用主链路；
//! 视频的厂商协议与参数校验全部留在插件里。
use std::sync::Arc;
use std::time::Duration;
use axum::http::HeaderMap;
use serde_json::{json, Value};

use super::{headers_json, rpc_error, wire_proxy, RpcAdapter};
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::providers::videos::VideoOperation;
use crate::server::core::upstream::{usage::RequestTelemetry, ForwardOutcome};
use crate::server::errors::GatewayError;

impl RpcAdapter {
    pub(super) async fn wasm_videos(
        &self,
        account: &str,
        body: &Value,
        headers: &HeaderMap,
        proxy: Option<ResolvedProxy>,
        operation: VideoOperation,
        telemetry: &Arc<RequestTelemetry>,
    ) -> Result<ForwardOutcome, GatewayError> {
        if let Some(model) = body.get("model").and_then(Value::as_str) {
            super::super::wasm::catalog::ensure(self, account, model).await?;
        }
        let execution = self.execution().await?;
        let host = execution.host.clone();
        let options = host
            .options
            .wasm
            .as_ref()
            .ok_or_else(|| GatewayError::with_status(501, "非 Wasm 视频通道"))?;
        if !options.allows("videos.v1") {
            return Err(GatewayError::with_status(501, "插件未声明标准视频能力"));
        }
        telemetry.note_upstream_protocol(match operation {
            VideoOperation::Generate => "videos_generations",
            VideoOperation::Retrieve => "videos_tasks",
        });
        host.ensure()
            .await
            .map_err(|message| GatewayError::with_status(503, message))?;
        let mut params = json!({
            "provider": self.id,
            "account": account,
            "body": body,
            "headers": headers_json(headers),
            "proxy": proxy.map(wire_proxy).transpose()?.unwrap_or(Value::Null),
            "session": crate::server::core::upstream::plugin_session_id(headers, body),
        });
        if operation == VideoOperation::Retrieve {
            if let Some(video_id) = body.get("video_id").and_then(Value::as_str) {
                params["video_id"] = json!(video_id);
            }
        }
        super::super::account_egress::apply(&mut params)?;
        if let Some(trace) = super::super::script::register_trace(telemetry) {
            params["plugin_trace"] = json!(trace);
        }
        let token = telemetry.cancel_token();
        let cancelled = async {
            match token {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        };
        let result = tokio::select! {
            biased;
            _ = cancelled => return Err(crate::server::core::upstream::cancellation::cancelled_error()),
            result = host.call_wasm(operation.method(), params, Duration::from_secs(300)) => result,
        };
        let body = match result {
            Ok(body) => body,
            Err(error) => {
                let mut failure = rpc_error(self.id, error, operation.method());
                if failure.status_code >= 500 && failure.code.is_none() {
                    let (code, notice) = match operation {
                        VideoOperation::Generate => {
                            ("video_output_uncertain", "视频任务提交结果尚未确认，未自动重发，以免重复消耗额度")
                        }
                        VideoOperation::Retrieve => {
                            ("video_retrieve_failed", "视频任务状态查询失败")
                        }
                    };
                    failure.code = Some(code.into());
                    telemetry.note_attempt_notice(notice);
                }
                return Err(failure);
            }
        };
        if let Some(usage) = body.get("usage").filter(|usage| usage.is_object()) {
            telemetry.report_usage(usage);
        }
        Ok(ForwardOutcome::Completion { body })
    }
}
