//! 自定义 Responses 的开头先由本次尝试独占：只在明确没有输出的阶段接受流内 429。

use std::{io, time::Duration};

use axum::http::{HeaderMap, HeaderValue};
use bytes::Bytes;
use futures::{stream::BoxStream, StreamExt};
use serde_json::{json, Value};

use super::{event_json, event_name, next_frame_end, stream_error, MAX_EVENT_BYTES};
use crate::server::core::debug_traffic::TrafficCapture;
use crate::server::core::providers::adapter::{ProviderAdapter, UpstreamErrorClass};
use crate::server::core::upstream::{cancellation, error_policy, retry_after};
use crate::server::errors::{GatewayError, PluginErrorMetadata};
use crate::server::logging;

pub(crate) struct AdapterCheckFailure {
    pub(crate) class: UpstreamErrorClass,
    pub(crate) body: Value,
    pub(crate) error: GatewayError,
}

type Source = BoxStream<'static, Result<Bytes, io::Error>>;
const MAX_PREFIX_BYTES: usize = 1024 * 1024;
const MAX_PREFIX_EVENTS: usize = 256;

// 非明确拒绝（断线、前导超限等）不能证明上游没执行。沿用已有的禁止重放规则。
fn unconfirmed(status: i32, message: &str) -> GatewayError {
    GatewayError::with_status(status, message)
        .with_code("upstream_submission_unconfirmed")
        .with_reason(super::UNCONFIRMED_START)
}

pub(super) async fn check(
    source: Source,
    status: u16,
    reset_at: Option<i64>,
    budget: Duration,
) -> Result<Source, GatewayError> {
    tokio::time::timeout(budget, read_start(source, status, reset_at))
        .await
        .map_err(|_| unconfirmed(504, "等待上游 Responses 首段有效输出超时"))?
}

async fn read_start(
    mut source: Source,
    status: u16,
    reset_at: Option<i64>,
) -> Result<Source, GatewayError> {
    let mut prefix = Vec::new();
    let (mut start, mut scan, mut line_start, mut events) = (0, 0, 0, 0);
    while let Some(item) = source.next().await {
        let chunk = item.map_err(|err| {
            let error = stream_error(err);
            if error.status_code == cancellation::MANUAL_TERMINATED_STATUS as i32 {
                error
            } else {
                unconfirmed(error.status_code, &error.message)
            }
        })?;
        // 一块网络数据可以包含整份回答；只拷贝受限的前缀，其余字节原封不动接回去。
        let take = chunk
            .len()
            .min(MAX_PREFIX_BYTES + MAX_EVENT_BYTES - prefix.len());
        prefix.extend_from_slice(&chunk[..take]);
        while let Some(end) = next_frame_end(&prefix, &mut scan, &mut line_start) {
            if end - start > MAX_EVENT_BYTES {
                return Err(unconfirmed(502, "上游原生事件超过 8 MiB，已停止接收"));
            }
            if !is_prelude(&prefix[start..end], status, reset_at)? {
                let tail = chunk.slice(take..);
                let replay = [Bytes::from(prefix), tail]
                    .into_iter()
                    .filter(|b| !b.is_empty())
                    .map(Ok);
                return Ok(futures::stream::iter(replay).chain(source).boxed());
            }
            start = end;
            events += 1;
            if start > MAX_PREFIX_BYTES || events > MAX_PREFIX_EVENTS {
                return Err(unconfirmed(
                    502,
                    "上游 Responses 在有效输出前发送了过多前导事件",
                ));
            }
        }
        if take != chunk.len() || prefix.len() - start > MAX_EVENT_BYTES {
            return Err(unconfirmed(502, "上游原生事件超过 8 MiB，已停止接收"));
        }
    }
    Err(unconfirmed(502, "上游 Responses 在有效输出前断开"))
}

fn empty(value: &Value) -> bool {
    value.is_null() || value.as_str() == Some("") || value.as_array().is_some_and(Vec::is_empty)
}

/// true = 只属于本轮尝试的前导；false = 交还原生流，从此不再切号。
fn is_prelude(frame: &[u8], status: u16, reset_at: Option<i64>) -> Result<bool, GatewayError> {
    let name = event_name(frame);
    let event = match event_json(frame) {
        Ok(Some(event)) => event,
        Ok(None) => return Ok(matches!(name, "" | "ping" | "keepalive" | "heartbeat")),
        Err(_) => return Ok(false), // 畸形事件仍由原生流报错，不以此重放。
    };
    let kind = event["type"].as_str().unwrap_or(name);
    if !name.is_empty() && name != kind {
        return Ok(false);
    }
    let response = &event["response"];
    if !empty(&response["output"]) || response["background"] == true {
        return Ok(false);
    }
    if matches!(kind, "error" | "response.failed") {
        return match limit_error(&event, status, reset_at) {
            Some(error) => Err(error),
            None => Ok(false),
        };
    }
    if !event["error"].is_null() || !response["error"].is_null() {
        return Ok(false);
    }
    Ok(match kind {
        "ping" | "keepalive" | "heartbeat" | "response.created" | "response.in_progress" => true,
        "response.output_item.added" => {
            let item = &event["item"];
            matches!(item["type"].as_str(), Some("message" | "reasoning"))
                && ["content", "summary", "text", "encrypted_content"]
                    .iter()
                    .all(|key| empty(&item[key]))
        }
        "response.content_part.added" | "response.reasoning_summary_part.added" => {
            let part = &event["part"];
            matches!(
                part["type"].as_str(),
                Some("output_text" | "summary_text" | "reasoning_text" | "refusal")
            ) && ["text", "refusal", "annotations", "logprobs"]
                .iter()
                .all(|key| empty(&part[key]))
        }
        "response.output_text.delta"
        | "response.refusal.delta"
        | "response.reasoning_text.delta"
        | "response.reasoning_summary_text.delta" => event["delta"].as_str() == Some(""),
        // 工具（含服务端工具）、加密思考、正常结束及未来的扩展都不能安全丢弃。
        _ => false,
    })
}

fn limit_error(event: &Value, status: u16, header_reset: Option<i64>) -> Option<GatewayError> {
    let nested = event
        .pointer("/response/error")
        .filter(|v| v.is_object())
        .unwrap_or(&event["error"]);
    let sources = [nested, event];
    let mut code = None;
    let mut is_429 = false;
    for value in sources {
        match &value["code"] {
            Value::Null => (),
            Value::String(s) if rate_code(s) => code = Some(s.as_str()),
            other if status_429(other) => is_429 = true,
            _ => return None, // 具体的非限流业务码优先于 429 外壳。
        }
        is_429 |= ["status", "status_code", "http_status"]
            .iter()
            .any(|key| status_429(&value[key]));
    }
    let code = match (code, nested["type"].as_str()) {
        (Some(code), _) => code,
        (None, Some(kind)) if rate_code(kind) => kind,
        (None, None | Some("error")) if is_429 => "429",
        _ => return None,
    };
    let message = sources
        .iter()
        .find_map(|v| v["message"].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("请求被上游限流");
    let message: String = message.chars().take(500).collect();
    let now = logging::now_ms();
    let reset_at = sources.iter().fold(header_reset, |at, value| {
        at.max(error_policy::reset_from_body(value, now))
            .max(embedded_reset(&value["headers"]))
    });
    let class = UpstreamErrorClass::QuotaLimited {
        status: 429,
        message: format!("上游 HTTP {status}，输出前流内限流：{message}"),
        upstream_code: None,
        reset_at,
    };
    let mut error = error_policy::classified_error(&class, &json!({"code": code}));
    let scope = sources.iter().find_map(|value| {
        value
            .get("credential_scope")
            .or_else(|| value.get("credentialScope"))
            .and_then(Value::as_str)
            .filter(|s| {
                matches!(
                    *s,
                    "model"
                        | "account"
                        | "provider"
                        | "credential"
                        | "subscription"
                        | "oauth"
                        | "token"
                )
            })
    });
    if let Some(scope) = scope {
        error.plugin_metadata = Some(PluginErrorMetadata {
            reset_at,
            credential_scope: Some(scope.into()),
            provider_code: Some(code.into()),
            account_semantic: None,
        });
    }
    Some(retry_after::with_reset(error, reset_at))
}

fn rate_code(code: &str) -> bool {
    matches!(
        code,
        "rate_limit_exceeded" | "too_many_requests" | "rate_limit_error"
    )
}

fn status_429(value: &Value) -> bool {
    value.as_u64() == Some(429) || value.as_str() == Some("429")
}

fn embedded_reset(headers: &Value) -> Option<i64> {
    let mut allowed = HeaderMap::new();
    for (name, value) in headers.as_object()? {
        let key = if name.eq_ignore_ascii_case("retry-after") {
            "retry-after"
        } else if name.eq_ignore_ascii_case("retry-after-ms") {
            "retry-after-ms"
        } else {
            continue;
        };
        let value = value
            .as_array()
            .and_then(|items| items.first())
            .unwrap_or(value);
        if let Some(seconds) = value.as_u64() {
            allowed.insert(key, HeaderValue::from(seconds));
        } else if let Some(text) = value.as_str().filter(|s| s.len() <= 96) {
            if let Ok(v) = HeaderValue::from_str(text) {
                allowed.insert(key, v);
            }
        }
    }
    retry_after::reset_at(&allowed)
}
pub(crate) async fn check_for_adapter(
    source: Source,
    status: u16,
    reset_at: Option<i64>,
    budget: Duration,
    adapter: &dyn ProviderAdapter,
    capture: Option<&TrafficCapture>,
) -> Result<Source, AdapterCheckFailure> {
    tokio::time::timeout(
        budget,
        read_start_for_adapter(source, status, reset_at, adapter, capture),
    )
    .await
    .unwrap_or_else(|_| {
        Err(fatal_failure(unconfirmed(
            504,
            "等待上游 Responses 首段有效输出超时",
        )))
    })
}

fn fatal_failure(error: GatewayError) -> AdapterCheckFailure {
    let status = u16::try_from(error.status_code).unwrap_or(502);
    let body = json!({
        "code": error.code,
        "message": error.message,
    });
    let class = UpstreamErrorClass::Fatal {
        status,
        message: error.message.clone(),
        upstream_code: error.upstream_code,
    };
    AdapterCheckFailure { class, body, error }
}

async fn read_start_for_adapter(
    mut source: Source,
    status: u16,
    reset_at: Option<i64>,
    adapter: &dyn ProviderAdapter,
    capture: Option<&TrafficCapture>,
) -> Result<Source, AdapterCheckFailure> {
    let mut prefix = Vec::new();
    let (mut start, mut scan, mut line_start, mut events) = (0, 0, 0, 0);
    while let Some(item) = source.next().await {
        let chunk = match item {
            Ok(chunk) => chunk,
            Err(err) => {
                if let Some(capture) = capture {
                    if !prefix.is_empty() {
                        capture.push(&prefix);
                    }
                }
                let error = stream_error(err);
                let error = if error.status_code == cancellation::MANUAL_TERMINATED_STATUS as i32 {
                    error
                } else {
                    unconfirmed(error.status_code, &error.message)
                };
                return Err(fatal_failure(error));
            }
        };
        let take = chunk
            .len()
            .min(MAX_PREFIX_BYTES + MAX_EVENT_BYTES - prefix.len());
        prefix.extend_from_slice(&chunk[..take]);
        while let Some(end) = next_frame_end(&prefix, &mut scan, &mut line_start) {
            if end - start > MAX_EVENT_BYTES {
                if let Some(capture) = capture {
                    capture.push(&prefix);
                }
                return Err(fatal_failure(unconfirmed(
                    502,
                    "上游原生事件超过 8 MiB，已停止接收",
                )));
            }
            match is_prelude_for_adapter(&prefix[start..end], status, reset_at, adapter).await {
                Ok(true) => {}
                Ok(false) => {
                    let tail = chunk.slice(take..);
                    let replay = [Bytes::from(prefix), tail]
                        .into_iter()
                        .filter(|b| !b.is_empty())
                        .map(Ok);
                    return Ok(futures::stream::iter(replay).chain(source).boxed());
                }
                Err(failure) => {
                    if let Some(capture) = capture {
                        capture.push(&prefix);
                    }
                    return Err(failure);
                }
            }
            start = end;
            events += 1;
            if start > MAX_PREFIX_BYTES || events > MAX_PREFIX_EVENTS {
                if let Some(capture) = capture {
                    capture.push(&prefix);
                }
                return Err(fatal_failure(unconfirmed(
                    502,
                    "上游 Responses 在有效输出前发送了过多前导事件",
                )));
            }
        }
        if take != chunk.len() || prefix.len() - start > MAX_EVENT_BYTES {
            if let Some(capture) = capture {
                capture.push(&prefix);
            }
            return Err(fatal_failure(unconfirmed(
                502,
                "上游原生事件超过 8 MiB，已停止接收",
            )));
        }
    }
    if let Some(capture) = capture {
        if !prefix.is_empty() {
            capture.push(&prefix);
        }
    }
    Err(fatal_failure(unconfirmed(
        502,
        "上游 Responses 在有效输出前断开",
    )))
}

async fn is_prelude_for_adapter(
    frame: &[u8],
    status: u16,
    reset_at: Option<i64>,
    adapter: &dyn ProviderAdapter,
) -> Result<bool, AdapterCheckFailure> {
    let name = event_name(frame);
    let event = match event_json(frame) {
        Ok(Some(event)) => event,
        Ok(None) => return Ok(matches!(name, "" | "ping" | "keepalive" | "heartbeat")),
        Err(_) => return Ok(false),
    };
    let kind = event["type"].as_str().unwrap_or(name);
    if !name.is_empty() && name != kind {
        return Ok(false);
    }
    let response = &event["response"];
    if !empty(&response["output"]) || response["background"] == true {
        return Ok(false);
    }
    if matches!(kind, "error" | "response.failed") {
        if let Some(failure) = adapter_limit_error(&event, status, reset_at, adapter).await {
            return Err(failure);
        }
        return Ok(false);
    }
    if !event["error"].is_null() || !response["error"].is_null() {
        return Ok(false);
    }
    Ok(is_prelude_kind(kind, &event))
}

fn is_prelude_kind(kind: &str, event: &Value) -> bool {
    match kind {
        "ping" | "keepalive" | "heartbeat" | "response.created" | "response.in_progress" => true,
        "response.output_item.added" => {
            let item = &event["item"];
            matches!(item["type"].as_str(), Some("message" | "reasoning"))
                && ["content", "summary", "text", "encrypted_content"]
                    .iter()
                    .all(|key| empty(&item[key]))
        }
        "response.content_part.added" | "response.reasoning_summary_part.added" => {
            let part = &event["part"];
            matches!(
                part["type"].as_str(),
                Some("output_text" | "summary_text" | "reasoning_text" | "refusal")
            ) && ["text", "refusal", "annotations", "logprobs"]
                .iter()
                .all(|key| empty(&part[key]))
        }
        "response.output_text.delta"
        | "response.refusal.delta"
        | "response.reasoning_text.delta"
        | "response.reasoning_summary_text.delta" => event["delta"].as_str() == Some(""),
        _ => false,
    }
}

fn extract_error_body(event: &Value) -> Value {
    let nested = event
        .pointer("/response/error")
        .filter(|v| v.is_object())
        .or_else(|| event.get("error").filter(|v| v.is_object()));
    let mut map = serde_json::Map::new();
    if let Some(nested_obj) = nested.and_then(Value::as_object) {
        map.insert("error".to_string(), Value::Object(nested_obj.clone()));
        for key in ["code", "type", "message", "status", "detail", "scope", "credential_scope", "credentialScope"] {
            if let Some(value) = nested_obj.get(key) {
                map.insert(key.to_string(), value.clone());
            }
        }
    }
    for key in ["code", "message", "status", "detail", "scope", "credential_scope", "credentialScope"] {
        if !map.contains_key(key) {
            if let Some(value) = event.get(key) {
                map.insert(key.to_string(), value.clone());
            }
        }
    }
    Value::Object(map)
}

async fn adapter_limit_error(
    event: &Value,
    status: u16,
    header_reset: Option<i64>,
    adapter: &dyn ProviderAdapter,
) -> Option<AdapterCheckFailure> {
    let mut body = extract_error_body(event);
    let classified = adapter.classify_error_async(status, &body).await;
    if let UpstreamErrorClass::QuotaLimited {
        reset_at: class_reset,
        message,
        upstream_code,
        status: class_status,
    } = classified
    {
        let nested = event
            .pointer("/response/error")
            .filter(|v| v.is_object())
            .unwrap_or(&event["error"]);
        let now = logging::now_ms();
        let reset_at = [nested, event].iter().fold(header_reset.max(class_reset), |at, value| {
            at.max(error_policy::reset_from_body(value, now))
                .max(embedded_reset(&value["headers"]))
        });
        let status_out = if (200..300).contains(&class_status) {
            429
        } else {
            class_status
        };
        let is_siwc_limit = crate::server::core::providers::chatgpt_subscription::error::is_subscription_sharing_usage_limit(&body)
            || body.get("code").and_then(Value::as_str)
                == Some("subscription_sharing_usage_limit_exceeded");
        if is_siwc_limit {
            if let Some(map) = body.as_object_mut() {
                map.insert(
                    "code".to_string(),
                    Value::String("subscription_sharing_usage_limit_exceeded".to_string()),
                );
                map.entry("scope".to_string())
                    .or_insert_with(|| Value::String("account".to_string()));
            }
        }
        let class = UpstreamErrorClass::QuotaLimited {
            status: status_out,
            message: format!("上游 HTTP {status}，输出前流内限流：{message}"),
            upstream_code,
            reset_at,
        };
        let error = retry_after::with_reset(error_policy::classified_error(&class, &body), reset_at);
        return Some(AdapterCheckFailure { class, body, error });
    }
    let error = limit_error(event, status, header_reset)?;
    let class = error.conversation_class.clone().unwrap_or_else(|| {
        UpstreamErrorClass::QuotaLimited {
            status: 429,
            message: error.message.clone(),
            upstream_code: None,
            reset_at: None,
        }
    });
    Some(AdapterCheckFailure { class, body, error })
}
