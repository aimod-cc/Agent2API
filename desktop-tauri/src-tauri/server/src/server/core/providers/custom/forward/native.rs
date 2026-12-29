use std::sync::Arc;

use axum::http::HeaderMap;
use serde_json::Value;

use crate::server::core::custom_providers;
use crate::server::core::model_rules;
use crate::server::core::protocol::{anthropic_thinking, gemini, native::WireProtocol};
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::upstream::connections::ConnectionGuard;
use crate::server::core::upstream::request::{
    read_upstream_error, send_chat_request, TransportRequest,
};
use crate::server::core::upstream::usage::{LogPhase, RequestTelemetry};
use crate::server::core::upstream::{cancellation, native, ForwardOutcome, InFlightGuard};
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{apply_user_agent_override, describe_proxy, ProviderQuirks};

pub(super) async fn forward(
    protocol: WireProtocol,
    provider_id: &str,
    account_id: &str,
    api_key: &str,
    user_agent: &str,
    base_url: &str,
    quirks: &ProviderQuirks,
    body: &Value,
    route_model: Option<&str>,
    route_binding: Option<&custom_providers::ResolvedBinding>,
    client_headers: &HeaderMap,
    proxy: Option<ResolvedProxy>,
    system_proxy_when_unset: bool,
    stream: bool,
    telemetry: &Arc<RequestTelemetry>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<ForwardOutcome, GatewayError> {
    let requested = body.get("model").and_then(Value::as_str).unwrap_or("");
    let binding = if route_model.is_some() {
        match route_binding {
            Some(binding) => binding.clone(),
            None => custom_providers::ResolvedBinding {
                model: requested.to_string(),
                reasoning: None,
                service_tier: None,
            },
        }
    } else {
        custom_providers::wire_binding_for(provider_id, requested)
    };
    let wire_model = binding.model;
    let reasoning = binding.reasoning;
    let binding_service_tier = binding.service_tier;
    let mut outbound = body.clone();
    if !wire_model.is_empty() {
        outbound["model"] = wire_model.clone().into();
    }
    if let Some(level) = reasoning
        .as_deref()
        .filter(|level| !level.trim().is_empty() && !model_rules::reasoning_is_off(level))
    {
        match protocol {
            WireProtocol::Anthropic => {
                anthropic_thinking::set_effort(&mut outbound, &wire_model, level)
            }
            WireProtocol::Responses => {
                let mut reasoning = outbound
                    .get("reasoning")
                    .filter(|value| value.is_object())
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                reasoning["effort"] = level.into();
                outbound["reasoning"] = reasoning;
            }
            WireProtocol::Chat => {
                outbound["reasoning_effort"] = level.into();
            }
            WireProtocol::Gemini => {
                gemini::set_thinking_effort(&mut outbound, &wire_model, level);
            }
        }
    }
    if protocol == WireProtocol::Anthropic {
        let changes = anthropic_thinking::normalize(&mut outbound, &wire_model);
        if !changes.is_empty() {
            logging::verbose(
                "[CustomProvider]",
                &format!(
                    "provider={provider_id} model={wire_model}：{}",
                    changes.join("；")
                ),
            );
        }
        if quirks.tool_type_custom {
            if let Some(tools) = outbound.get_mut("tools").and_then(Value::as_array_mut) {
                for tool in tools {
                    if let Some(object) = tool
                        .as_object_mut()
                        .filter(|tool| !tool.contains_key("type"))
                    {
                        object.insert("type".into(), "custom".into());
                    }
                }
            }
        }
    }
    let injected_service_tier = if protocol == WireProtocol::Responses {
        super::inject_responses_service_tier(&mut outbound, binding_service_tier.as_deref())
    } else {
        None
    };
    quirks.apply_extra_body(&mut outbound);
    if protocol == WireProtocol::Responses {
        let decision =
            super::build_responses_service_tier_decision(body, &outbound, injected_service_tier);
        telemetry.record_service_tier_decision(&decision);
    }
    let url = match protocol {
        WireProtocol::Gemini => gemini::endpoint_url(base_url, &wire_model, stream, &quirks.url_suffix),
        _ => {
            let base = base_url.trim_end_matches('/');
            let path = match protocol {
                WireProtocol::Anthropic if !base.ends_with("/v1") => "/v1/messages",
                WireProtocol::Anthropic => "/messages",
                WireProtocol::Responses => "/responses",
                WireProtocol::Chat | WireProtocol::Gemini => "/chat/completions",
            };
            format!("{base}{path}{}", quirks.url_suffix)
        }
    };
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if protocol == WireProtocol::Anthropic {
        headers.push(("anthropic-version".into(), "2023-06-01".into()));
    }
    // 只携带协议功能头，客户端网关凭证、Cookie 与 Host 不能交给上游。
    let allowed: &[&str] = match protocol {
        WireProtocol::Anthropic => &["anthropic-version", "anthropic-beta"],
        WireProtocol::Responses => &["openai-beta"],
        WireProtocol::Chat | WireProtocol::Gemini => &[],
    };
    for name in allowed {
        let values: Vec<_> = client_headers
            .get_all(*name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        if !values.is_empty() {
            headers.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
            headers.push((name.to_string(), values.join(",")));
        }
    }
    let api_key = api_key.trim();
    if !api_key.is_empty() {
        headers.push(match protocol {
            WireProtocol::Anthropic => ("x-api-key".into(), api_key.to_string()),
            WireProtocol::Gemini => ("x-goog-api-key".into(), api_key.to_string()),
            WireProtocol::Chat | WireProtocol::Responses => {
                ("Authorization".into(), format!("Bearer {api_key}"))
            }
        });
    }
    quirks.apply_emulation_headers(&mut headers, api_key, &outbound, base_url);
    quirks.apply_to(&mut headers);
    apply_user_agent_override(&mut headers,
        crate::server::core::user_agent::override_value(provider_id, user_agent));
    let level = match protocol {
        WireProtocol::Anthropic => anthropic_thinking::effort(&outbound),
        WireProtocol::Responses => outbound
            .pointer("/reasoning/effort")
            .and_then(Value::as_str)
            .map(str::to_string),
        WireProtocol::Chat => model_rules::read_client_level(&outbound),
        WireProtocol::Gemini => gemini::read_thinking_effort(&outbound),
    };
    // Google Gemini 严格 proto JSON 解析器会拒绝未知顶层字段 "model"（模型只放在 URL 路径中）
    if protocol == WireProtocol::Gemini {
        if let Some(object) = outbound.as_object_mut() {
            object.remove("model");
        }
    }
    telemetry.note_upstream_model(&wire_model);
    telemetry.note_upstream_reasoning(level);
    let payload = serde_json::to_string(&outbound)
        .map_err(|error| GatewayError::new(format!("请求体序列化失败：{error}")))?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);
    if let Some(capture) = telemetry.capture() {
        capture.reset_request(&url, provider_id, &headers, &outbound);
    }
    logging::verbose("[CustomProvider]", &format!(
        "POST {url} protocol={} 原生转发 model={wire_model} stream={stream} account={account_id} 出口={}",
        protocol.as_str(), describe_proxy(proxy.as_ref(), system_proxy_when_unset),
    ));
    let system_proxy = proxy.is_none() && system_proxy_when_unset;
    let transport = TransportRequest {
        url,
        headers,
        payload,
        proxy,
        system_proxy_when_unset: system_proxy,
    };
    let send = Box::pin(send_chat_request(&transport));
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
    if !(200..300).contains(&status) {
        let headers = native::response_headers(response.headers());
        let capture = telemetry.capture();
        let budget =
            std::time::Duration::from_millis(crate::server::config::timeout_settings().body_ms());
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
        .map_err(|_| GatewayError::with_status(502, "读取上游错误响应超时"))?;
        let mut error = super::errors::from_detail(status, &detail, &headers);
        if let Some(body) = detail.payload {
            error.native_response = Some((protocol, body, headers));
        }
        return Err(error);
    }
    Box::pin(native::receive(
        response,
        protocol,
        route_model.unwrap_or(requested),
        stream,
        native::StreamStart::CheckResponses,
        telemetry.clone(),
        slot,
        connections,
    ))
    .await
    .map(ForwardOutcome::Native)
}
