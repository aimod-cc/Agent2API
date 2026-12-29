//! GitHub Copilot 订阅错误分类：区分令牌过期、配额限流、内容拦截与终态错误。

use serde_json::Value;

use crate::server::core::providers::adapter::UpstreamErrorClass;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::http;

pub(super) fn classify(status: u16, body: &Value) -> UpstreamErrorClass {
    let status = if (200..300).contains(&status) {
        502
    } else {
        status
    };
    let detail = body
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/error/message").and_then(Value::as_str))
        .or_else(|| body.pointer("/error/details").and_then(Value::as_str))
        .or_else(|| body.get("error_description").and_then(Value::as_str))
        .unwrap_or("上游拒绝了本次请求");
    let detail: String = detail
        .chars()
        .filter(|ch| !ch.is_control() || matches!(*ch, '\n' | '\t'))
        .take(2000)
        .collect();
    let lower_detail = detail.to_ascii_lowercase();
    let code = http::error_code(body).unwrap_or_default().to_ascii_lowercase();
    let message = format!("Copilot 返回 {status}：{detail}");

    if status == 401 {
        return UpstreamErrorClass::TokenExpired { message };
    }
    let content_blocked = matches!(
        code.as_str(),
        "content_filter" | "content_policy_violation" | "responsible_ai"
    ) || lower_detail.contains("responsible ai")
        || lower_detail.contains("content management policy")
        || lower_detail.contains("content_filter");
    if content_blocked && matches!(status, 400 | 403 | 422) {
        return UpstreamErrorClass::ContentBlocked {
            status,
            message,
            upstream_code: None,
        };
    }
    let quota = status == 429
        || status == 402
        || matches!(
            code.as_str(),
            "quota_exceeded"
                | "insufficient_quota"
                | "rate_limit_exceeded"
                | "rate_limit_reached"
                | "usage_limit_reached"
        )
        || lower_detail.contains("quota")
        || lower_detail.contains("rate limit");
    if quota && status != 400 {
        let reset_at = parse_reset_ms(body)
            .or_else(|| body.get("error").and_then(parse_reset_ms))
            .filter(|at| *at > logging::now_ms());
        return UpstreamErrorClass::QuotaLimited {
            reset_at,
            message,
            upstream_code: None,
            status,
        };
    }
    UpstreamErrorClass::Fatal {
        status,
        message,
        upstream_code: None,
    }
}

pub(super) fn classify_conversation(error: &GatewayError) -> UpstreamErrorClass {
    let body = serde_json::json!({
        "message": error.message,
        "code": error.code,
        "retry_after_seconds": error.retry_after_secs,
    });
    classify(u16::try_from(error.status_code).unwrap_or(500), &body)
}

fn parse_reset_ms(value: &Value) -> Option<i64> {
    for key in ["reset_at", "resets_at", "quota_reset_date"] {
        if let Some(raw) = value.get(key) {
            if let Some(text) = raw.as_str() {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(text) {
                    return Some(dt.timestamp_millis());
                }
            }
            if let Some(num) = raw.as_i64().filter(|n| *n > 0) {
                return if num < 100_000_000_000 {
                    num.checked_mul(1000)
                } else {
                    Some(num)
                };
            }
        }
    }
    for key in ["retry_after", "retry_after_seconds", "resets_in_seconds"] {
        if let Some(secs) = value
            .get(key)
            .and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
            .filter(|s| s.is_finite() && (0.0..=31_536_000.0).contains(s))
        {
            return logging::now_ms().checked_add((secs * 1000.0) as i64);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_auth_quota_content_and_fatal() {
        assert!(matches!(
            classify(401, &json!({ "error": { "message": "expired" } })),
            UpstreamErrorClass::TokenExpired { .. }
        ));
        assert!(matches!(
            classify(429, &json!({ "message": "rate limit", "retry_after_seconds": 30 })),
            UpstreamErrorClass::QuotaLimited { reset_at: Some(_), status: 429, .. }
        ));
        assert!(matches!(
            classify(400, &json!({ "error": { "code": "content_filter", "message": "blocked by responsible ai" } })),
            UpstreamErrorClass::ContentBlocked { .. }
        ));
        assert!(matches!(
            classify(404, &json!({ "error": { "message": "model not found" } })),
            UpstreamErrorClass::Fatal { status: 404, .. }
        ));
    }
}
