//! Provider-neutral video task contract (host side).
//!
//! 网关只通过这里声明的方法名、模型能力位、错误分类和状态词表跟 Provider 交互。
//! 不存在「Muse 专用任务接口」：任何 Provider 只要声明模型能力并实现标准
//! admin action，就能进入同一条提交/轮询/取消/下载流水线。
//!
//! 协议 crate 的对应定义在 Agent2Providers `crates/provider-protocol/src/video.rs`。
//! 网关依赖的协议 crate 按 tag 发布，本模块刻意只依赖 serde_json，以保证两侧
//! 可以独立升级；JSON 形状必须与协议定义逐字一致。

use serde_json::Value;

use crate::server::core::providers::adapter::ProviderAdapter;
use crate::server::errors::GatewayError;

pub const METHOD_GENERATE_VIDEO: &str = "media.generate_video";
pub const METHOD_POLL_VIDEO: &str = "media.poll_video_generation";
pub const METHOD_CANCEL_VIDEO: &str = "media.cancel_video_generation";
pub const METHOD_READ_VIDEO_CHUNK: &str = "media.read_video_generation_chunk";

pub const MAX_UPSTREAM_TASK_ID_BYTES: usize = 512;

/// 错误分类决定宿主是否允许重试或回退可提交状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoTaskErrorClass {
    Capability,
    Retryable,
    Permanent,
    Protocol,
}

impl VideoTaskErrorClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Capability => "capability",
            Self::Retryable => "retryable",
            Self::Permanent => "permanent",
            Self::Protocol => "protocol",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::Retryable)
    }

    pub fn http_status(self) -> i32 {
        match self {
            Self::Capability => 501,
            Self::Retryable => 503,
            Self::Permanent => 400,
            Self::Protocol => 502,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoTaskError {
    pub code: String,
    pub class: VideoTaskErrorClass,
}

impl VideoTaskError {
    pub fn new(class: VideoTaskErrorClass, code: impl Into<String>) -> Self {
        Self { code: sanitize_code(code), class }
    }

    pub fn capability(capability: &str) -> Self {
        Self::new(
            VideoTaskErrorClass::Capability,
            format!("video_capability_missing_{capability}"),
        )
    }

    pub fn retryable(&self) -> bool {
        self.class.retryable()
    }

    /// 把插件/GatewayError 收敛成有界 code + 分类；绝不把上游正文写进任务视图。
    pub fn from_gateway_error(error: &GatewayError) -> Self {
        let status = error.status_code;
        // 502 (Bad Gateway) means the upstream reply was malformed/contradictory,
        // i.e. a Protocol failure that must not be retried. It is deliberately
        // excluded from the transient bands so classification stays symmetric
        // with `VideoTaskErrorClass::Protocol.http_status() == 502` and with the
        // provider-protocol video contract.
        let code = error.code.clone()
            .or_else(|| error.plugin_metadata.as_ref().and_then(|meta| meta.provider_code.clone()))
            .unwrap_or_else(|| match status {
                408 | 425 | 429 | 500 | 503 | 504 => "provider_transient".to_owned(),
                501 => "provider_capability_missing".to_owned(),
                400..=499 => "provider_request_rejected".to_owned(),
                _ => "provider_protocol_error".to_owned(),
            });
        let class = if status == 501 {
            VideoTaskErrorClass::Capability
        } else if matches!(status, 408 | 409 | 425 | 429 | 500 | 503 | 504) {
            VideoTaskErrorClass::Retryable
        } else if (400..499).contains(&status) {
            VideoTaskErrorClass::Permanent
        } else {
            VideoTaskErrorClass::Protocol
        };
        Self::new(class, code)
    }
}

fn sanitize_code(code: impl Into<String>) -> String {
    let sanitized: String = code.into().chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .take(64)
        .collect();
    if sanitized.is_empty() { "provider_error".to_owned() } else { sanitized }
}

/// 模型级能力声明。缺失、非布尔、false 一律不支持（fail-closed）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoCapabilities {
    pub generation: bool,
    pub submission: bool,
    pub polling: bool,
    pub cancellation: bool,
}

impl VideoCapabilities {
    pub fn from_model_metadata(record: &Value) -> Self {
        let flag = |name: &str| record.get(name).and_then(Value::as_bool) == Some(true);
        Self {
            generation: flag("supports_video_generation"),
            submission: flag("supports_video_task_submission"),
            polling: flag("supports_video_task_polling"),
            cancellation: flag("supports_video_task_cancel"),
        }
    }

    pub fn require_generation(&self) -> Result<(), VideoTaskError> {
        if self.generation { Ok(()) } else { Err(VideoTaskError::capability("supports_video_generation")) }
    }

    pub fn require_submission(&self) -> Result<(), VideoTaskError> {
        if self.generation && self.submission {
            Ok(())
        } else {
            Err(VideoTaskError::capability("supports_video_task_submission"))
        }
    }

    pub fn require_polling(&self) -> Result<(), VideoTaskError> {
        if self.generation && self.polling {
            Ok(())
        } else {
            Err(VideoTaskError::capability("supports_video_task_polling"))
        }
    }

    pub fn require_cancellation(&self) -> Result<(), VideoTaskError> {
        if self.generation && self.cancellation {
            Ok(())
        } else {
            Err(VideoTaskError::capability("supports_video_task_cancel"))
        }
    }
}

/// 从 provider 已申报的模型清单里取能力，不信任请求体里的 provider/account 字段。
pub fn capabilities_for_model<A: ProviderAdapter + ?Sized>(adapter: &A, model: &str) -> VideoCapabilities {
    if model.trim().is_empty() {
        return VideoCapabilities::default();
    }
    adapter.list_models().iter()
        .find(|item| crate::server::core::models::model_id(item).eq_ignore_ascii_case(model.trim()))
        .map(VideoCapabilities::from_model_metadata)
        .unwrap_or_default()
}

/// 上游任务 ID 的严格校验：空白、控制字符、超长、非字符串一律拒绝。
pub fn validated_upstream_task_id(value: Option<&Value>) -> Option<&str> {
    let id = value?.as_str()?;
    (!id.is_empty()
        && id == id.trim()
        && id.len() <= MAX_UPSTREAM_TASK_ID_BYTES
        && !id.chars().any(char::is_control))
        .then_some(id)
}

/// 轮询返回的上游 ID 若存在，必须与宿主持久化 ID 完全一致。
pub fn poll_response_matches_upstream_task_id(snapshot: &Value, expected: &str) -> bool {
    match snapshot.get("upstream_task_id") {
        None => true,
        Some(value) => validated_upstream_task_id(Some(value)) == Some(expected),
    }
}

/// 错误响应里的分类；没有结构化 class 时按旧 `retryable` 布尔值兼容。
pub fn parse_error_class(value: &Value) -> VideoTaskErrorClass {
    let error = value.get("error").unwrap_or(value);
    match error.get("class").and_then(Value::as_str) {
        Some("capability") => VideoTaskErrorClass::Capability,
        Some("retryable") => VideoTaskErrorClass::Retryable,
        Some("permanent") => VideoTaskErrorClass::Permanent,
        Some("protocol") => VideoTaskErrorClass::Protocol,
        None if error.get("retryable").and_then(Value::as_bool) == Some(true) => {
            VideoTaskErrorClass::Retryable
        }
        _ => VideoTaskErrorClass::Protocol,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capabilities_are_model_scoped_and_fail_closed() {
        let empty = VideoCapabilities::from_model_metadata(&json!({"id":"v"}));
        assert!(empty.require_generation().is_err());
        assert!(empty.require_submission().is_err());
        assert!(empty.require_polling().is_err());
        assert!(empty.require_cancellation().is_err());

        let full = VideoCapabilities::from_model_metadata(&json!({
            "id":"v", "supports_video_generation":true,
            "supports_video_task_submission":true,
            "supports_video_task_polling":true,
            "supports_video_task_cancel":true
        }));
        assert!(full.require_generation().is_ok());
        assert!(full.require_submission().is_ok());
        assert!(full.require_polling().is_ok());
        assert!(full.require_cancellation().is_ok());
    }

    #[test]
    fn gateway_errors_are_classified_without_leaking_messages() {
        let retryable = VideoTaskError::from_gateway_error(
            &GatewayError::with_status(429, "secret cookie=abc"),
        );
        assert!(retryable.retryable());
        assert!(!retryable.code.contains("secret"));
        let permanent = VideoTaskError::from_gateway_error(&GatewayError::with_status(400, "bad"));
        assert!(!permanent.retryable());
        let capability = VideoTaskError::from_gateway_error(&GatewayError::with_status(501, "no"));
        assert_eq!(capability.class, VideoTaskErrorClass::Capability);
        let protocol = VideoTaskError::from_gateway_error(&GatewayError::with_status(502, "broken"));
        assert_eq!(protocol.class, VideoTaskErrorClass::Protocol);
        assert!(!protocol.retryable(), "502 是协议错误，不得进入重试路径");
        assert_eq!(protocol.code, "provider_protocol_error");
    }

    #[test]
    fn upstream_identity_and_error_class_are_strict() {
        assert_eq!(validated_upstream_task_id(Some(&json!("up-1"))), Some("up-1"));
        assert_eq!(validated_upstream_task_id(Some(&json!(" up-1"))), None);
        assert_eq!(validated_upstream_task_id(Some(&json!(1))), None);
        assert!(poll_response_matches_upstream_task_id(&json!({}), "up-1"));
        assert!(!poll_response_matches_upstream_task_id(&json!({"upstream_task_id":"other"}), "up-1"));
        assert_eq!(parse_error_class(&json!({"error":{"class":"retryable","code":"x"}})), VideoTaskErrorClass::Retryable);
        assert_eq!(parse_error_class(&json!({"retryable":true,"code":"x"})), VideoTaskErrorClass::Retryable);
        assert_eq!(parse_error_class(&json!({"code":"x"})), VideoTaskErrorClass::Protocol);
    }
}

/// Test-only fake provider lookup. Production builds always return `None`, so
/// the public route can call this unconditionally without pulling the test
/// registry into the production binary.
pub fn test_fake_provider_for_model(model: &str) -> Option<String> {
    #[cfg(test)]
    { test_support::provider_for_model(model) }
    #[cfg(not(test))]
    { let _ = model; None }
}

/// 仅测试使用：为 HTTP 验收注册一个「虚构 Provider」的模型能力，生产构建不含此表。
#[cfg(test)]
pub mod test_support {
    use std::sync::Mutex;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FakeVideoProvider {
        pub provider_id: &'static str,
        pub model: &'static str,
    }

    static REGISTRY: Mutex<Vec<FakeVideoProvider>> = Mutex::new(Vec::new());

    fn registry() -> &'static Mutex<Vec<FakeVideoProvider>> {
        &REGISTRY
    }

    pub fn install(provider_id: &'static str, model: &'static str) {
        let mut entries = registry().lock().unwrap_or_else(|error| error.into_inner());
        entries.retain(|entry| entry.model != model);
        entries.push(FakeVideoProvider { provider_id, model });
    }

    pub fn provider_for_model(model: &str) -> Option<String> {
        registry().lock().unwrap_or_else(|error| error.into_inner()).iter()
            .find(|entry| entry.model.eq_ignore_ascii_case(model.trim()))
            .map(|entry| entry.provider_id.to_owned())
    }

    pub fn clear() {
        registry().lock().unwrap_or_else(|error| error.into_inner()).clear();
    }
}
