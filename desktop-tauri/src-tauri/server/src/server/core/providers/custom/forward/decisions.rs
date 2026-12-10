//! 自定义上游的决策模型转发（OpenAI Decisions `/decisions` 与 System One `/systemone`）。
//!
//! ── 同协议透传 & 跨协议无感互转 ────────────────────────────────
//!   - 下游 `/v1/decisions` → 上游 `decisions`：原样透传；
//!   - 下游 `/v1/systemone` → 上游 `systemone`：原样透传；
//!   - 下游 `/v1/decisions` → 上游 `systemone`：请求 Decisions→System One，响应 System One→Decisions；
//!   - 下游 `/v1/systemone` → 上游 `decisions`：请求 System One→Decisions，响应 Decisions→System One。
//!
//! ── 上游端点与请求头自动兼容 ──────────────────────────────────
//!   - OpenCode Zen / Go（`opencode.ai`）：`systemone` 自动拼接 `/inference/systemone/v1/systemone`
//!     并补齐会话头（不向决策请求体注入任何对话桩工具）；
//!   - 火山方舟（`*.volces.com`）：`systemone` 自动归一到 `/api/v1/systemone`
//!     并附带 `ark-beta-systemone-api: true` 请求头；
//!   - 其余标准上游按 `{baseUrl}/decisions` 或 `{baseUrl}/systemone` 拼接。

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::protocol::decisions::{
    self as decision_proto, DecisionProtocol,
};
use crate::server::core::providers::custom::emulation;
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

fn url_host(base_url: &str) -> String {
    reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

fn is_opencode_host(base_url: &str) -> bool {
    let host = url_host(base_url);
    host == "opencode.ai" || host.ends_with(".opencode.ai")
}

fn is_volcengine_ark_host(base_url: &str) -> bool {
    let host = url_host(base_url);
    host == "volces.com" || host.ends_with(".volces.com")
}

/// 根据提供商基址与目标决策协议解析实际出站 URL。
pub(crate) fn resolve_endpoint_url(
    base_url: &str,
    upstream: DecisionProtocol,
    url_suffix: &str,
) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let suffix = url_suffix.trim();
    match upstream {
        DecisionProtocol::Decisions => {
            if base.to_ascii_lowercase().ends_with("/decisions") {
                format!("{base}{suffix}")
            } else {
                format!("{base}/decisions{suffix}")
            }
        }
        DecisionProtocol::SystemOne => {
            let lower = base.to_ascii_lowercase();
            if lower.ends_with("/systemone") {
                return format!("{base}{suffix}");
            }
            if is_opencode_host(base)
                && (lower.ends_with("/inference/v1") || lower.ends_with("/zen/go/v1"))
            {
                if let Ok(parsed) = reqwest::Url::parse(base) {
                    let origin = parsed.origin().ascii_serialization();
                    if origin != "null" {
                        return format!("{origin}/inference/systemone/v1/systemone{suffix}");
                    }
                }
            }
            if is_volcengine_ark_host(base) {
                if let Some(prefix) = strip_suffix_ignore_case(base, "/api/coding/v3")
                    .or_else(|| strip_suffix_ignore_case(base, "/api/v3"))
                {
                    return format!("{prefix}/api/v1/systemone{suffix}");
                }
            }
            format!("{base}/systemone{suffix}")
        }
    }
}

fn strip_suffix_ignore_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let tail_start = text.len().checked_sub(suffix.len())?;
    let tail = text.get(tail_start..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        text.get(..tail_start)
    } else {
        None
    }
}

fn decision_session_seed(body: &Value) -> String {
    let evidence = body.get("state").or_else(|| body.get("input"));
    match evidence {
        Some(Value::String(text)) => text.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    }
}

fn upsert_header(headers: &mut Vec<(String, String)>, key: &str, value: &str) {
    match headers
        .iter_mut()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
    {
        Some(slot) => slot.1 = value.to_string(),
        None => headers.push((key.to_string(), value.to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn forward(
    store: &AccountStore,
    provider_id: &str,
    account_id: &str,
    body: &Value,
    client_protocol: DecisionProtocol,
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
    let Some(upstream_protocol) = DecisionProtocol::from_custom_protocol(&protocol_owned) else {
        return Err(GatewayError::bad_request(format!(
            "自定义提供商「{}」当前模型未配置为决策协议（当前为 {protocol_owned}），请在模型管理中调整为 Decisions 或 System One",
            custom_providers::label_of(provider_id).unwrap_or_else(|| provider_id.to_string()),
        ))
        .with_code("decision_not_supported"));
    };
    telemetry.note_upstream_protocol(upstream_protocol.as_str());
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
    let url = resolve_endpoint_url(&base_url, upstream_protocol, &quirks.url_suffix);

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

    let (mut outbound, translation_ctx) =
        decision_proto::translate_request(body, client_protocol, upstream_protocol, &wire_model)
            .map_err(GatewayError::bad_request)?;
    quirks.apply_extra_body(&mut outbound);

    let api_key = credential.api_key.trim();
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !api_key.is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
    }
    let is_opencode_go_model = is_opencode_host(&base_url)
        && wire_model.to_ascii_lowercase().starts_with("opencode-go/");
    if custom_providers::is_opencode_go_endpoint(&base_url) || is_opencode_go_model {
        let session = emulation::session_id(&decision_session_seed(&outbound));
        emulation::apply_go_headers(&mut headers, &session);
    } else if quirks.emulate_opencode {
        let session = emulation::session_id(&decision_session_seed(&outbound));
        emulation::apply_headers(&mut headers, api_key, &session);
    }
    let is_volcengine = is_volcengine_ark_host(&base_url)
        || provider
            .get("presetKey")
            .and_then(Value::as_str)
            .is_some_and(|key| key.eq_ignore_ascii_case("volcengine-ark"));
    if upstream_protocol == DecisionProtocol::SystemOne && is_volcengine {
        upsert_header(&mut headers, "ark-beta-systemone-api", "true");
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
        .map_err(|error| GatewayError::with_status(500, format!("决策请求体序列化失败: {error}")))?;
    telemetry.note_attempt_body_bytes(payload.len().min(i64::MAX as usize) as i64);
    telemetry.note_phase(LogPhase::Waiting);

    logging::verbose(
        "[CustomProvider]",
        &format!(
            "POST {url} protocol={}<-{} model={} account={account_id} 出口={}",
            upstream_protocol.as_str(),
            client_protocol.as_str(),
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
        .map_err(|_| GatewayError::with_status(502, "读取上游决策错误响应超时"))?;
        return Err(errors::from_detail(status, &detail, &response_headers));
    }

    let bytes = read_json_bytes(response, status, budget, telemetry, "决策").await?;
    let upstream_body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| GatewayError::with_status(502, "上游决策响应不是有效 JSON"))?;
    if upstream_body
        .get("error")
        .is_some_and(|error| !error.is_null())
    {
        let detail = detail_from_payload(&upstream_body, "上游决策接口返回错误");
        return Err(errors::from_detail(status, &detail, &response_headers));
    }
    if let Some(usage) = upstream_body.get("usage") {
        telemetry.report_usage(usage);
    }
    let translated = decision_proto::translate_response(upstream_body, &translation_ctx, &requested)
        .map_err(|message| GatewayError::with_status(502, message))?;
    Ok(ForwardOutcome::Completion { body: translated })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_endpoint_url_handles_standard_opencode_and_volcengine() {
        assert_eq!(
            resolve_endpoint_url("https://api.openai.com/v1", DecisionProtocol::Decisions, ""),
            "https://api.openai.com/v1/decisions"
        );
        assert_eq!(
            resolve_endpoint_url("https://api.typesafe.ai/v1", DecisionProtocol::SystemOne, ""),
            "https://api.typesafe.ai/v1/systemone"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://opencode.ai/inference/v1",
                DecisionProtocol::SystemOne,
                ""
            ),
            "https://opencode.ai/inference/systemone/v1/systemone"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://opencode.ai/zen/go/v1",
                DecisionProtocol::SystemOne,
                ""
            ),
            "https://opencode.ai/inference/systemone/v1/systemone"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://ark.cn-beijing.volces.com/api/v3",
                DecisionProtocol::SystemOne,
                ""
            ),
            "https://ark.cn-beijing.volces.com/api/v1/systemone"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://ark.cn-beijing.volces.com/api/coding/v3",
                DecisionProtocol::SystemOne,
                ""
            ),
            "https://ark.cn-beijing.volces.com/api/v1/systemone"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://ark.cn-beijing.volces.com/api/v1",
                DecisionProtocol::SystemOne,
                ""
            ),
            "https://ark.cn-beijing.volces.com/api/v1/systemone"
        );
    }
}
