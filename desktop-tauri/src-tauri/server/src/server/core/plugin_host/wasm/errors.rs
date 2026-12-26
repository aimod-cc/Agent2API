use agent2api_provider_protocol as proto;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct Failure {
    message: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    status: Option<u16>,
    #[serde(default)]
    upstream_code: Option<i64>,
    #[serde(default)]
    reset_at: Option<i64>,
    #[serde(default)]
    credential_scope: Option<String>,
    #[serde(default)]
    account_semantic: Option<String>,
}

pub(super) fn decode(mut value: Value) -> Result<Value, proto::WireError> {
    if let Some(error) = value.get("error") {
        let error: Failure = serde_json::from_value(error.clone()).map_err(|_| protocol())?;
        if error.message.len() > 16 * 1024 || error.code.as_ref().is_some_and(|code| code.len() > 4096)
            || error.reset_at.is_some_and(|reset| reset < 0 || reset > (1_i64 << 53) - 1
                || chrono::DateTime::from_timestamp_millis(reset).is_none())
            || error.credential_scope.as_deref().is_some_and(|scope| !super::super::errors::credential_scope_allowed(scope)) {
            return Err(protocol());
        }
        let account_semantic = match error.account_semantic.as_deref() {
            Some(raw) => Some(
                crate::server::core::account_error_semantics::AccountErrorSemantic::parse(raw)
                    .ok_or_else(protocol)?,
            ),
            None => None,
        };
        if let Some(status) = error.status {
            if !(400..600).contains(&status) { return Err(protocol()); }
            let mut payload = serde_json::json!({
                "status": status, "code": error.code, "upstreamCode": error.upstream_code,
                "resetAt": error.reset_at, "credentialScope": error.credential_scope,
            });
            if let (Some(semantic), Some(object)) = (account_semantic, payload.as_object_mut()) {
                object.insert("accountSemantic".to_string(), serde_json::json!(semantic));
            }
            return Err(proto::WireError::with_code(error.message, format!("provider_http:{payload}")));
        }
        return Err(proto::WireError { message: error.message, code: error.code });
    }
    value.as_object_mut().and_then(|object| object.remove("result")).ok_or_else(protocol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_valid_account_semantic_and_rejects_unknown_value() {
        let valid = serde_json::json!({
            "error": {
                "message": "please relogin",
                "status": 401,
                "code": "vendor_expired",
                "account_semantic": "relogin_required"
            }
        });
        let err = decode(valid).expect_err("应返回错误信封");
        let payload: Value = serde_json::from_str(
            err.code.as_deref().and_then(|code| code.strip_prefix("provider_http:")).expect("provider_http 前缀"),
        )
        .expect("合法 JSON");
        assert_eq!(payload["accountSemantic"], serde_json::json!("relogin_required"));

        let invalid = serde_json::json!({
            "error": {
                "message": "bad",
                "status": 401,
                "account_semantic": "not_in_whitelist"
            }
        });
        assert_eq!(
            decode(invalid).expect_err("非白名单值应拒收").code.as_deref(),
            Some("plugin_protocol_error")
        );

        let invalid_no_status = serde_json::json!({
            "error": {
                "message": "bad",
                "account_semantic": "RELOGIN_REQUIRED"
            }
        });
        assert_eq!(
            decode(invalid_no_status).expect_err("无状态码时也应拒收非白名单值").code.as_deref(),
            Some("plugin_protocol_error")
        );
    }
}

pub(super) fn protocol() -> proto::WireError {
    proto::WireError::with_code("Wasm 插件返回了无效的协议消息", "plugin_protocol_error")
}

pub(super) fn interrupted(error: &wasmtime::Error) -> proto::WireError {
    let (code, message) = match error.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::OutOfFuel) =>
            ("plugin_resource_limit", "Wasm 插件计算额度耗尽"),
        Some(wasmtime::Trap::StackOverflow) =>
            ("plugin_resource_limit", "Wasm 插件执行栈溢出"),
        Some(_) => ("plugin_trap", "Wasm 插件执行中断"),
        None => ("plugin_protocol_error", "Wasm 插件超过资源限制或返回了无效消息"),
    };
    proto::WireError::with_code(message, code)
}
