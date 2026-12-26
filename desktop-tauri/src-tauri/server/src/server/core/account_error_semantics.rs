//! 统一的账户 / 凭证 / 用量错误语义层。
//!
//! 语义判定按以下优先级执行：
//!   1. 错误对象显式携带的 `GatewayError::account_semantic()`（来自插件错误对象的 `account_semantic`）；
//!   2. 无提供商前缀的通用标准错误码；
//!   3. 已安装插件在握手 `provider.info` 中申报的 `error_semantics`（已知 `provider` 时仅查该插件，
//!      仅持有错误码时才跨已安装插件匹配）；
//!   4. 集中收口在本文件 [`legacy_semantic_for_code`] 的历史旧插件私有码兜底表。

use serde::{Deserialize, Serialize};

use crate::server::core::plugin_host;
use crate::server::errors::GatewayError;

/// 插件可声明的封闭账户 / 凭证 / 用量错误语义枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountErrorSemantic {
    /// 登录态或刷新令牌已明确失效，需要用户重新登录。
    ReloginRequired,
    /// 一次性刷新令牌续期结果未确认；语义上同时蕴含 `ReloginRequired` 与 `NoUsageRetry`。
    RefreshUnconfirmed,
    /// 官方要求完成账号验证；HTTP 403 时仍证明登录态存活，不重试余额查询且预热跳过。
    VerificationRequired,
    /// 账号服务受限；不重试余额查询且预热跳过。
    ServiceRestricted,
    /// 账号不符合使用资格；HTTP 403 时证明登录态存活，计入 usage notice，不重试余额查询且预热跳过。
    AccountIneligible,
    /// 账号或共享额度池已耗尽。
    QuotaExhausted,
    /// 余额查询无需重试。
    NoUsageRetry,
}

impl AccountErrorSemantic {
    /// 严格解析标准 snake_case 语义名，不接受大小写变体、空白或未知值。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "relogin_required" => Some(Self::ReloginRequired),
            "refresh_unconfirmed" => Some(Self::RefreshUnconfirmed),
            "verification_required" => Some(Self::VerificationRequired),
            "service_restricted" => Some(Self::ServiceRestricted),
            "account_ineligible" => Some(Self::AccountIneligible),
            "quota_exhausted" => Some(Self::QuotaExhausted),
            "no_usage_retry" => Some(Self::NoUsageRetry),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReloginRequired => "relogin_required",
            Self::RefreshUnconfirmed => "refresh_unconfirmed",
            Self::VerificationRequired => "verification_required",
            Self::ServiceRestricted => "service_restricted",
            Self::AccountIneligible => "account_ineligible",
            Self::QuotaExhausted => "quota_exhausted",
            Self::NoUsageRetry => "no_usage_retry",
        }
    }

    pub fn implies_relogin(self) -> bool {
        matches!(self, Self::ReloginRequired | Self::RefreshUnconfirmed)
    }

    pub fn implies_no_usage_retry(self) -> bool {
        matches!(
            self,
            Self::ReloginRequired
                | Self::RefreshUnconfirmed
                | Self::VerificationRequired
                | Self::ServiceRestricted
                | Self::AccountIneligible
                | Self::NoUsageRetry
        )
    }
}

/// 通用标准错误码（不含任何提供商前缀）的语义映射。
fn standard_semantic_for_code(code: &str) -> Option<AccountErrorSemantic> {
    match code {
        "refresh_unconfirmed" => Some(AccountErrorSemantic::RefreshUnconfirmed),
        "relogin_required" | "refresh_token_expired" => Some(AccountErrorSemantic::ReloginRequired),
        "verification_required" | "usage_verification_required" => {
            Some(AccountErrorSemantic::VerificationRequired)
        }
        "service_restricted" => Some(AccountErrorSemantic::ServiceRestricted),
        "account_ineligible" => Some(AccountErrorSemantic::AccountIneligible),
        "quota_exhausted" => Some(AccountErrorSemantic::QuotaExhausted),
        "no_usage_retry"
        | "usage_not_configured"
        | "usage_unavailable"
        | "account_origin_authorization_required"
        | "account_origin_proxy_unsupported"
        | "account_proxy_unavailable"
        | "credential_refresh_unavailable"
        | "plugin_busy" => Some(AccountErrorSemantic::NoUsageRetry),
        _ => None,
    }
}

/// 历史旧插件私有错误码兼容兜底表。
/// 仅用于兼容尚未升级的旧版插件；新插件应统一通过握手清单 `error_semantics`
/// 或错误对象 `account_semantic` 声明标准语义。
fn legacy_semantic_for_code(code: &str) -> Option<AccountErrorSemantic> {
    match code {
        "accio_refresh_unconfirmed"
        | "refresh_outcome_uncertain"
        | "refresh_result_unconfirmed"
        | "qoder_refresh_unconfirmed"
        | "raccoon_refresh_unconfirmed" => Some(AccountErrorSemantic::RefreshUnconfirmed),
        "antigravity_verification_required" | "antigravity_account_action" => {
            Some(AccountErrorSemantic::VerificationRequired)
        }
        "antigravity_service_restricted" => Some(AccountErrorSemantic::ServiceRestricted),
        "antigravity_eligibility" => Some(AccountErrorSemantic::AccountIneligible),
        "antigravity_credentials"
        | "antigravity_scope_relogin"
        | "codex_relogin_required"
        | "raccoon_relogin"
        | "raccoon_iam_relogin"
        | "qoder_auth_expired"
        | "qwenwork_auth_expired"
        | "atomcode_refresh_expired"
        | "trae_session_expired"
        | "trae_device_rejected"
        | "cline_desktop_relogin_required"
        | "codearts_refresh_token_missing"
        | "quwork_model_expired"
        | "kiro_auth"
        | "accio_auth" => Some(AccountErrorSemantic::ReloginRequired),
        _ if code.starts_with("cline_refresh_") => Some(AccountErrorSemantic::NoUsageRetry),
        _ => None,
    }
}

/// 按「通用标准码 → 插件握手声明 → 历史旧插件兜底表」解析错误码语义。
pub(crate) fn semantic_for_code(
    provider: Option<&str>,
    code: Option<&str>,
) -> Option<AccountErrorSemantic> {
    let code = code?.trim();
    if code.is_empty() {
        return None;
    }
    if let Some(semantic) = standard_semantic_for_code(code) {
        return Some(semantic);
    }
    let declared = match provider.map(str::trim).filter(|id| !id.is_empty()) {
        Some(provider_id) => plugin_host::error_rules::semantic_for(provider_id, code),
        None => plugin_host::error_rules::semantic_for_any(code),
    };
    declared.or_else(|| legacy_semantic_for_code(code))
}

/// 按完整四级优先级解析错误语义（优先使用错误对象显式携带的语义）。
pub(crate) fn semantic_for_error(
    provider: Option<&str>,
    error: &GatewayError,
) -> Option<AccountErrorSemantic> {
    error
        .account_semantic()
        .or_else(|| semantic_for_code(provider, error.code.as_deref()))
}

pub(crate) fn is_refresh_unconfirmed(provider: Option<&str>, error: &GatewayError) -> bool {
    semantic_for_error(provider, error) == Some(AccountErrorSemantic::RefreshUnconfirmed)
}

pub(crate) fn is_refresh_unconfirmed_code(provider: Option<&str>, code: Option<&str>) -> bool {
    semantic_for_code(provider, code) == Some(AccountErrorSemantic::RefreshUnconfirmed)
}

pub(crate) fn is_relogin_required(provider: Option<&str>, error: &GatewayError) -> bool {
    semantic_for_error(provider, error).is_some_and(AccountErrorSemantic::implies_relogin)
}

pub(crate) fn is_verification_required(provider: Option<&str>, code: Option<&str>) -> bool {
    semantic_for_code(provider, code) == Some(AccountErrorSemantic::VerificationRequired)
}

pub(crate) fn is_usage_notice(provider: Option<&str>, code: Option<&str>) -> bool {
    let trimmed = code.map(str::trim).filter(|s| !s.is_empty());
    semantic_for_code(provider, trimmed) == Some(AccountErrorSemantic::AccountIneligible)
        || matches!(
            trimmed,
            Some(
                "usage_not_configured"
                    | "usage_unavailable"
                    | "account_origin_authorization_required"
                    | "account_origin_proxy_unsupported"
                    // 历史旧插件兼容：保留旧版提示类归类
                    | "antigravity_scope_relogin"
            )
        )
}

pub(crate) fn is_no_usage_retry(provider: Option<&str>, code: Option<&str>) -> bool {
    let trimmed = code.map(str::trim).filter(|s| !s.is_empty());
    semantic_for_code(provider, trimmed).is_some_and(AccountErrorSemantic::implies_no_usage_retry)
}

pub(crate) fn error_proves_auth_alive(provider: Option<&str>, error: &GatewayError) -> bool {
    if error.status_code != 403 {
        return false;
    }
    if matches!(
        semantic_for_error(provider, error),
        Some(AccountErrorSemantic::VerificationRequired | AccountErrorSemantic::AccountIneligible)
    ) {
        return true;
    }
    error.account_semantic().is_none()
        && error.code.as_deref().map(str::trim) == Some("usage_unavailable")
}

pub(crate) fn warmup_skip_label(provider: Option<&str>, code: Option<&str>) -> Option<&'static str> {
    let trimmed = code.map(str::trim).filter(|s| !s.is_empty());
    match semantic_for_code(provider, trimmed) {
        Some(AccountErrorSemantic::VerificationRequired) => {
            Some("账号待完成官方验证，自动跳过")
        }
        Some(AccountErrorSemantic::AccountIneligible) => {
            Some("账号不符合官方使用资格，自动跳过")
        }
        Some(AccountErrorSemantic::ServiceRestricted) => {
            Some("账号已被官方限制服务，自动跳过")
        }
        Some(AccountErrorSemantic::RefreshUnconfirmed | AccountErrorSemantic::ReloginRequired) => {
            Some("账号凭证或授权异常，自动跳过")
        }
        _ if matches!(
            trimmed,
            Some("credential_refresh_unavailable" | "account_origin_authorization_required")
        ) => Some("账号凭证或授权异常，自动跳过"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strict_closed_whitelist_only() {
        for (raw, expected) in [
            ("relogin_required", AccountErrorSemantic::ReloginRequired),
            ("refresh_unconfirmed", AccountErrorSemantic::RefreshUnconfirmed),
            ("verification_required", AccountErrorSemantic::VerificationRequired),
            ("service_restricted", AccountErrorSemantic::ServiceRestricted),
            ("account_ineligible", AccountErrorSemantic::AccountIneligible),
            ("quota_exhausted", AccountErrorSemantic::QuotaExhausted),
            ("no_usage_retry", AccountErrorSemantic::NoUsageRetry),
        ] {
            assert_eq!(AccountErrorSemantic::parse(raw), Some(expected));
            assert_eq!(expected.as_str(), raw);
        }
        for invalid in [
            "",
            "RELOGIN_REQUIRED",
            " relogin_required",
            "relogin_required ",
            "unknown_semantic",
            "refresh_token_expired",
        ] {
            assert_eq!(AccountErrorSemantic::parse(invalid), None, "不应接受: {invalid:?}");
        }
    }

    #[test]
    fn explicit_error_semantic_overrides_code_mapping() {
        let err = GatewayError::with_status(409, "custom")
            .with_code("accio_quota")
            .with_account_semantic(AccountErrorSemantic::RefreshUnconfirmed);
        assert!(is_refresh_unconfirmed(Some("accio"), &err));
        assert!(is_relogin_required(Some("accio"), &err));

        let override_legacy = GatewayError::with_status(403, "custom")
            .with_code("antigravity_verification_required")
            .with_account_semantic(AccountErrorSemantic::ServiceRestricted);
        assert_eq!(
            semantic_for_error(Some("antigravity"), &override_legacy),
            Some(AccountErrorSemantic::ServiceRestricted)
        );
        assert!(!error_proves_auth_alive(Some("antigravity"), &override_legacy));
    }

    #[test]
    fn standard_and_legacy_semantics_preserve_contract() {
        assert_eq!(
            semantic_for_code(None, Some("refresh_unconfirmed")),
            Some(AccountErrorSemantic::RefreshUnconfirmed)
        );
        assert!(is_refresh_unconfirmed_code(None, Some("refresh_unconfirmed")));
        assert!(is_no_usage_retry(None, Some("refresh_unconfirmed")));
        assert!(is_no_usage_retry(None, Some("relogin_required")));
        assert!(is_no_usage_retry(None, Some("refresh_token_expired")));
        assert!(is_no_usage_retry(Some("workbuddy"), Some("refresh_token_expired")));
        assert!(is_no_usage_retry(None, Some("qoder_auth_expired")));
        assert!(is_no_usage_retry(None, Some("trae_session_expired")));
        assert!(is_no_usage_retry(None, Some("cline_refresh_locked")));
        assert!(is_no_usage_retry(None, Some("accio_auth")));
        assert!(is_no_usage_retry(None, Some("plugin_busy")));
        assert!(!is_no_usage_retry(None, Some("quota_exhausted")));
        assert!(!is_no_usage_retry(None, Some("accio_quota")));
        assert!(!is_no_usage_retry(Some("workbuddy"), Some("workbuddy_upstream")));

        assert!(is_usage_notice(None, Some("account_ineligible")));
        assert!(is_usage_notice(None, Some("antigravity_eligibility")));
        assert!(is_usage_notice(None, Some("antigravity_scope_relogin")));
        assert!(is_usage_notice(None, Some("usage_unavailable")));

        let verify_403 = GatewayError::with_status(403, "verify").with_code("verification_required");
        let verify_401 = GatewayError::with_status(401, "verify").with_code("verification_required");
        let restricted_403 =
            GatewayError::with_status(403, "restricted").with_code("service_restricted");
        let quota_429 = GatewayError::with_status(429, "quota").with_code("quota_exhausted");
        assert!(error_proves_auth_alive(None, &verify_403));
        assert!(!error_proves_auth_alive(None, &verify_401));
        assert!(!error_proves_auth_alive(None, &restricted_403));
        assert!(!is_relogin_required(None, &quota_429));

        assert_eq!(
            warmup_skip_label(None, Some("antigravity_verification_required")),
            Some("账号待完成官方验证，自动跳过")
        );
        assert_eq!(
            warmup_skip_label(None, Some("antigravity_eligibility")),
            Some("账号不符合官方使用资格，自动跳过")
        );
        assert_eq!(
            warmup_skip_label(None, Some("antigravity_service_restricted")),
            Some("账号已被官方限制服务，自动跳过")
        );
        assert_eq!(
            warmup_skip_label(None, Some("qoder_refresh_unconfirmed")),
            Some("账号凭证或授权异常，自动跳过")
        );
        assert_eq!(
            warmup_skip_label(Some("workbuddy"), Some("refresh_token_expired")),
            Some("账号凭证或授权异常，自动跳过")
        );
        assert_eq!(
            warmup_skip_label(None, Some("relogin_required")),
            Some("账号凭证或授权异常，自动跳过")
        );
        assert_eq!(
            warmup_skip_label(None, Some("credential_refresh_unavailable")),
            Some("账号凭证或授权异常，自动跳过")
        );
        assert_eq!(warmup_skip_label(None, Some("quota_exhausted")), None);

        let wb_revoked = GatewayError::with_status(401, "revoked").with_code("refresh_token_expired");
        assert!(is_relogin_required(Some("workbuddy"), &wb_revoked));
        let wb_transient = GatewayError::with_status(401, "timeout").with_code("workbuddy_upstream");
        assert!(!is_relogin_required(Some("workbuddy"), &wb_transient));
    }
}
