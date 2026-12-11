//! 决策模型接口入口（POST /v1/decisions 与 POST /v1/systemone）；
//! 鉴权、模型解析、账号调度与明细记账复用网关主链，并支持两套协议间的自动双向互转。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::Value;

use crate::server::core::key_scope::KeyScope;
use crate::server::core::protocol::decisions::{self as decision_proto, DecisionProtocol};
use crate::server::core::upstream::cancellation;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors::GatewayError;
use crate::server::{logging, ServerState};

use super::disconnect_guard::DisconnectGuard;
use super::pipeline::{self, RecordContext};

/// POST /v1/decisions（OpenAI Decisions 协议）
pub(crate) async fn create_decisions(
    State(state): State<ServerState>,
    headers: HeaderMap,
    scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    handle(
        DecisionProtocol::Decisions,
        state,
        headers,
        scope,
        key_identity,
        key_source,
        client_ip,
        body,
    )
    .await
}

/// POST /v1/systemone（TypeSafe System One 协议）
pub(crate) async fn create_systemone(
    State(state): State<ServerState>,
    headers: HeaderMap,
    scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    handle(
        DecisionProtocol::SystemOne,
        state,
        headers,
        scope,
        key_identity,
        key_source,
        client_ip,
        body,
    )
    .await
}

async fn handle(
    protocol: DecisionProtocol,
    state: ServerState,
    headers: HeaderMap,
    scope: Option<Extension<KeyScope>>,
    key_identity: Option<Extension<crate::server::request_stats::ApiKeyIdentity>>,
    key_source: Option<Extension<Arc<crate::server::config::model_key_source::Source>>>,
    client_ip: Option<Extension<crate::server::request_stats::RequestClientIp>>,
    body: Bytes,
) -> Response {
    let started_at = logging::now_ms();
    let source = pipeline::request_source(&headers, key_identity, client_ip);
    let proto_name = protocol.as_str();
    if crate::server::config::current().privacy_settings().settings.enabled {
        let error = GatewayError::bad_request(
            "隐私脱敏已开启，决策评估（Decisions / System One）接口不支持本地脱敏，未转发",
        )
        .with_code("privacy_unsupported_endpoint");
        pipeline::record_early_failure(
            &state,
            started_at,
            "",
            "",
            proto_name,
            &source,
            &error,
        );
        return error.payload_response();
    }
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(payload) => payload,
        Err(_) => {
            let error = GatewayError::bad_request("请求体必须是有效 JSON 对象");
            pipeline::record_early_failure(
                &state,
                started_at,
                "",
                "",
                proto_name,
                &source,
                &error,
            );
            return error.payload_response();
        }
    };
    respond(
        execute(
            &state,
            protocol,
            payload,
            DecisionExecution {
                headers,
                scope: scope.map(|Extension(scope)| scope),
                key_source: key_source.map(|Extension(source)| source),
                source,
                started_at,
            },
        )
        .await,
    )
}

fn respond(result: Result<Value, GatewayError>) -> Response {
    match result {
        Ok(body) => pipeline::json_response(body),
        Err(error) => error.payload_response(),
    }
}

struct DecisionExecution {
    headers: HeaderMap,
    scope: Option<KeyScope>,
    key_source: Option<Arc<crate::server::config::model_key_source::Source>>,
    source: crate::server::request_stats::RequestSource,
    started_at: i64,
}

fn validate_by_protocol(protocol: DecisionProtocol, payload: &mut Value) -> Result<(), GatewayError> {
    match protocol {
        DecisionProtocol::Decisions => decision_proto::validate_decisions_request(payload),
        DecisionProtocol::SystemOne => decision_proto::validate_systemone_request(payload),
    }
    .map_err(GatewayError::bad_request)
}

async fn execute(
    state: &ServerState,
    protocol: DecisionProtocol,
    mut payload: Value,
    input: DecisionExecution,
) -> Result<Value, GatewayError> {
    let telemetry = Arc::new(RequestTelemetry::with_model_key(input.key_source.clone()));
    let DecisionExecution {
        headers,
        scope,
        key_source: _,
        source,
        started_at,
    } = input;
    let proto_name = protocol.as_str();
    let client_model = pipeline::model_field_text(&payload);
    let state_copy = state.clone();
    let scope_copy = scope.clone();
    let (prepared, resolved) = crate::server::core::blocking::run(move || {
        let resolved = validate_by_protocol(protocol, &mut payload).and_then(|()| {
            pipeline::resolve_decision_model(&state_copy, &mut payload, scope_copy.as_ref())
        });
        (payload, resolved)
    })
    .await?;
    payload = prepared;
    let model = match resolved {
        Ok(model) => model,
        Err(error) => {
            pipeline::record_early_failure(
                state,
                started_at,
                &client_model,
                "",
                proto_name,
                &source,
                &error,
            );
            return Err(error);
        }
    };
    let raw = serde_json::to_vec(&payload)
        .map_err(|_| GatewayError::bad_request("决策请求无法序列化"))?;
    pipeline::write_debug_files(
        &raw,
        "POST",
        protocol.endpoint_path(),
        &pipeline::user_agent_of(&headers),
    );
    let id = telemetry.id();
    super::request_prepare::record_started(
        state.request_stats(),
        &id,
        started_at,
        &model,
        &client_model,
        "",
        proto_name,
        &source,
        false,
    )
    .await;
    if let Some(token) = cancellation::register(&id) {
        telemetry.set_cancel_token(token);
    }
    let mut guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    telemetry.set_live_sink(pipeline::live_row_sink(
        state.request_stats(),
        id,
        started_at,
    ));
    let raw_request = pipeline::capture_raw_body(&raw);
    let request = ForwardRequest {
        body: payload,
        stream: false,
        dedupe_key: String::new(),
        client_headers: headers,
        telemetry: telemetry.clone(),
        allowed_providers: scope,
        pinned_account: None,
        ignore_model_gate: false,
        proxy_override: None,
    };
    let outcome = match state.upstream().create_decisions(request, protocol).await {
        Ok(ForwardOutcome::Completion { body }) => Ok(body),
        Ok(ForwardOutcome::Stream { .. } | ForwardOutcome::Native(_)) => Err(
            GatewayError::with_status(502, "上游错误地将决策响应当作流式或原生对话返回"),
        ),
        Err(error) => Err(error),
    };
    let (status, raw_response, error) = match &outcome {
        Ok(body) => (200, pipeline::capture_raw_json(body), None),
        Err(error) => (
            i64::from(error.http_status().as_u16()),
            None,
            Some(error.message.clone()),
        ),
    };
    pipeline::record_entry(
        &RecordContext {
            stats: state.request_stats(),
            telemetry,
            started_at,
            model,
            client_model,
            client_reasoning: String::new(),
            client_protocol: proto_name.to_string(),
            status,
            raw_request,
            raw_response,
            is_test: false,
            is_stream: false,
            source,
        },
        error,
    );
    guard.complete();
    outcome
}
