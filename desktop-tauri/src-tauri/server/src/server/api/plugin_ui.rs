//! 插件 UI 资源的托管：`GET /plugins/{pack}/ui/{*rest}`。
//!
//! 页面是包里的静态资源，由网关出给 iframe（不挂 protected，真正的数据请求仍走鉴权接口）。
//! 外部进程类插件在此基础上多两类请求：
//!   - `ui/` 下的静态文件从插件的 `app/ui/` 读取；
//!   - `ui/api/...` 反向代理到该插件进程的 `http://127.0.0.1:<port>/api/...`，
//!     插件自行校验请求头中的控制令牌。
//!
//! 旧的 WASM 插件网页不再托管；未命中外部进程插件时沿用 `plugin_host::resolve_ui_file`。

use axum::body::Body;
use axum::extract::{Path, Request};
use axum::http::{header, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use std::sync::OnceLock;

use crate::server::core::{external_plugins, plugin_host};
use crate::server::errors;

/// GET /plugins/{pack}/ui/{*rest}
pub async fn serve(Path((pack, rest)): Path<(String, String)>, request: Request) -> Response {
    if external_plugins::is_external_plugin(&pack) {
        let method = request.method().clone();
        if rest == "api" || rest.starts_with("api/") {
            return proxy_external(&pack, &rest, request).await;
        }
        if method != Method::GET && method != Method::HEAD {
            return errors::not_found_response(method.as_str(), "plugin-ui");
        }
        let Some(path) = external_plugins::ui_file(&pack, &rest) else {
            return errors::not_found_response("GET", "plugin-ui");
        };
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(_) => return errors::not_found_response("GET", "plugin-ui"),
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime_of(&path))
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| errors::not_found_response("GET", "plugin-ui"));
    }
    let Some(path) = plugin_host::resolve_ui_file(&pack, &rest) else {
        return errors::not_found_response("GET", "plugin-ui");
    };
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(_) => return errors::not_found_response("GET", "plugin-ui"),
    };
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_of(&path))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes));
    response.unwrap_or_else(|_| errors::not_found_response("GET", "plugin-ui"))
}

async fn bad_gateway(message: &str) -> Response {
    Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from(
            serde_json::json!({ "error": { "message": message } }).to_string(),
        ))
        .unwrap_or_else(|_| Response::new(Body::from(message.to_string())))
}

async fn proxy_external(pack: &str, rest: &str, request: Request) -> Response {
    let Some(base) = external_plugins::proxy_target(pack) else {
        return bad_gateway("外部插件不存在").await;
    };
    let method = request.method().clone();
    let query = request
        .uri()
        .query()
        .map(|value| format!("?{value}"))
        .unwrap_or_default();
    let url = format!("{base}/{rest}{query}");
    let headers = request.headers().clone();
    let body = match axum::body::to_bytes(request.into_body(), 32 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => return bad_gateway("请求体读取失败或过大").await,
    };
    let reqwest_method =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    let client = CLIENT.get_or_init(reqwest::Client::new);
    let mut builder = client.request(reqwest_method, &url);
    for (name, value) in headers.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        // 不把宿主的管理员会话凭据转发给外部插件进程。
        if matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "accept-encoding"
                | "cookie"
                | "authorization"
                | "x-panel-token"
                | "x-panel-refresh"
                | "x-panel-entry"
        ) {
            continue;
        }
        if let (Ok(header_name), Ok(header_value)) = (
            reqwest::header::HeaderName::from_bytes(lower.as_bytes()),
            reqwest::header::HeaderValue::from_bytes(value.as_bytes()),
        ) {
            builder = builder.header(header_name, header_value);
        }
    }
    builder = builder.body(body.to_vec());
    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) => return bad_gateway(&format!("无法连接外部插件服务：{error}")).await,
    };
    let status = response.status();
    let response_headers = response.headers().clone();
    let bytes = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(error) => return bad_gateway(&format!("读取外部插件响应失败：{error}")).await,
    };
    let mut out = Response::builder()
        .status(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY));
    for (name, value) in response_headers.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "connection"
                | "transfer-encoding"
                | "content-length"
                | "content-encoding"
                | "set-cookie"
        ) {
            continue;
        }
        if let (Ok(header_name), Ok(header_value)) = (
            HeaderName::from_bytes(lower.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            out = out.header(header_name, header_value);
        }
    }
    out.header(header::CONTENT_LENGTH, bytes.len())
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::from("外部插件响应无效")))
}

/// 扩展名 → content-type。插件页面是一组前端资源，常见类型够用。
fn mime_of(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "map" => "application/json",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}
