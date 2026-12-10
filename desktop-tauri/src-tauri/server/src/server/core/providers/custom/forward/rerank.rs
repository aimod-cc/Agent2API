//! 自定义上游的重排（Rerank）转发（POST {baseUrl}/rerank）。
//!
//! 兼容硅基流动（SiliconFlow）、Cohere、Jina 及各类 vLLM / New-API 重排上游：
//!   - 不改写、不注入任何对话字段（`stream`、`reasoning_effort`、OpenCode 桩工具）；
//!   - 完整透传 `query`、`documents`（文本或多模态图文块）、`top_n`、`return_documents`、`instruction` 等参数；
//!   - 兼容提取多种响应形态的 token 用量（`usage`、`tokens`、`meta.billed_units`、`meta.tokens`）。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::request::{
    read_upstream_error, send_chat_request, TransportRequest,
};
use crate::server::core::upstream::usage::{LogPhase, RequestTelemetry};
use crate::server::core::upstream::ForwardOutcome;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::embeddings::{detail_from_payload, read_json_bytes};
use super::{apply_user_agent_override, describe_proxy, errors, ProviderQuirks};

fn count_field(object: &Value, keys: &[&str]) -> i64 {
    keys.iter()
        .find_map(|key| {
            let value = object.get(*key)?;
            value
                .as_i64()
                .or_else(|| value.as_u64().and_then(|num| i64::try_from(num).ok()))
                .filter(|num| *num > 0)
        })
        .unwrap_or(0)
}

/// 从多种重排响应形态提取标准 `usage` 对象供网关统计与限额消耗记账。
pub(crate) fn extract_rerank_usage(body: &Value) -> Option<Value> {
    let candidates = [
        body.get("usage"),
        body.get("tokens"),
        body.pointer("/meta/billed_units"),
        body.pointer("/meta/tokens"),
    ];
    for candidate in candidates.into_iter().flatten() {
        if !candidate.is_object() {
            continue;
        }
        let mut prompt = count_field(candidate, &["prompt_tokens", "input_tokens"]);
        let completion = count_field(candidate, &["completion_tokens", "output_tokens"]);
        let total = count_field(candidate, &["total_tokens"]);
        if prompt == 0 && completion == 0 && total > 0 {
            prompt = total;
        }
        if prompt > 0 || completion > 0 || total > 0 {
            let effective_total = if total > 0 {
                total
            } else {
                prompt.saturating_add(completion)
            };
            return Some(json!({
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "total_tokens": effective_total,
            }));
        }
    }
    None
}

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
    if protocol_owned != custom_providers::PROTOCOL_RERANK {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为重排协议（当前为 {protocol_owned}），请在模型管理中调整请求协议",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("rerank_not_supported"));
    }
    telemetry.note_upstream_protocol(custom_providers::PROTOCOL_RERANK);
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
        "{}/rerank{}",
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
        .map_err(|error| GatewayError::with_status(500, format!("重排请求体序列化失败: {error}")))?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);

    logging::verbose(
        "[CustomProvider]",
        &format!(
            "POST {url} protocol=rerank model={} account={account_id} 出口={}",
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
        .map_err(|_| GatewayError::with_status(502, "读取上游重排错误响应超时"))?;
        return Err(errors::from_detail(status, &detail, &response_headers));
    }

    let bytes = read_json_bytes(response, status, budget, telemetry, "重排").await?;
    let mut body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| GatewayError::with_status(502, "上游重排响应不是有效 JSON"))?;
    if body.get("error").is_some_and(|error| !error.is_null()) {
        let detail = detail_from_payload(&body, "上游重排接口返回错误");
        return Err(errors::from_detail(status, &detail, &response_headers));
    }
    if !body.get("results").is_some_and(Value::is_array) {
        return Err(GatewayError::with_status(
            502,
            "上游重排响应缺少有效的 results 数组",
        ));
    }
    if let Some(usage) = extract_rerank_usage(&body) {
        telemetry.report_usage(&usage);
    }
    if !requested.is_empty() {
        if let Some(object) = body.as_object_mut() {
            if object.contains_key("model") {
                object.insert("model".to_string(), Value::String(requested));
            }
        }
    }
    Ok(ForwardOutcome::Completion { body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_rerank_usage_handles_all_common_schemas() {
        let siliconflow = json!({
            "results": [],
            "tokens": { "input_tokens": 45, "output_tokens": 0 }
        });
        assert_eq!(
            extract_rerank_usage(&siliconflow),
            Some(json!({ "prompt_tokens": 45, "completion_tokens": 0, "total_tokens": 45 }))
        );

        let cohere_v1 = json!({
            "results": [],
            "meta": { "billed_units": { "input_tokens": 30, "output_tokens": 2, "total_tokens": 32 } }
        });
        assert_eq!(
            extract_rerank_usage(&cohere_v1),
            Some(json!({ "prompt_tokens": 30, "completion_tokens": 2, "total_tokens": 32 }))
        );

        let cohere_v2 = json!({
            "results": [],
            "meta": { "tokens": { "input_tokens": 18, "output_tokens": 0 } }
        });
        assert_eq!(
            extract_rerank_usage(&cohere_v2),
            Some(json!({ "prompt_tokens": 18, "completion_tokens": 0, "total_tokens": 18 }))
        );

        let jina_usage = json!({
            "results": [],
            "usage": { "total_tokens": 60 }
        });
        assert_eq!(
            extract_rerank_usage(&jina_usage),
            Some(json!({ "prompt_tokens": 60, "completion_tokens": 0, "total_tokens": 60 }))
        );
    }
}
