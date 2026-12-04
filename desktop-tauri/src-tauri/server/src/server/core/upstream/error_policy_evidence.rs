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
        | "invalid_request" | "context_window_exceeded" | "model_context_window_exceeded") { return ErrorKind::BadRequest; }
    if status == 429 || matches!(class, UpstreamErrorClass::QuotaLimited { .. }) { return ErrorKind::RateLimit; }
    if matches!(status, 408 | 500 | 502 | 503 | 504) { return ErrorKind::Transient; }
    if status == 401 { return ErrorKind::Auth; }
    ErrorKind::Unknown
}

/// 「这份 body 本身就发不出去」的本地业务码 —— 换账号无用，得换一家。
/// 这些码由本机在**发送前**生成（网页工具的字符预算、视觉兼容的前置校验），
/// 它们的结论是「提供商 × 模型能力吃不下这份请求」，与具体账号无关。
/// 判据按码前缀匹配：新增同类能力检查时只要沿用同一前缀，就自动获得
/// 「跳过这一家 + 落模型冷却」的处置。
pub(super) fn provider_local(code: &str) -> bool {
    ["web_tools_", "vision_", "native_payload_"].iter().any(|prefix| code.starts_with(prefix))
}

/// 429/402 里包着的「账号资源已经用完」语义，按**文案**还原成真正的错误类型。
///
/// 聚合类上游常把余额/套餐问题套在 429 里返回，例如：
/// `上游返回 429: 上游返回 402: 积分余额不足，请获取积分后再试`、
/// `ZCode 套餐池当前没有有效套餐（1005）`。只按状态码归成「请求限流」会让
/// 处置方向错掉 —— 限流是「等一会儿还能用」，余额/套餐是「这个账号暂时
/// 不可能答」，后者必须按**账号级**冷却并把该账号的其余候选一起排掉，
/// 否则路由组会拿同一个账号换着模型再撞一次（429 连着两条就是这么来的）。
///
/// 返回 `None` 表示文案看不出资源问题（例如真正的频率限制），保持原分类。
pub(super) fn resource_kind(message: &str) -> Option<ErrorKind> {
    let text = message.to_lowercase();
    // 明确的频率限制优先排除：文案里常同时出现「额度」「quota」这类词。
    const RATE: [&str; 5] = ["rate limit", "rate_limit", "too many requests", "限流", "频率限制"];
    if RATE.iter().any(|word| text.contains(word)) { return None; }
    const BALANCE: [&str; 8] = ["积分余额不足", "积分不足", "余额不足", "欠费", "insufficient balance", "insufficient credit",
        "credit balance", "payment required"];
    if BALANCE.iter().any(|word| text.contains(word)) { return Some(ErrorKind::Balance); }
    const QUOTA: [&str; 9] = ["套餐池", "没有有效套餐", "套餐到期", "套餐已到期", "额度已用尽", "quota", "usage limit",
        "配额不足", "quota exceeded"];
    if QUOTA.iter().any(|word| text.contains(word)) { return Some(ErrorKind::Quota); }
    None
}

/// 「这个账号的上游会话槽位满了」——按**同时进行的对话数**限流的那一类。
///
/// 实测（2026-11-25 02:4x，`requests` 里 1 小时 59 条）：CodeArts 账号回
/// `400（TM.00001041）：Concurrent chats have reached the upper limit (3).
/// Close some chats and try again.`，插件把它归成 **409** 交给网关，
/// 而 409 当时在 [`hard_stop`] 名单里 —— 于是每一条都「判定为硬终止、不再换
/// 对象」，同一时刻别的账号与别家完全能答。这类结论的真实含义是
/// 「**换一个账号立刻就能答**」，属于容量问题，不是请求问题。
pub(super) fn capacity_full(body: &Value, code: &str) -> bool {
    let mut text = String::new();
    for value in [body, &body["error"], &body["detail"]] {
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            text.push_str(message);
            text.push('\n');
        }
    }
    text.push_str(code);
    let text = text.to_lowercase();
    const MARKERS: [&str; 9] = ["concurrent chats", "close some chats", "00001041",
        "concurrency_limit", "concurrent_limit", "concurrent request", "concurrent session",
        "max concurrent", "maximum concurrent"];
    MARKERS.iter().any(|marker| text.contains(marker))
}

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

/// 「不要再换号、直接把错误交回下游」的硬终止判据。
///
/// 只保留两类**物理上换号也救不回来**的失败：
///   1. 再发一次可能造成重复执行 / 重复计费 / 状态错乱（`*unconfirmed*`、
///      `claude_session_*`、`request_replay_blocked`、响应已开始写）；
///   2. 用户已取消（429/499 里的 499、`aborted` / `cancelled`）。
///
/// 403 / 权限类、`plugin_busy` / `account_busy` / `gateway_busy`、插件协议错与
/// 插件崩溃、`native_helper_unavailable` 一律**不**算硬终止：它们的共同点是
/// 「这一次没成，换一个候选仍然有救」。实测一条 `pro` 组请求在 WorkBuddy 回
/// 400「Illegal API invocation from an unapproved channel」后没有任何换号动作
/// （明细里 `errorPolicy` 是 null），下游拿到 400，而同一时刻 autoclaw /
/// codearts / quwork 都还能答 —— 旧名单等于「插件一抖，整条请求就死」。
///
/// 插件可以通过 `DeclaredErrorPolicy` 声明自己的硬终止码，但仍要过这里同一套
/// 判据：声明不能把「忙」升格成「整条没救」。
pub(super) fn hard_stop(status: u16, code: &str, codes: &[String]) -> bool {
    let stop = |item: &str| {
        item.ends_with("cleanup_unconfirmed")
            || item.contains("unconfirmed")
            || item.starts_with("claude_session_")
            || matches!(
                item,
                "validation_required"
                    | "claude_response_started"
                    | "plugin_response_started"
                    | "runtime_stream_interrupted"
                    | "request_replay_blocked"
                    | "aborted"
                    | "cancelled"
                    // beta 侧新增：只吸收「已经提交/已经产出，重发可能重复计费或
                    // 重复执行」的物理不可恢复码；协议/传输/分类器/内置运行时这类
                    // 「这次没成、换一家还有救」的码继续留给换号，不在这里终止。
                    | "upstream_submission_unconfirmed"
                    | "network_cleanup_unconfirmed"
                    | "image_output_uncertain"
                    | "image_result_uncertain"
                    | "image_download_failed"
                    | "codar_image_uncertain"
            )
    };
    matches!(status, 428 | 499) || (!code.is_empty() && stop(code)) || codes.iter().any(|item| stop(item))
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
            reset_at: None, credential_scope: Some("provider".into()), provider_code: None,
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
}
