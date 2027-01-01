use serde_json::Value;

use crate::server::config::error_policy::{CooldownScope, ErrorKind, PluginErrorClassification};
use crate::server::core::providers::adapter::UpstreamErrorClass;
use crate::server::errors::GatewayError;

pub(super) fn candidate_codes(body: &Value) -> Vec<String> {
    let mut codes = Vec::new();
    for key in ["providerCode", "provider_code", "code", "upstreamCode", "upstream_code", "type"] {
        for value in [body, &body["error"], &body["detail"]] {
            if let Some(text) = value.get(key).and_then(Value::as_str)
                .filter(|text| !text.is_empty() && text.len() <= 256 && !text.chars().any(char::is_control))
            {
                if !codes.iter().any(|existing| existing == text) {
                    codes.push(text.to_string());
                }
            }
            if let Some(number) = value.get(key).and_then(Value::as_i64) {
                let text = number.to_string();
                if !codes.iter().any(|existing| existing == &text) {
                    codes.push(text);
                }
            }
        }
    }
    codes
}

pub(super) fn machine_code(body: &Value) -> String {
    candidate_codes(body).into_iter().next().unwrap_or_default()
}

pub(super) fn match_classification<'a>(
    classifications: &'a [PluginErrorClassification],
    status: u16,
    codes: &[String],
) -> Option<&'a PluginErrorClassification> {
    let mut best: Option<(&PluginErrorClassification, (bool, bool))> = None;
    for item in classifications {
        let code_ok = item.codes.is_empty() || item.codes.iter().any(|c| codes.iter().any(|cand| cand == c));
        let status_ok = item.statuses.is_empty() || item.statuses.contains(&status);
        if !code_ok || !status_ok { continue; }
        let score = (!item.codes.is_empty(), !item.statuses.is_empty());
        if best.is_none_or(|(_, prev)| score > prev) {
            best = Some((item, score));
        }
    }
    best.map(|(item, _)| item)
}

pub(super) fn kind(
    provider: &str,
    class: &UpstreamErrorClass,
    status: u16,
    code: &str,
    codes: &[String],
    classifications: &[PluginErrorClassification],
) -> ErrorKind {
    if let Some(declared) = match_classification(classifications, status, codes) {
        return declared.kind;
    }
    if matches!(class, UpstreamErrorClass::ContentBlocked { .. }) { return ErrorKind::Content; }
    if matches!(class, UpstreamErrorClass::TokenExpired { .. }) { return ErrorKind::Auth; }
    let upstream = match class {
        UpstreamErrorClass::QuotaLimited { upstream_code, .. } | UpstreamErrorClass::Fatal { upstream_code, .. } => *upstream_code,
        _ => None,
    }.or_else(|| codes.iter().find_map(|cand| cand.parse::<i64>().ok()));
    if classifications.is_empty() && matches!(provider, "workbuddy" | "workbuddy-intl") {
        if matches!(upstream, Some(14003 | 6001 | 6002 | 6005 | 6006)) { return ErrorKind::Transient; }
        if matches!(upstream, Some(14001 | 14012 | 14013 | 14014 | 14018 | 14019)) { return ErrorKind::Quota; }
        if matches!(upstream, Some(6003 | 6004)) { return ErrorKind::RateLimit; }
    }
    if classifications.is_empty() && matches!(provider, "zcode" | "zcode-intl") {
        if matches!(upstream, Some(1005 | 1308 | 1310)) { return ErrorKind::Quota; }
        if upstream == Some(1113) { return ErrorKind::Balance; }
    }
    if status == 402 || matches!(code, "insufficient_balance" | "balance_insufficient" | "billing_hard_limit_reached"
        | "payment_required" | "credit_balance_exhausted" | "credit_balance_too_low") { return ErrorKind::Balance; }
    if matches!(code, "quota_exhausted" | "quota_exceeded" | "insufficient_quota" | "usage_limit_reached" | "monthly_request_count"
        | "quota_limit_reached" | "organization_spend_limit_exceeded" | "project_spend_limit_exceeded"
        | "organization_usage_limit_exceeded" | "subscription_sharing_usage_limit_exceeded") { return ErrorKind::Quota; }
    if matches!(code, "account_model_unavailable" | "account_model_permissions_unknown" | "model_not_available_for_account"
        | "model_not_available" | "model_not_found" | "unsupported" | "no_method" | "not_implemented" | "route_not_supported"
        | "subscription_sharing_route_not_supported" | "subscription_sharing_unsupported_capability") || status == 501 { return ErrorKind::Unsupported; }
    if matches!(code, "content_policy_violation" | "content_filter" | "content_blocked" | "content_policy_rejected"
        | "workbuddy_content_blocked" | "prohibited_content" | "refusal" | "safety" | "runtime_sdk_content") { return ErrorKind::Content; }
    if matches!(status, 400 | 413 | 422) || matches!(code, "context_length_exceeded" | "payload_too_large" | "invalid_request_error"
        | "invalid_request" | "invalid_prompt" | "context_window_exceeded" | "model_context_window_exceeded"
        | "request_too_large" | "prompt_too_long" | "input_too_long") { return ErrorKind::BadRequest; }
    if status == 429 || matches!(class, UpstreamErrorClass::QuotaLimited { .. }) { return ErrorKind::RateLimit; }
    if matches!(status, 408 | 500 | 502 | 503 | 504) { return ErrorKind::Transient; }
    if status == 401 { return ErrorKind::Auth; }
    ErrorKind::Unknown
}

/// 识别上游返回的上下文窗口/输入长度超限错误（用于事后解绑粘滞并顺延切换更大上下文提供商，且不惩罚原渠道）。
pub(super) fn is_context_length_exceeded(
    status: u16,
    codes: &[String],
    body: &Value,
    class: &UpstreamErrorClass,
) -> bool {
    if status == 413 {
        return true;
    }
    if codes.iter().any(|cand| {
        matches!(
            cand.to_ascii_lowercase().as_str(),
            "context_length_exceeded"
                | "context_window_exceeded"
                | "model_context_window_exceeded"
                | "payload_too_large"
                | "request_too_large"
                | "prompt_too_long"
                | "input_too_long"
        )
    }) {
        return true;
    }
    if !matches!(status, 400 | 413 | 422) {
        return false;
    }
    let mut parts: Vec<&str> = Vec::new();
    for candidate in [
        body.get("message").and_then(Value::as_str),
        body.pointer("/error/message").and_then(Value::as_str),
        body.pointer("/detail/message").and_then(Value::as_str),
    ] {
        if let Some(text) = candidate.map(str::trim).filter(|text| !text.is_empty()) {
            parts.push(text);
        }
    }
    let class_message = match class {
        UpstreamErrorClass::QuotaLimited { message, .. }
        | UpstreamErrorClass::ContentBlocked { message, .. }
        | UpstreamErrorClass::Fatal { message, .. }
        | UpstreamErrorClass::TokenExpired { message } => message.trim(),
    };
    if !class_message.is_empty() && !parts.contains(&class_message) {
        parts.push(class_message);
    }
    if parts.is_empty() {
        return false;
    }
    let lower: String = parts.join(" ").chars().take(4096).collect::<String>().to_lowercase();
    let has_specific_phrase = [
        "maximum context length",
        "context length exceeded",
        "context_length_exceeded",
        "context window exceeded",
        "context_window_exceeded",
        "exceeds the model's maximum context",
        "exceeds maximum context",
        "exceed context limit",
        "exceeds context limit",
        "exceeds the context window",
        "exceeds the maximum number of tokens",
        "input token count",
        "payload size exceeds",
        "range of input length",
        "input text may be too long",
        "prompt is too long",
        "input is too long",
        "input length and max_tokens exceed",
        "maximum prompt length",
        "上下文长度超",
        "超出上下文",
        "超过上下文",
        "上下文超限",
        "上下文过长",
        "超过最大上下文",
        "超出最大上下文",
        "超过最大输入",
        "超出最大输入",
        "输入长度超",
        "输入过长",
        "提示词过长",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase));
    if has_specific_phrase {
        return true;
    }
    let has_rate_or_quota_word = [
        "rate limit",
        "ratelimit",
        "too many requests",
        "per minute",
        "per day",
        "daily",
        "monthly",
        "tpm",
        "quota",
        "限流",
        "过于频繁",
        "频率",
        "每分钟",
        "每日",
        "每月",
    ]
    .iter()
    .any(|word| lower.contains(word));
    if !has_rate_or_quota_word
        && ["too many tokens", "token limit exceeded"]
            .iter()
            .any(|phrase| lower.contains(phrase))
    {
        return true;
    }
    let has_max_tokens_exceeded_code = codes
        .iter()
        .any(|cand| cand.eq_ignore_ascii_case("max_tokens_exceeded"));
    has_max_tokens_exceeded_code
        && ["context", "prompt", "input", "上下文", "输入"]
            .iter()
            .any(|word| lower.contains(word))
}

/// 识别「429 外壳嵌套 402」或正文明确指出的余额/积分不足信号。
/// 先排除否定措辞（「不是余额不足」等）与限流措辞，防止将权限/限流错误误归为余额不足。
pub(super) fn balance_message_signal(body: &Value, class: &UpstreamErrorClass) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    for candidate in [
        body.get("message").and_then(Value::as_str),
        body.pointer("/error/message").and_then(Value::as_str),
        body.pointer("/detail/message").and_then(Value::as_str),
    ] {
        if let Some(text) = candidate.map(str::trim).filter(|text| !text.is_empty()) {
            parts.push(text);
        }
    }
    let class_message = match class {
        UpstreamErrorClass::QuotaLimited { message, .. }
        | UpstreamErrorClass::ContentBlocked { message, .. }
        | UpstreamErrorClass::Fatal { message, .. }
        | UpstreamErrorClass::TokenExpired { message } => message.trim(),
    };
    if !class_message.is_empty() && !parts.contains(&class_message) {
        parts.push(class_message);
    }
    if parts.is_empty() {
        return false;
    }
    let combined: String = parts.join(" ").chars().take(4096).collect();
    let lower = combined.to_lowercase();
    if [
        "不是余额不足",
        "非余额不足",
        "并非余额不足",
        "不是积分不足",
        "不是积分余额不足",
        "不是账号额度不足",
        "不是额度不足",
        "not insufficient",
        "not a balance",
    ]
    .iter()
    .any(|word| lower.contains(word))
    {
        return false;
    }
    if [
        "rate limit",
        "ratelimit",
        "too many requests",
        "too many",
        "限流",
        "过于频繁",
        "频率",
        "rpm",
        "tpm",
        "qps",
        "并发",
    ]
    .iter()
    .any(|word| lower.contains(word))
    {
        return false;
    }
    [
        "上游返回 402",
        "上游返回 http 402",
        "http 402",
        "status 402",
        "status: 402",
        "\"status\":402",
        "payment required",
        "payment_required",
        "积分余额不足",
        "余额不足",
        "积分不足",
        "积分已用完",
        "积分耗尽",
        "没有可用积分",
        "可用积分为 0",
        "欠费",
        "余额已用完",
        "余额耗尽",
        "insufficient balance",
        "insufficient_balance",
        "insufficient credit",
        "insufficient_credit",
        "credit balance",
        "credits exhausted",
        "credit exhausted",
        "out of credit",
        "no credit",
        "billing hard limit",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// 上游正文声称的作用域。`provider` 也只按账号级采纳：一次上游错误不该让同家全部账号下线，
/// 提供商级冷却只来自管理员规则或插件声明的分类。
pub(super) fn scope(body: &Value) -> CooldownScope {
    match body.get("credentialScope").or_else(|| body.get("credential_scope")).or_else(|| body.get("scope")).and_then(Value::as_str) {
        Some("provider" | "account" | "credential" | "subscription" | "oauth" | "token") => CooldownScope::Account,
        _ => CooldownScope::Model,
    }
}

pub(in crate::server::core::upstream) fn reset(body: &Value, now: i64) -> Option<i64> {
    let mut latest = None;
    for value in [body, &body["error"], &body["detail"]] {
        for key in ["resetAt", "reset_at", "resetsAt", "resets_at"] {
            let at = value.get(key).and_then(|raw| raw.as_i64().or_else(|| raw.as_str()?.parse().ok())
                .or_else(|| chrono::DateTime::parse_from_rfc3339(raw.as_str()?).ok().map(|time| time.timestamp_millis()))).and_then(|at| {
                if (1..100_000_000_000).contains(&at) { at.checked_mul(1000) } else { Some(at) }
            });
            if let Some(at) = at.filter(|at| valid_reset(*at, now)) { latest = Some(latest.unwrap_or(at).max(at)); }
        }
        for key in ["retryAfterSecs", "retry_after_secs", "resets_in_seconds", "retryAfter"] {
            if let Some(at) = value.get(key).and_then(Value::as_u64).and_then(|seconds| i64::try_from(seconds).ok())
                .and_then(|seconds| seconds.checked_mul(1000)).and_then(|ms| now.checked_add(ms)).filter(|at| valid_reset(*at, now)) {
                latest = Some(latest.unwrap_or(at).max(at));
            }
        }
    }
    latest
}

fn valid_reset(at: i64, now: i64) -> bool {
    at > now && at <= (1_i64 << 53) - 1 && chrono::DateTime::from_timestamp_millis(at).is_some()
}

pub(in crate::server::core::upstream) fn detail(error: &GatewayError) -> Value {
    let mut body = serde_json::json!({ "code": error.code, "message": error.message, "upstreamCode": error.upstream_code });
    if let Some(metadata) = &error.plugin_metadata {
        if let Some(reset) = metadata.reset_at { body["resetAt"] = reset.into(); }
        if let Some(scope) = &metadata.credential_scope { body["credentialScope"] = scope.clone().into(); }
        if let Some(code) = &metadata.provider_code { body["providerCode"] = code.clone().into(); }
    }
    if let Some(seconds) = error.retry_after_secs { body["retryAfterSecs"] = seconds.into(); }
    body
}

pub(in crate::server::core::upstream) fn gateway_class(error: &GatewayError) -> UpstreamErrorClass {
    error.conversation_class.clone().unwrap_or_else(|| {
        if error.is_quota_limit() {
            UpstreamErrorClass::QuotaLimited { status: error.status_code as u16, message: error.message.clone(),
                upstream_code: error.upstream_code, reset_at: reset(&detail(error), crate::server::logging::now_ms()) }
        } else { UpstreamErrorClass::Fatal { status: error.status_code as u16, message: error.message.clone(), upstream_code: error.upstream_code } }
    })
}

pub(super) fn hard_stop(status: u16, code: &str, codes: &[String]) -> bool {
    let matches_stop_code = |item: &str| {
        item.ends_with("cleanup_unconfirmed")
            || item.starts_with("claude_session_")
            || matches!(
                item,
                "validation_required"
                    | "tabbit_submission_unconfirmed"
                    | "tabbit_account_changed"
                    | "tabbit_state_conflict"
                    | "claude_response_started"
                    | "account_origin_authorization_required"
                    | "plugin_busy"
                    | "gateway_busy"
                    | "account_busy"
                    | "account_queue_full"
                    | "gateway_shutting_down"
                    | "plugin_response_started"
                    | "plugin_resource_limit"
                    | "plugin_protocol_error"
                    | "plugin_trap"
                    | "native_helper_not_authorized"
                    | "native_helper_unavailable"
                    | "request_replay_blocked"
                    | "web_tools_invalid_request"
                    | "gateway_capability_missing"
                    | "aborted"
                    | "cancelled"
                    | "upstream_submission_unconfirmed"
                    | "runtime_invalid_error_metadata"
                    | "runtime_protocol_error"
                    | "runtime_stream_interrupted"
                    | "runtime_classification_unavailable"
                    | "runtime_transport_unavailable"
                    | "network_cleanup_unconfirmed"
                    | "builtin_runtime_error"
                    | "runtime_sdk_content"
                    | "image_output_uncertain"
                    | "image_result_uncertain"
                    | "image_download_failed"
                    | "codar_image_uncertain"
                    | "invalid_prompt"
            )
    };
    status == 499 || (!code.is_empty() && matches_stop_code(code)) || codes.iter().any(|item| matches_stop_code(item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::config::error_policy::{
        CooldownScope, DeclaredErrorPolicy, ErrorPolicySnapshot, PluginErrorClassification,
    };
    use crate::server::core::upstream::error_policy::decide_with_declared;
    use serde_json::json;

    #[test]
    fn nested_402_in_429_is_classified_as_account_balance() {
        let snapshot = ErrorPolicySnapshot::default();
        let class = UpstreamErrorClass::QuotaLimited {
            status: 429,
            message: "上游返回 429: 上游返回 402: 积分余额不足，请获取积分后再试".into(),
            upstream_code: None,
            reset_at: None,
        };
        let body = json!({
            "code": "loomy_quota",
            "message": "上游返回 429: 上游返回 402: 积分余额不足，请获取积分后再试"
        });
        let decision = decide_with_declared(&snapshot, &DeclaredErrorPolicy::default(), "loomy", "gpt-5", &class, 429, &body, false, false);
        assert_eq!(decision.kind, ErrorKind::Balance);
        assert_eq!(decision.scope, CooldownScope::Account);
        assert!(decision.rule.exponential);
        assert_eq!(decision.rule.fallback_cap_seconds, 21_600);
    }

    #[test]
    fn http_400_insufficient_balance_message_is_classified_as_account_balance() {
        let snapshot = ErrorPolicySnapshot::default();
        let class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "积分余额不足，请充值后重试（upstream_code 1000007）".into(),
            upstream_code: Some(1000007),
        };
        let body = json!({
            "upstream_code": 1000007,
            "message": "积分余额不足，请充值后重试（upstream_code 1000007）"
        });
        let decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "raccoon-plugin",
            "DeepSeek-V4.1-Flash-1214",
            &class,
            400,
            &body,
            false,
            false,
        );
        assert_eq!(decision.kind, ErrorKind::Balance);
        assert_eq!(decision.scope, CooldownScope::Account);
        assert!(decision.rule.exponential);
        assert_eq!(decision.rule.fallback_cap_seconds, 21_600);
    }

    #[test]
    fn http_400_request_shape_or_local_errors_are_not_reclassified_as_balance() {
        let snapshot = ErrorPolicySnapshot::default();
        let prompt_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "invalid_prompt: 积分余额不足".into(),
            upstream_code: None,
        };
        let prompt_body = json!({
            "code": "invalid_prompt",
            "message": "invalid_prompt: 积分余额不足"
        });
        let prompt_decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "raccoon-plugin",
            "m",
            &prompt_class,
            400,
            &prompt_body,
            false,
            false,
        );
        assert_eq!(prompt_decision.kind, ErrorKind::BadRequest);
        assert!(prompt_decision.hard_stop);

        // 多个候选错误码并存且请求形状错误码排在后面时，仍应命中排除，不被误归为 Balance
        let secondary_shape_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "context_length_exceeded: 积分余额不足".into(),
            upstream_code: None,
        };
        let secondary_shape_body = json!({
            "providerCode": "400",
            "error": { "code": "context_length_exceeded" },
            "message": "context_length_exceeded: 积分余额不足"
        });
        let secondary_shape_decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "raccoon-plugin",
            "m",
            &secondary_shape_class,
            400,
            &secondary_shape_body,
            false,
            false,
        );
        assert_eq!(secondary_shape_decision.kind, ErrorKind::BadRequest);

        let local_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "积分余额不足".into(),
            upstream_code: None,
        };
        let local_body = json!({ "message": "积分余额不足" });
        let local_decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "raccoon-plugin",
            "m",
            &local_class,
            400,
            &local_body,
            true,
            false,
        );
        assert_eq!(local_decision.kind, ErrorKind::BadRequest);

        let negated_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "请求参数错误，不是积分余额不足".into(),
            upstream_code: None,
        };
        let negated_body = json!({ "message": "请求参数错误，不是积分余额不足" });
        let negated_decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "raccoon-plugin",
            "m",
            &negated_class,
            400,
            &negated_body,
            false,
            false,
        );
        assert_eq!(negated_decision.kind, ErrorKind::BadRequest);
    }

    #[test]
    fn negated_and_rate_limit_messages_are_not_misclassified_as_balance() {
        let snapshot = ErrorPolicySnapshot::default();
        let declared = DeclaredErrorPolicy {
            classifications: vec![PluginErrorClassification {
                kind: ErrorKind::Unsupported,
                statuses: vec![],
                codes: vec!["1311".into()],
                scope: None,
                hard_stop: false,
            }],
            rules: vec![],
            semantics: vec![],
        };
        let zcode = UpstreamErrorClass::Fatal {
            status: 403,
            message: "ZCode 当前订阅未开放所选模型权限（1311），不是余额不足".into(),
            upstream_code: Some(1311),
        };
        let zcode_body = json!({ "code": 1311, "message": "ZCode 当前订阅未开放所选模型权限（1311），不是余额不足" });
        let zcode_decision = decide_with_declared(&snapshot, &declared, "zcode", "claude", &zcode, 403, &zcode_body, false, false);
        assert_eq!(zcode_decision.kind, ErrorKind::Unsupported);

        let rate = UpstreamErrorClass::QuotaLimited {
            status: 429,
            message: "AStudio 当前积分或额度不足，或请求过于频繁".into(),
            upstream_code: None,
            reset_at: None,
        };
        let rate_body = json!({ "message": "AStudio 当前积分或额度不足，或请求过于频繁" });
        let rate_decision = decide_with_declared(&snapshot, &DeclaredErrorPolicy::default(), "astudio", "m", &rate, 429, &rate_body, false, false);
        assert_eq!(rate_decision.kind, ErrorKind::RateLimit);
    }

    fn rate_limited() -> UpstreamErrorClass {
        UpstreamErrorClass::QuotaLimited {
            status: 429,
            message: "上游返回 429: too many requests".into(),
            upstream_code: None,
            reset_at: None,
        }
    }

    #[test]
    fn cooldown_cap_upstream_scope_provider_stays_within_account() {
        // 内置家的上游正文裸 scope: provider；默认「请求限流」规则的作用域是 Auto
        let snapshot = ErrorPolicySnapshot::default();
        let body = json!({ "code": "rate_limit", "scope": "provider" });
        let decision = decide_with_declared(&snapshot, &DeclaredErrorPolicy::default(), "loomy", "gpt-5", &rate_limited(), 429, &body, false, false);
        assert_eq!(decision.scope, CooldownScope::Account);
    }

    #[test]
    fn cooldown_cap_custom_credential_scope_provider_stays_within_account() {
        // 自定义端点把上游正文的 credential_scope 放进插件元数据，经 for_error_with 进入同一条判定
        let snapshot = ErrorPolicySnapshot::default();
        let mut error = GatewayError::with_status(429, "上游返回 429: too many requests");
        error.conversation_class = Some(rate_limited());
        error.plugin_metadata = Some(crate::server::errors::PluginErrorMetadata {
            reset_at: None, credential_scope: Some("provider".into()), provider_code: None, account_semantic: None,
        });
        let decision = crate::server::core::upstream::error_policy::for_error_with(&snapshot, "custom-demo", "gpt-4o", &error, false);
        assert_eq!(decision.scope, CooldownScope::Account);
    }

    #[test]
    fn cooldown_cap_upstream_scope_account_is_still_honored() {
        let snapshot = ErrorPolicySnapshot::default();
        let body = json!({ "code": "rate_limit", "scope": "account" });
        let decision = decide_with_declared(&snapshot, &DeclaredErrorPolicy::default(), "loomy", "gpt-5", &rate_limited(), 429, &body, false, false);
        assert_eq!(decision.scope, CooldownScope::Account);
    }

    #[test]
    fn cooldown_cap_rule_provider_scope_is_still_honored() {
        let mut snapshot = ErrorPolicySnapshot::default();
        snapshot.settings.rules.iter_mut().find(|rule| rule.kind == ErrorKind::RateLimit).expect("默认规则含请求限流").scope = CooldownScope::Provider;
        let body = json!({ "code": "rate_limit" });
        let decision = decide_with_declared(&snapshot, &DeclaredErrorPolicy::default(), "loomy", "gpt-5", &rate_limited(), 429, &body, false, false);
        assert_eq!(decision.scope, CooldownScope::Provider);
    }

    #[test]
    fn image_uncertain_and_download_failed_are_hard_stop_without_cooldown() {
        let snapshot = ErrorPolicySnapshot::default();
        for code in ["image_output_uncertain", "image_result_uncertain", "image_download_failed"] {
            let class = UpstreamErrorClass::Fatal {
                status: 502,
                message: "图片下载失败".into(),
                upstream_code: None,
            };
            let body = json!({ "code": code, "message": "图片下载失败" });
            let decision = decide_with_declared(&snapshot, &DeclaredErrorPolicy::default(), "workbuddy-intl", "hy-image-3.5", &class, 502, &body, false, false);
            assert!(decision.hard_stop, "{code} must hard_stop");
            assert!(!decision.switches(), "{code} must not switch accounts");
            assert!(!decision.cooldown(), "{code} must not trigger cooldown");
        }
    }

    #[test]
    fn invalid_prompt_is_bad_request_hard_stop_without_retry_or_cooldown() {
        let snapshot = ErrorPolicySnapshot::default();
        let class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "官方 Antigravity CLI 无法解析请求中的图片（image/jpeg）".into(),
            upstream_code: None,
        };
        let body = json!({
            "code": "invalid_prompt",
            "message": "官方 Antigravity CLI 无法解析请求中的图片（image/jpeg）"
        });
        let decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "antigravity",
            "gemini-4-neon",
            &class,
            400,
            &body,
            false,
            false,
        );
        assert_eq!(decision.kind, ErrorKind::BadRequest);
        assert!(decision.hard_stop, "invalid_prompt must hard_stop");
        assert!(!decision.retries(), "invalid_prompt must not retry");
        assert!(!decision.switches(), "invalid_prompt must not switch accounts");
        assert!(!decision.cooldown(), "invalid_prompt must not trigger cooldown");
    }

    #[test]
    fn account_model_unavailable_switches_account_without_retrying() {
        let snapshot = ErrorPolicySnapshot::default();
        let class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "当前 Antigravity 账号不支持模型「claude-sonnet-5-5」（可能受账号套餐或官方权限限制），请在账号模型列表核对".into(),
            upstream_code: None,
        };
        let body = json!({
            "code": "account_model_unavailable",
            "message": "当前 Antigravity 账号不支持模型「claude-sonnet-5-5」（可能受账号套餐或官方权限限制），请在账号模型列表核对"
        });
        let decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "antigravity",
            "claude-sonnet-5-5",
            &class,
            400,
            &body,
            false,
            false,
        );
        assert_eq!(decision.kind, ErrorKind::Unsupported);
        assert_eq!(decision.scope, CooldownScope::Model);
        assert!(!decision.retries(), "account_model_unavailable must not burn retries");
        assert!(decision.switches(), "account_model_unavailable should switch account in normal routing");
    }

    #[test]
    fn context_length_exceeded_switches_provider_without_penalizing_origin() {
        use crate::server::config::error_policy::{CooldownMode, ErrorAction};
        let snapshot = ErrorPolicySnapshot::default();
        let cases = [
            (
                400,
                json!({ "error": { "code": "context_length_exceeded", "message": "This model's maximum context length is 272000 tokens." } }),
                "This model's maximum context length is 272000 tokens.",
            ),
            (
                413,
                json!({ "message": "Request Entity Too Large" }),
                "Request Entity Too Large",
            ),
            (
                400,
                json!({ "error": { "code": "invalid_request_error", "message": "prompt is too long: 300000 tokens > 200000 maximum" } }),
                "prompt is too long: 300000 tokens > 200000 maximum",
            ),
            (
                400,
                json!({ "message": "请求输入超过最大上下文长度限制" }),
                "请求输入超过最大上下文长度限制",
            ),
        ];
        for (status, body, msg) in cases {
            let class = UpstreamErrorClass::Fatal {
                status,
                message: msg.into(),
                upstream_code: None,
            };
            let decision = decide_with_declared(
                &snapshot,
                &DeclaredErrorPolicy::default(),
                "provider-small",
                "deepseek-v4-flash",
                &class,
                status,
                &body,
                false,
                false,
            );
            assert!(decision.context_length_exceeded, "expected context_length_exceeded for {msg}");
            assert_eq!(decision.kind, ErrorKind::BadRequest);
            assert_eq!(decision.action, ErrorAction::SwitchProvider);
            assert!(decision.switches(), "context_length_exceeded must switch provider");
            assert!(decision.skips_provider(), "context_length_exceeded must skip failed provider");
            assert!(!decision.deprioritizes(), "context_length_exceeded must not deprioritize small-window provider");
            assert!(!decision.cooldown(), "context_length_exceeded must not cool down small-window provider");
            assert_eq!(decision.rule.cooldown, CooldownMode::None);
        }
    }

    #[test]
    fn context_length_exceeded_does_not_trigger_for_ordinary_bad_request_or_local_error() {
        let snapshot = ErrorPolicySnapshot::default();
        let ordinary = UpstreamErrorClass::Fatal {
            status: 400,
            message: "invalid parameter: temperature must be between 0 and 2".into(),
            upstream_code: None,
        };
        let ordinary_body = json!({ "error": { "code": "invalid_request_error", "message": "invalid parameter: temperature must be between 0 and 2" } });
        let decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "provider-a",
            "deepseek-v4-flash",
            &ordinary,
            400,
            &ordinary_body,
            false,
            false,
        );
        assert!(!decision.context_length_exceeded);

        let local_ctx = UpstreamErrorClass::Fatal {
            status: 413,
            message: "plugin_request_too_large".into(),
            upstream_code: None,
        };
        let local_body = json!({ "code": "plugin_request_too_large", "message": "plugin_request_too_large" });
        let local_decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "provider-a",
            "deepseek-v4-flash",
            &local_ctx,
            413,
            &local_body,
            true,
            false,
        );
        assert!(!local_decision.context_length_exceeded);
        assert!(local_decision.hard_stop);
    }

    #[test]
    fn context_length_exceeded_filters_rate_limit_phrases_and_accepts_new_upstream_phrases() {
        let snapshot = ErrorPolicySnapshot::default();
        for (msg, code) in [
            ("Daily token limit exceeded", "invalid_request_error"),
            ("Too many tokens per minute (TPM)", "invalid_request_error"),
            ("max_tokens exceeds model output limit", "max_tokens_exceeded"),
        ] {
            let class = UpstreamErrorClass::Fatal {
                status: 400,
                message: msg.into(),
                upstream_code: None,
            };
            let body = json!({ "error": { "code": code, "message": msg } });
            let decision = decide_with_declared(
                &snapshot,
                &DeclaredErrorPolicy::default(),
                "provider-a",
                "model-a",
                &class,
                400,
                &body,
                false,
                false,
            );
            assert!(!decision.context_length_exceeded, "should not misclassify: {msg}");
        }

        for msg in [
            "The input token count exceeds the maximum number of tokens allowed",
            "输入过长，请缩短内容",
            "Range of input length should be [1, 131072]",
        ] {
            let class = UpstreamErrorClass::Fatal {
                status: 400,
                message: msg.into(),
                upstream_code: None,
            };
            let body = json!({ "error": { "code": "invalid_request_error", "message": msg } });
            let decision = decide_with_declared(
                &snapshot,
                &DeclaredErrorPolicy::default(),
                "provider-a",
                "model-a",
                &class,
                400,
                &body,
                false,
                false,
            );
            assert!(decision.context_length_exceeded, "should recognize: {msg}");
        }
    }

    #[test]
    fn account_request_invalid_deprioritizes_account_and_switches_while_bad_params_hard_stops() {
        let snapshot = ErrorPolicySnapshot::default();
        let declared = DeclaredErrorPolicy {
            classifications: vec![PluginErrorClassification {
                kind: ErrorKind::BadRequest,
                statuses: vec![400, 413, 422],
                codes: vec!["11115".into()],
                scope: None,
                hard_stop: false,
            }],
            ..DeclaredErrorPolicy::default()
        };

        let acct_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "WorkBuddy 国内版请求头不合规或超出上限，请检查自定义请求头及插件版本".into(),
            upstream_code: None,
        };
        let acct_body = json!({
            "code": "account_request_invalid",
            "message": "WorkBuddy 国内版请求头不合规或超出上限，请检查自定义请求头及插件版本"
        });
        let acct_decision = decide_with_declared(
            &snapshot,
            &declared,
            "workbuddy",
            "deepseek-v4.1-flash",
            &acct_class,
            400,
            &acct_body,
            true,
            false,
        );
        assert!(!acct_decision.hard_stop);
        assert!(!acct_decision.retries());
        assert!(acct_decision.switches());
        assert!(!acct_decision.skips_provider());
        assert!(acct_decision.deprioritizes());
        assert_eq!(acct_decision.scope, CooldownScope::Account);
        assert_eq!(
            acct_decision.action,
            crate::server::config::error_policy::ErrorAction::SwitchAccount
        );

        let body_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "WorkBuddy 国内版请求缺少对话消息，请检查客户端发送的内容".into(),
            upstream_code: None,
        };
        let body_err = json!({
            "code": "bad_params",
            "message": "WorkBuddy 国内版请求缺少对话消息，请检查客户端发送的内容"
        });
        let body_decision = decide_with_declared(
            &snapshot,
            &declared,
            "workbuddy",
            "deepseek-v4.1-flash",
            &body_class,
            400,
            &body_err,
            true,
            false,
        );
        assert!(body_decision.hard_stop);
        assert!(!body_decision.switches());
        assert!(!body_decision.deprioritizes());
    }

    #[test]
    fn web_tools_budget_and_unsupported_switch_without_cooldown_while_invalid_request_hard_stops() {
        use crate::server::config::error_policy::{CooldownMode, ErrorAction};
        let snapshot = ErrorPolicySnapshot::default();
        for code in ["web_tools_budget_exceeded", "web_tools_unsupported"] {
            let class = UpstreamErrorClass::Fatal {
                status: 400,
                message: code.into(),
                upstream_code: None,
            };
            let body = json!({ "code": code, "message": code });
            let decision = decide_with_declared(
                &snapshot,
                &DeclaredErrorPolicy::default(),
                "glm-web",
                "glm-5.3-flash",
                &class,
                400,
                &body,
                true,
                false,
            );
            assert!(!decision.hard_stop, "{code} must not hard_stop");
            assert!(decision.web_tools_incompatible, "{code} must mark web_tools_incompatible");
            assert!(!decision.context_length_exceeded, "{code} must not mark context_length_exceeded");
            assert_eq!(decision.action, ErrorAction::SwitchProvider);
            assert_eq!(decision.rule.cooldown, CooldownMode::None);
            assert_eq!(decision.scope, CooldownScope::Model);
            assert!(decision.switches());
            assert!(!decision.cooldown());
            assert!(!decision.deprioritizes());
        }

        let invalid_class = UpstreamErrorClass::Fatal {
            status: 400,
            message: "web_tools_invalid_request".into(),
            upstream_code: None,
        };
        let invalid_body = json!({ "code": "web_tools_invalid_request", "message": "web_tools_invalid_request" });
        let invalid_decision = decide_with_declared(
            &snapshot,
            &DeclaredErrorPolicy::default(),
            "glm-web",
            "glm-5.3-flash",
            &invalid_class,
            400,
            &invalid_body,
            true,
            false,
        );
        assert!(invalid_decision.hard_stop);
        assert!(!invalid_decision.web_tools_incompatible);
        assert!(!invalid_decision.context_length_exceeded);
        assert_eq!(invalid_decision.action, ErrorAction::ReturnError);
        assert!(!invalid_decision.switches());
    }
}
