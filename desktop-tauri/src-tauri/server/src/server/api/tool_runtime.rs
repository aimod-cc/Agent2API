//! 工具服务的运行时端点（对外给客户端调用，自己校验网关 Key）。
//!
//! 与 OmniProxy 的端点路径逐字对齐（客户端接入地址写死，改动会影响已接入方）：
//!   · `GET  /skill/web-search`           服务元数据（免鉴权）
//!   · `POST /skill/web-search/search`    批量搜索
//!   · `POST /skill/web-search/fetch`     批量抓取
//!   · `POST /mcp/web-search`             网络搜索 MCP（Streamable HTTP）
//!   · `POST /mcp/vision`                 视觉分析 MCP
//!   · `GET  /api/web-search`             REST 元数据（免鉴权）
//!   · `POST /api/web-search/search|fetch`
//!
//! 鉴权复用网关 Key（`Authorization: Bearer <key>` 或 `x-api-key`），与模型调用
//! 同一把钥匙；账号型搜索遵守 Key 的提供商白名单，独立搜索 API 不按模型过滤。

use axum::body::Bytes;
use axum::extract::{State, Request};
use axum::http::{header, Extensions, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::server::api::model_access;
use crate::server::core::key_scope::KeyScope;
use crate::server::core::tool_services::{self, McpRequestContext, McpServerKind, SearchErrorCode};
use crate::server::http::parse_body;
use crate::server::ServerState;

/// search / fetch 类工具请求（skill、REST 与网络搜索 MCP）的请求体上限。
/// 正文只是 `{queries:[]}` / `{urls:[]}`（各至多 10 条）这类小 JSON，2 MiB 足够。
/// 网关面整体不设上限（见 `gateway_router`），这几条路由要自己表达。
pub const MAX_SEARCH_REQUEST_BYTES: usize = 2 * 1024 * 1024;
/// 视觉分析 MCP 的请求体上限：图片可以内联成 data URI，与图片 MCP 同一口径。
pub const MAX_VISION_REQUEST_BYTES: usize = super::image_input::MAX_REQUEST_BYTES;

/// 运行时端点均直接挂在网关面，请求 Host 已经是客户端访问的入口地址（直连带端口、
/// 经反代则可能省略标准端口或映射外部端口），因此直接沿用请求 Host，绝不因分端口
/// 部署（`panel_port`）而强行替换成内部网关端口；仅在 Host 缺失时回落到本机回环。
/// 协议判定收口到 `trusted_proxies::resolve_request_scheme`（原生 TLS 恒 `https`，
/// 否则仅可信反代采信 `X-Forwarded-Proto`）。
fn base_url(headers: &HeaderMap, extensions: &Extensions, port: u16) -> String {
    let peer = crate::server::trusted_proxies::peer_from_extensions(extensions);
    let native_tls = crate::server::trusted_proxies::native_tls_from_extensions(extensions);
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("127.0.0.1:{port}"));
    let scheme = crate::server::trusted_proxies::resolve_request_scheme(peer, headers, native_tls);
    format!("{scheme}://{host}")
}

fn unauthorized() -> Response {
    json_response(
        StatusCode::UNAUTHORIZED,
        json!({ "error": { "code": "unauthorized", "message": "Missing or invalid API key. Pass it as \"Authorization: Bearer <Agent2API API Key>\"." } }),
    )
}

/// `/api/web-search/search|fetch` 的前置 Key 校验。这两条路由不挂 `require_api_key`
/// （见 `gateway_router` 的说明），而容量准入排在 handler 之前 —— 不先校验的话，
/// 无效 Key 的请求也要先取并发票、进排队，读完请求体后才被 handler 拒绝。
/// handler 内仍会再校验一次并取出 Key 的限制，这里的响应与 handler 自己回的 401
/// 是同一个。
pub async fn require_tool_key(mut request: Request, next: Next) -> Response {
    let auth_result = model_access::authenticate(request.headers(), "tool");
    crate::server::http::record_gateway_auth_outcome(
        request.headers(),
        request.extensions(),
        &auth_result,
    );
    let Ok(access) = auth_result else {
        return unauthorized();
    };
    // 容量准入按调用方记并发数，与 `require_api_key` 一样把命中的 Key 身份带下去
    request.extensions_mut().insert(access.source.api_key);
    next.run(request).await
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn search_error_response(error: &tool_services::SearchError) -> Response {
    json_response(
        StatusCode::from_u16(error.code.http_status()).unwrap_or(StatusCode::BAD_GATEWAY),
        json!({ "error": { "code": error.code.as_str(), "message": error.message } }),
    )
}

fn skill_disabled() -> Response {
    json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "Skill service is disabled", "code": "skill_service_disabled" }),
    )
}

fn api_disabled() -> Response {
    json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": { "code": "api_service_disabled", "message": "API service is disabled" } }),
    )
}

/* ─── Skill 端点 ───────────────────────────────────────────── */

/// GET /skill/web-search
pub async fn skill_metadata(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    if !tool_services::is_enabled(tool_services::WEB_SEARCH_SERVICE_ID, "skill") {
        return skill_disabled();
    }
    let base = base_url(&headers, &extensions, state.port);
    json_response(
        StatusCode::OK,
        json!({
            "name": tool_services::WEB_SEARCH_SKILL_NAME,
            "version": tool_services::WEB_SEARCH_SKILL_VERSION,
            "recommended_variant": tool_services::recommended_skill_variant(),
            "variants": tool_services::skill_variants(),
            "endpoints": {
                "search": format!("{}/skill/web-search/search", base.trim_end_matches('/')),
                "fetch": format!("{}/skill/web-search/fetch", base.trim_end_matches('/')),
            },
        }),
    )
}

async fn run_tool_operation(
    state: &ServerState,
    scope: Option<&KeyScope>,
    body: Bytes,
    protocol: &str,
    operation: &str,
) -> Response {
    if !tool_services::is_enabled(tool_services::WEB_SEARCH_SERVICE_ID, protocol) {
        return if protocol == "skill" { skill_disabled() } else { api_disabled() };
    }
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": { "code": "invalid_input", "message": error.message } }),
            )
        }
    };
    let field = if operation == "search" { "queries" } else { "urls" };
    let items = match tool_services::batch_items(payload.get(field), field) {
        Ok(items) => items,
        Err(error) => return search_error_response(&error),
    };
    let limit = if operation == "search" {
        match tool_services::extract_limit(&payload) {
            Ok(limit) => limit,
            Err(error) => return search_error_response(&error),
        }
    } else {
        None
    };
    let outcome = if operation == "search" {
        tool_services::run_search(state.store(), scope, items, limit)
            .await
            .map(|run| (run.payload, run.successful))
    } else {
        tool_services::run_fetch(state.store(), scope, items)
            .await
            .map(|run| (run.payload, run.successful))
    };
    match outcome {
        Ok((payload, successful)) => {
            let status = if successful == 0 { StatusCode::BAD_GATEWAY } else { StatusCode::OK };
            json_response(status, payload)
        }
        Err(error) => search_error_response(&error),
    }
}

async fn skill_operation(state: &ServerState, scope: Option<&KeyScope>, body: Bytes, operation: &str) -> Response {
    run_tool_operation(state, scope, body, "skill", operation).await
}

/// POST /skill/web-search/search
pub async fn skill_search(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    let auth_result = model_access::authenticate(&headers, "tool");
    crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
    let Ok(access) = auth_result else {
        return unauthorized();
    };
    skill_operation(&state, access.scope.as_ref(), body, "search").await
}

/// POST /skill/web-search/fetch
pub async fn skill_fetch(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    let auth_result = model_access::authenticate(&headers, "tool");
    crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &auth_result);
    let Ok(access) = auth_result else {
        return unauthorized();
    };
    skill_operation(&state, access.scope.as_ref(), body, "fetch").await
}

/* ─── REST API 端点 ────────────────────────────────────────── */

/// GET /api/web-search
pub async fn api_metadata(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    if !tool_services::is_enabled(tool_services::WEB_SEARCH_SERVICE_ID, "api") {
        return api_disabled();
    }
    let base = base_url(&headers, &extensions, state.port);
    json_response(
        StatusCode::OK,
        json!({
            "name": tool_services::WEB_SEARCH_SKILL_NAME,
            "version": tool_services::WEB_SEARCH_SKILL_VERSION,
            "auth": "Authorization: Bearer <Agent2API API Key>",
            "endpoints": {
                "search": format!("{}/api/web-search/search", base.trim_end_matches('/')),
                "fetch": format!("{}/api/web-search/fetch", base.trim_end_matches('/')),
            },
        }),
    )
}

async fn api_operation(state: &ServerState, scope: Option<&KeyScope>, body: Bytes, operation: &str) -> Response {
    run_tool_operation(state, scope, body, "api", operation).await
}

/// POST /api/web-search/search
pub async fn api_search(State(state): State<ServerState>, headers: HeaderMap, body: Bytes) -> Response {
    let Ok(access) = model_access::authenticate(&headers, "tool") else {
        return unauthorized();
    };
    api_operation(&state, access.scope.as_ref(), body, "search").await
}

/// POST /api/web-search/fetch
pub async fn api_fetch(State(state): State<ServerState>, headers: HeaderMap, body: Bytes) -> Response {
    let Ok(access) = model_access::authenticate(&headers, "tool") else {
        return unauthorized();
    };
    api_operation(&state, access.scope.as_ref(), body, "fetch").await
}

/* ─── MCP 端点 ─────────────────────────────────────────────── */

async fn mcp_post(
    state: &ServerState,
    headers: HeaderMap,
    extensions: &Extensions,
    body: Bytes,
    kind: McpServerKind,
) -> Response {
    let auth_result = model_access::authenticate(&headers, "tool");
    crate::server::http::record_gateway_auth_outcome(&headers, extensions, &auth_result);
    let Ok(access) = auth_result else {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32600, "message": "Unauthorized" } }),
        );
    };
    // 视觉分析 MCP 在进程内调用 /v1/chat/completions，提示词与回复自动复用网关脱敏管线，
    // 图片部分与普通多模态对话一致保持原样；仅图片生成 MCP 仍需拦截。
    if kind == McpServerKind::ImageGeneration
        && crate::server::config::current().privacy_settings().settings.enabled
    {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": "隐私脱敏已开启，此 MCP 端点不支持本地脱敏，未转发"
                }
            }),
        );
    }
    let protocol = "mcp";
    let service = match kind {
        McpServerKind::WebSearch => tool_services::WEB_SEARCH_SERVICE_ID,
        McpServerKind::Vision => tool_services::VISION_SERVICE_ID,
        McpServerKind::ImageGeneration => tool_services::IMAGE_GENERATION_SERVICE_ID,
    };
    if !tool_services::is_enabled(service, protocol) {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32000, "message": "MCP service is disabled" } }),
        );
    }
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32700, "message": "Request body must be a JSON-RPC 2.0 message" } }),
            )
        }
    };
    let owner = super::tool_images::owner(&headers);
    let source = if kind == McpServerKind::ImageGeneration {
        crate::server::request_stats::RequestSource { client: "image-generation".into(), ..access.source }
    } else { access.source };
    let context = McpRequestContext { base_url: base_url(&headers, extensions, state.port), store: state.store().clone(),
        scope: access.scope, key_source: access.key_source, state: state.clone(), source, owner };
    let response = match tool_services::mcp_dispatch(&payload, kind, &context).await {
        Some(response) => json_response(StatusCode::OK, response),
        None => StatusCode::ACCEPTED.into_response(),
    };
    if kind == McpServerKind::ImageGeneration {
        let mut response = response;
        response.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("private, no-store"));
        response
    } else { response }
}

/// POST /mcp/web-search
pub async fn mcp_web_search(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    mcp_post(&state, headers, &extensions, body, McpServerKind::WebSearch).await
}

/// POST /mcp/vision
pub async fn mcp_vision(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    mcp_post(&state, headers, &extensions, body, McpServerKind::Vision).await
}

pub async fn mcp_image_generation(
    State(state): State<ServerState>,
    headers: HeaderMap,
    extensions: Extensions,
    request: axum::extract::Request,
) -> Response {
    if let Err(error) = super::tool_images::validate_origin(&headers) {
        return error.payload_response();
    }
    let img_auth = model_access::authenticate(&headers, "image-generation");
    crate::server::http::record_gateway_auth_outcome(&headers, &extensions, &img_auth);
    if img_auth.is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if crate::server::config::current().privacy_settings().settings.enabled {
        return crate::server::errors::GatewayError::bad_request(
            "隐私脱敏已开启，图片生成 MCP 端点不支持本地脱敏，未转发",
        )
        .with_code("privacy_unsupported_endpoint")
        .payload_response();
    }
    let body = match axum::body::to_bytes(request.into_body(), super::image_input::MAX_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(_) => return crate::server::errors::GatewayError::with_status(413, "图片 MCP 请求不得超过 16 MiB").payload_response(),
    };
    if serde_json::from_slice::<Value>(&body).is_ok_and(|value| value.is_array()) {
        return crate::server::errors::GatewayError::bad_request("图片 MCP 不接受批量提交，请逐个提交任务").payload_response();
    }
    mcp_post(&state, headers, &extensions, body, McpServerKind::ImageGeneration).await
}

/// 非 POST 方法：按规范用 405 明确告知（本类服务不提供服务端主动推流）
pub async fn mcp_unsupported() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        axum::Json(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32600, "message": "Only POST is supported on this MCP endpoint" }
        })),
    )
        .into_response()
}

/// 便于测试与文档引用：错误码 → HTTP 状态
pub fn status_for(code: SearchErrorCode) -> u16 {
    code.http_status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::{IpAddr, SocketAddr};

    fn base_url_with(
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
        native_tls: bool,
        port: u16,
        trusted: &crate::server::trusted_proxies::TrustedProxies,
    ) -> String {
        let host = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("127.0.0.1:{port}"));
        let scheme = crate::server::trusted_proxies::resolve_request_scheme_with(
            peer, headers, native_tls, trusted,
        );
        format!("{scheme}://{host}")
    }

    #[test]
    fn base_url_preserves_reverse_proxy_host_without_injecting_gateway_port() {
        let (trusted, _) = crate::server::trusted_proxies::TrustedProxies::parse("127.0.0.1/32");
        let proxy_peer = Some(SocketAddr::new("127.0.0.1".parse::<IpAddr>().unwrap(), 54321));
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("api.example.com"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(base_url_with(&headers, proxy_peer, false, 3065, &trusted), "https://api.example.com");

        headers.insert("x-forwarded-proto", HeaderValue::from_static("HTTPS, http"));
        assert_eq!(base_url_with(&headers, proxy_peer, false, 3065, &trusted), "https://api.example.com");

        headers.insert(header::HOST, HeaderValue::from_static("api.example.com:8443"));
        assert_eq!(base_url_with(&headers, proxy_peer, false, 3065, &trusted), "https://api.example.com:8443");

        // 不可信对端伪造 x-forwarded-proto 时应忽略并保持 http
        let untrusted_peer = Some(SocketAddr::new("203.0.113.5".parse::<IpAddr>().unwrap(), 54321));
        assert_eq!(base_url_with(&headers, untrusted_peer, false, 3065, &trusted), "http://api.example.com:8443");

        // 原生 TLS 标记恒为 https
        let mut native_headers = HeaderMap::new();
        native_headers.insert(header::HOST, HeaderValue::from_static("api.example.com:8443"));
        let mut ext = Extensions::new();
        ext.insert(crate::server::tls::NativeTlsConnection);
        assert_eq!(base_url(&native_headers, &ext, 3065), "https://api.example.com:8443");
    }

    #[test]
    fn base_url_preserves_direct_host_and_falls_back_when_missing() {
        let mut headers = HeaderMap::new();
        let ext = Extensions::new();
        headers.insert(header::HOST, HeaderValue::from_static("192.168.1.10:3065"));
        assert_eq!(base_url(&headers, &ext, 3065), "http://192.168.1.10:3065");

        headers.insert(header::HOST, HeaderValue::from_static("[::1]:3065"));
        assert_eq!(base_url(&headers, &ext, 3065), "http://[::1]:3065");

        let empty = HeaderMap::new();
        assert_eq!(base_url(&empty, &ext, 3065), "http://127.0.0.1:3065");

        let mut blank = HeaderMap::new();
        blank.insert(header::HOST, HeaderValue::from_static("   "));
        assert_eq!(base_url(&blank, &ext, 3065), "http://127.0.0.1:3065");
    }
}
