//! 自定义上游的 OpenAI Embeddings 转发（POST {baseUrl}/embeddings）。
//!
//! 与 Chat 转发的核心区别：
//!   - 不改写、不注入任何对话语义字段（`stream`、`reasoning_effort`、OpenCode 桩工具）；
//!   - 完整透传多模态 `input`（字符串、数组、图文对象、混合列表）及扩展参数（`dimensions`、`encoding_format` 等）；
//!   - 统一记录 `upstream_protocol = "embeddings"` 与 token `usage`，支持取消令牌与调试报文采集。

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::request::{
    read_upstream_error, send_chat_request, TransportRequest, UpstreamErrorDetail,
};
use crate::server::core::upstream::usage::{LogPhase, RequestTelemetry};
use crate::server::core::upstream::ForwardOutcome;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{apply_user_agent_override, describe_proxy, errors, ProviderQuirks};

/// Embeddings 响应体上限（64 MiB，满足批量高维浮点向量响应）。
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) async fn forward(
    store: &AccountStore,
    provider_id: &str,
    account_id: &str,
    body: &Value,
    route_model: Option<&str>,
    proxy: Option<ResolvedProxy>,
    system_proxy_when_unset: bool,
    telemetry: &Arc<RequestTelemetry>,
) -> Result<ForwardOutcome, GatewayError> {
    let provider = custom_providers::get(provider_id).ok_or_else(|| {
        GatewayError::with_status(503, format!("自定义提供商不存在: {}", provider_id.trim()))
    })?;
    let requested_model = route_model.or_else(|| body.get("model").and_then(Value::as_str));
    let protocol_owned = custom_providers::effective_protocol_of_provider(&provider, requested_model);
    if protocol_owned != custom_providers::PROTOCOL_EMBEDDINGS {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为嵌入协议（当前为 {protocol_owned}），请在模型管理中调整请求协议",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("embedding_not_supported"));
    }
    telemetry.note_upstream_protocol(custom_providers::PROTOCOL_EMBEDDINGS);
    if account_id.trim().is_empty() {
        return Err(GatewayError::with_status(
            503,
            "没有可用账号，无账号可转发：请在账号页为该自定义提供商添加并启用账号",
        ));
    }
    let credential_store = store.clone();
    let credential_id = account_id.to_string();
    let credential = crate::server::core::blocking::run(move || {
        credential_store.custom_credential_by_id(&credential_id)
    })
    .await?
    .ok_or_else(|| {
        GatewayError::with_status(503, format!("自定义账号不存在或已被删除: {account_id}"))
    })?;

    let base_url = credential
        .base_url_override
        .clone()
        .or_else(|| {
            provider
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    if base_url.trim().is_empty() {
        return Err(GatewayError::with_status(
            400,
            "该自定义提供商没有可用的 baseUrl（提供商与账号上都没有配置）",
        ));
    }
    let quirks = ProviderQuirks::from_provider(&provider);
    let base_url = custom_providers::migrate_base_url(&base_url, quirks.emulate_opencode);
    let url = format!(
        "{}/embeddings{}",
        base_url.trim_end_matches('/'),
        quirks.url_suffix
    );

    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let wire_model = if let Some(model) = route_model {
        model.trim().to_string()
    } else if requested.is_empty() {
        String::new()
    } else {
        custom_providers::wire_model_for(provider_id, &requested).0
    };

    let mut outbound = body.clone();
    if let Some(object) = outbound.as_object_mut() {
        object.retain(|key, _| !key.starts_with("_wb_"));
        if !wire_model.is_empty() {
            object.insert("model".to_string(), Value::String(wire_model.clone()));
        }
    }
    quirks.apply_extra_body(&mut outbound);

    let api_key = credential.api_key.trim();
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !api_key.is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
    }
    quirks.apply_to(&mut headers);
    let user_agent =
        crate::server::core::user_agent::override_value(provider_id, &credential.user_agent);
    apply_user_agent_override(&mut headers, user_agent);

    telemetry.note_upstream_model(&wire_model);
    telemetry.note_upstream_reasoning(None);
    if let Some(capture) = telemetry.capture() {
        capture.reset_request(&url, provider_id, &headers, &outbound);
    }
    let payload = serde_json::to_string(&outbound)
        .map_err(|error| GatewayError::with_status(500, format!("嵌入请求体序列化失败: {error}")))?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);

    logging::verbose(
        "[CustomProvider]",
        &format!(
            "POST {url} protocol=embeddings model={} account={account_id} 出口={}",
            if wire_model.is_empty() {
                "(默认)"
            } else {
                &wire_model
            },
            describe_proxy(proxy.as_ref(), system_proxy_when_unset),
        ),
    );

    let system_proxy = proxy.is_none() && system_proxy_when_unset;
    let transport = TransportRequest {
        url,
        headers,
        payload,
        proxy,
        system_proxy_when_unset: system_proxy,
    };
    let send = send_chat_request(&transport);
    let response = if let Some(cancel) = telemetry.cancel_token() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(cancellation::cancelled_error()),
            result = send => result,
        }
    } else {
        send.await
    }
    .map_err(|error| error.to_gateway_error())?;

    let status = response.status().as_u16();
    let response_headers = response.headers().clone();
    let budget = Duration::from_millis(crate::server::config::timeout_settings().body_ms());
    if !(200..300).contains(&status) {
        let capture = telemetry.capture();
        let read = tokio::time::timeout(budget, read_upstream_error(response, capture.as_deref()));
        let detail = if let Some(cancel) = telemetry.cancel_token() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(cancellation::cancelled_error()),
                result = read => result,
            }
        } else {
            read.await
        }
        .map_err(|_| GatewayError::with_status(502, "读取上游嵌入错误响应超时"))?;
        return Err(errors::from_detail(status, &detail, &response_headers));
    }

    let bytes = read_json_bytes(response, status, budget, telemetry, "嵌入").await?;
    let mut body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| GatewayError::with_status(502, "上游嵌入响应不是有效 JSON"))?;
    if body.get("error").is_some_and(|error| !error.is_null()) {
        let detail = detail_from_payload(&body, "上游嵌入接口返回错误");
        return Err(errors::from_detail(status, &detail, &response_headers));
    }
    if !body.get("data").is_some_and(Value::is_array) {
        return Err(GatewayError::with_status(
            502,
            "上游嵌入响应缺少有效的 data 数组",
        ));
    }
    if let Some(usage) = body.get("usage") {
        telemetry.report_usage(usage);
    }
    if !requested.is_empty() {
        if let Some(object) = body.as_object_mut() {
            object.insert("model".to_string(), Value::String(requested));
        }
    }
    Ok(ForwardOutcome::Completion { body })
}

pub(super) async fn read_json_bytes(
    response: reqwest::Response,
    status: u16,
    budget: Duration,
    telemetry: &Arc<RequestTelemetry>,
    kind_label: &str,
) -> Result<Vec<u8>, GatewayError> {
    let capture = telemetry.capture();
    if let Some(capture) = capture.as_deref() {
        capture.attach_response(status, response.headers());
    }
    let reading = async {
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                GatewayError::with_status(
                    502,
                    format!(
                        "上游{kind_label}响应传输中断: {}",
                        crate::server::core::egress::describe_error_detail(&error)
                    ),
                )
            })?;
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(GatewayError::with_status(
                    502,
                    format!("上游{kind_label}响应超过 64 MiB 上限"),
                ));
            }
            if !chunk.is_empty() {
                telemetry.note_first_frame();
            }
            if let Some(capture) = capture.as_deref() {
                capture.push(&chunk);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    let timed = async {
        tokio::time::timeout(budget, reading).await.map_err(|_| {
            GatewayError::with_status(
                504,
                format!("上游{kind_label}响应超时（{}秒）", budget.as_secs()),
            )
        })?
    };
    if let Some(cancel) = telemetry.cancel_token() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(cancellation::cancelled_error()),
            result = timed => result,
        }
    } else {
        timed.await
    }
}

pub(super) fn detail_from_payload(payload: &Value, default_message: &str) -> UpstreamErrorDetail {
    let error = payload.get("error").unwrap_or(payload);
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .or_else(|| payload.get("code").and_then(Value::as_i64));
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            payload
                .get("message")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
        })
        .or_else(|| {
            payload
                .get("msg")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
        })
        .unwrap_or(default_message)
        .to_string();
    UpstreamErrorDetail {
        code,
        message,
        payload: Some(payload.clone()),
    }
}
