use super::*;

fn adapter() -> RpcAdapter {
    let info = serde_json::from_value(serde_json::json!({ "id": "demo", "label": "测试" }))
        .expect("最小 provider 描述有效");
    let host = Arc::new(Host::new(
        HostOptions::new("unused-test-plugin"),
        Arc::new(super::super::tests::TestCallbacks),
    ));
    RpcAdapter::new("demo".into(), ProviderKind::WorkBuddy, host, info)
}

#[test]
fn conversation_quota_keeps_class_reset_time_and_business_code() {
    let reset_at = 1_900_000_000_000;
    let error = conversation_error(
        403,
        UpstreamErrorClass::QuotaLimited {
            reset_at: Some(reset_at),
            status: 403,
            message: "daily pool exhausted".into(),
            upstream_code: Some(4291200),
        },
        &serde_json::json!({}),
    );
    assert_eq!(error.status_code, 403);
    assert_eq!(error.upstream_code, Some(4291200));
    assert_eq!(error.message, "daily pool exhausted");
    assert!(
        matches!(adapter().classify_conversation_error(&error), UpstreamErrorClass::QuotaLimited {
        reset_at: Some(at), status: 403, upstream_code: Some(4291200), ..
    } if at == reset_at)
    );
}

#[test]
fn an_explicit_fatal_429_is_not_reclassified_as_quota() {
    let error = conversation_error(
        429,
        UpstreamErrorClass::Fatal {
            status: 429,
            message: "temporary upstream failure".into(),
            upstream_code: Some(9),
        },
        &serde_json::json!({}),
    );
    assert!(matches!(
        adapter().classify_conversation_error(&error),
        UpstreamErrorClass::Fatal {
            status: 429,
            upstream_code: Some(9),
            ..
        }
    ));
}

#[test]
fn content_block_and_expired_token_survive_the_conversation_boundary() {
    let blocked = conversation_error(
        400,
        UpstreamErrorClass::ContentBlocked {
            status: 400,
            message: "content blocked".into(),
            upstream_code: Some(11128),
        },
        &serde_json::json!({}),
    );
    assert!(matches!(
        adapter().classify_conversation_error(&blocked),
        UpstreamErrorClass::ContentBlocked {
            status: 400,
            upstream_code: Some(11128),
            ..
        }
    ));
    let expired = conversation_error(
        401,
        UpstreamErrorClass::TokenExpired {
            message: "token expired".into(),
        },
        &serde_json::json!({}),
    );
    assert_eq!(expired.status_code, 401);
    assert!(matches!(
        adapter().classify_conversation_error(&expired),
        UpstreamErrorClass::TokenExpired { .. }
    ));
}

#[test]
fn empty_classification_message_falls_back_to_the_upstream_body() {
    let error = conversation_error(
        403,
        UpstreamErrorClass::QuotaLimited {
            reset_at: None,
            status: 403,
            message: String::new(),
            upstream_code: Some(42),
        },
        &serde_json::json!({ "message": "original explanation" }),
    );
    assert!(error.message.contains("original explanation"));
    assert_eq!(error.upstream_code, Some(42));
    assert!(matches!(
        adapter().classify_conversation_error(&error),
        UpstreamErrorClass::QuotaLimited { status: 403, .. }
    ));
}

#[test]
fn legacy_errors_without_classification_keep_their_fallback_behavior() {
    let adapter = adapter();
    let quota = GatewayError::with_status(429, "rate limited");
    assert!(matches!(
        adapter.classify_conversation_error(&quota),
        UpstreamErrorClass::QuotaLimited { .. }
    ));
    let permission = GatewayError::with_status(403, "permission denied");
    assert!(matches!(
        adapter.classify_conversation_error(&permission),
        UpstreamErrorClass::Fatal { status: 403, .. }
    ));
}

#[test]
fn plugin_request_too_large_maps_to_413_bad_request_hard_stop() {
    use crate::server::config::error_policy::{ErrorAction, ErrorKind};
    use crate::server::core::upstream::error_policy;

    let wire = proto::WireError::with_code(
        "协议转换请求或结果约 129.0 MiB，超过协议转换上限 128 MiB；请新建会话或减少图片后重试",
        "plugin_request_too_large",
    );
    let failure = rpc_error("phanthy", wire, proto::methods::gateway::CONVERSATION);
    assert_eq!(failure.status_code, 413);
    assert_eq!(failure.code.as_deref(), Some("plugin_request_too_large"));
    assert!(failure.message.contains("128 MiB"));

    let class = UpstreamErrorClass::Fatal {
        status: 413,
        message: failure.message.clone(),
        upstream_code: None,
    };
    let decision = error_policy::decide(
        "phanthy",
        "claude-sonnet-4-5",
        &class,
        413,
        &serde_json::json!({ "code": "plugin_request_too_large", "message": failure.message }),
        true,
        false,
    );
    assert_eq!(decision.kind, ErrorKind::BadRequest);
    assert_eq!(decision.action, ErrorAction::ReturnError);
    assert!(decision.hard_stop);
}

#[test]
fn plugin_resource_limit_preserves_known_host_messages_and_fallback_detail() {
    let known = rpc_error(
        "phanthy",
        proto::WireError::with_code("协议转换结果超过 4 MiB 限制", "plugin_resource_limit"),
        proto::methods::gateway::CONVERSATION,
    );
    assert_eq!(known.status_code, 503);
    assert_eq!(known.code.as_deref(), Some("plugin_resource_limit"));
    assert_eq!(known.message, "协议转换结果超过 4 MiB 限制");

    let memory_budget = rpc_error(
        "phanthy",
        proto::WireError::with_code("运行内存预算不足，未继续分配资源", "plugin_resource_limit"),
        proto::methods::gateway::CONVERSATION,
    );
    assert_eq!(memory_budget.message, "运行内存预算不足，未继续分配资源");

    let fallback = rpc_error(
        "phanthy",
        proto::WireError::with_code("自定义资源限制\n触发细节", "plugin_resource_limit"),
        proto::methods::gateway::CONVERSATION,
    );
    assert_eq!(fallback.status_code, 503);
    assert_eq!(fallback.message, "插件运行资源已达上限：自定义资源限制 触发细节");

    let strict_fallback = rpc_error(
        "qwenwork",
        proto::WireError::with_code("内部自由文本细节", "plugin_resource_limit"),
        proto::methods::gateway::CONVERSATION,
    );
    assert_eq!(strict_fallback.status_code, 503);
    assert_eq!(strict_fallback.message, "插件运行资源已达上限，未继续处理请求");
}
