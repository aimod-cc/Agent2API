//! 自定义 Responses 的开头先由本次尝试独占：只在明确没有输出的阶段接受流内 429。

use std::{io, time::Duration};

use axum::http::{HeaderMap, HeaderValue};
use bytes::Bytes;
use futures::{stream::BoxStream, StreamExt};
use serde_json::{json, Value};

use super::{event_json, event_name, next_frame_end, stream_error, MAX_EVENT_BYTES};
use crate::server::core::providers::adapter::UpstreamErrorClass;
use crate::server::core::upstream::{cancellation, error_policy, retry_after};
use crate::server::errors::{GatewayError, PluginErrorMetadata};
use crate::server::logging;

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
