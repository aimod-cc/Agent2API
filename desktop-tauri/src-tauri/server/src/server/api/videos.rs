//! OpenAI 兼容 Videos API 的通用宿主入口。
//! 具体厂商的提交/轮询协议全部在提供商插件里（`videos.capabilities/generate/retrieve`）；
//! 主程序只负责模型路由、任务登记、鉴权、取回视频内容与错误包装。

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::key_scope;
use crate::server::core::providers::adapter::adapter_by_id_ready;
use crate::server::core::providers::videos::{self, VideoOperation};
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::ForwardOutcome;
use crate::server::core::video_tasks::{self, VideoTask};
use crate::server::errors::GatewayError;
use crate::server::ServerState;

const MAX_VIDEO_BYTES: usize = 256 * 1024 * 1024;

fn json_response(status: StatusCode, body: Value) -> Response {
    let text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".into());
    let mut response = Response::new(Body::from(text));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    response
}

fn error_response(error: GatewayError) -> Response {
    error.payload_response()
}

fn scope_key_id(scope: Option<&key_scope::KeyScope>) -> String {
    scope.and_then(|scope| scope.key_id()).unwrap_or("").to_string()
}

fn resolve_model(model: &str, scope: Option<&key_scope::KeyScope>) -> Result<Vec<String>, GatewayError> {
    if model.trim().is_empty() {
        return Err(GatewayError::bad_request("model 必须是非空字符串"));
    }
    if !key_scope::allows_model(scope, model) {
        return Err(GatewayError::with_status(404, format!("模型 '{model}' 不在这把网关 Key 的可用模型列表里"))
            .with_code("model_not_found"));
    }
    let providers: Vec<String> = videos::video_providers(model)
        .into_iter()
        .filter(|provider| key_scope::allows_provider(scope, provider))
        .collect();
    if providers.is_empty() {
        let known = crate::server::core::providers::catalog::forwarding_providers(model);
        if known.is_empty() {
            return Err(GatewayError::with_status(404, format!("未知模型 '{model}'")).with_code("model_not_found"));
        }
        return Err(GatewayError::bad_request(format!(
            "模型 '{model}' 没有获准使用的视频生成通道，请从 GET /v1/models 选择视频模型并更新插件"
        ))
        .with_code("video_generation_not_supported"));
    }
    Ok(providers)
}

async fn pick_target(
    state: &ServerState,
    providers: &[String],
    scope: Option<&key_scope::KeyScope>,
) -> Result<(String, String, Arc<dyn crate::server::core::providers::adapter::ProviderAdapter>), GatewayError> {
    for provider in providers {
        let ids = state.store().route_account_ids_for_provider(provider);
        for id in ids {
            if !key_scope::allows_account(scope, &id) {
                continue;
            }
            if let Some(account) = state.store().route_account(&id) {
                if account.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
            }
            let adapter = adapter_by_id_ready(provider)
                .await?
                .ok_or_else(|| GatewayError::with_status(503, format!("提供商 {provider} 当前不可用")))?;
            if !adapter.supports_video_generation() {
                continue;
            }
            return Ok((provider.clone(), id, adapter));
        }
    }
    Err(GatewayError::with_status(
        503,
        "没有可用的视频生成账号：请先添加并启用支持视频的账号，并确认提供商插件已更新",
    ))
}

fn video_body(value: &Value) -> Result<(String, String), GatewayError> {
    let body = value.as_object().ok_or_else(|| GatewayError::bad_request("请求体必须是 JSON 对象"))?;
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GatewayError::bad_request("model 必须是非空字符串"))?
        .to_string();
    let prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GatewayError::bad_request("prompt 必须是非空字符串"))?
        .to_string();
    if prompt.chars().count() > 32_000 {
        return Err(GatewayError::bad_request("prompt 最多 32000 个字符"));
    }
    Ok((model, prompt))
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| {
        v.as_str()
            .map(str::to_string)
            .or_else(|| v.as_i64().map(|n| n.to_string()))
    })
}

pub async fn create(
    State(state): State<ServerState>,
    headers: HeaderMap,
    scope: Option<axum::Extension<key_scope::KeyScope>>,
    body: Bytes,
) -> Response {
    let scope = scope.map(|axum::Extension(scope)| scope);
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return error_response(GatewayError::bad_request("请求体必须是有效 JSON 对象")),
    };
    let (model, _prompt) = match video_body(&payload) {
        Ok(value) => value,
        Err(error) => return error_response(error),
    };
    let providers = match resolve_model(&model, scope.as_ref()) {
        Ok(providers) => providers,
        Err(error) => return error_response(error),
    };
    let (_provider, account_id, adapter) = match pick_target(&state, &providers, scope.as_ref()).await {
        Ok(target) => target,
        Err(error) => return error_response(error),
    };
    let telemetry = Arc::new(RequestTelemetry::new());
    let outcome = match adapter
        .forward_videos(
            &account_id,
            &payload,
            &headers,
            None,
            VideoOperation::Generate,
            &telemetry,
        )
        .await
    {
        Ok(ForwardOutcome::Completion { body }) => body,
        Ok(_) => return error_response(GatewayError::with_status(502, "插件错误地把视频响应当作对话流")),
        Err(error) => return error_response(error),
    };
    let Some(upstream_id) = outcome.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return error_response(
            GatewayError::with_status(502, "插件没有返回视频任务 id").with_code("video_output_uncertain"),
        );
    };
    let created_at = outcome
        .get("created_at")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| crate::server::logging::now_ms() / 1000);
    let task = VideoTask {
        id: crate::server::core::protocol::random_id("video"),
        provider: _provider.clone(),
        account_id,
        upstream_id: upstream_id.to_string(),
        model: model.clone(),
        created_at,
        seconds: string_field(&outcome, "seconds"),
        resolution: string_field(&outcome, "resolution"),
        key_id: scope_key_id(scope.as_ref()),
    };
    if !video_tasks::insert(&state, &task) {
        return error_response(GatewayError::with_status(
            503,
            "视频任务已提交，但本地任务登记失败（数据库不可用），无法安全查询与取回；未自动重发",
        )
        .with_code("video_output_uncertain"));
    }
    let merged = video_tasks::merge_task(outcome, &task);
    json_response(StatusCode::OK, merged)
}

async fn call_retrieve(
    task: &VideoTask,
    headers: &HeaderMap,
) -> Result<Value, GatewayError> {
    let adapter = adapter_by_id_ready(&task.provider)
        .await?
        .ok_or_else(|| GatewayError::with_status(503, format!("提供商 {} 当前不可用", task.provider)))?;
    let body = json!({ "video_id": task.upstream_id });
    let telemetry = Arc::new(RequestTelemetry::new());
    let outcome = adapter
        .forward_videos(
            &task.account_id,
            &body,
            headers,
            None,
            VideoOperation::Retrieve,
            &telemetry,
        )
        .await?;
    match outcome {
        ForwardOutcome::Completion { body } => Ok(video_tasks::merge_task(body, task)),
        _ => Err(GatewayError::with_status(502, "插件错误地把视频查询响应当作对话流")),
    }
}

fn visible_task(
    state: &ServerState,
    id: &str,
    scope: Option<&key_scope::KeyScope>,
) -> Result<VideoTask, GatewayError> {
    let task = video_tasks::get(state, id)
        .ok_or_else(|| GatewayError::with_status(404, format!("未知视频任务 '{id}'")))?;
    let key_id = scope_key_id(scope);
    if !task.key_id.is_empty() && task.key_id != key_id {
        return Err(GatewayError::with_status(404, format!("未知视频任务 '{id}'")));
    }
    if !key_scope::allows_provider(scope, &task.provider) || !key_scope::allows_model(scope, &task.model) {
        return Err(GatewayError::with_status(403, "该视频任务不在当前网关 Key 的权限范围内"));
    }
    Ok(task)
}

pub async fn retrieve(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    scope: Option<axum::Extension<key_scope::KeyScope>>,
) -> Response {
    let scope = scope.map(|axum::Extension(scope)| scope);
    let task = match visible_task(&state, &id, scope.as_ref()) {
        Ok(task) => task,
        Err(error) => return error_response(error),
    };
    match call_retrieve(&task, &headers).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(error) => error_response(error),
    }
}

fn public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let octets = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_unspecified()
                || ip.is_multicast()
                || octets[0] == 0
                || octets[0] >= 240)
        }
        std::net::IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return public_ip(std::net::IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] == 0x2001 && segments[1] == 0x0db8))
        }
    }
}

async fn public_video_url(url: &str) -> Result<url::Url, GatewayError> {
    let parsed = url::Url::parse(url).map_err(|_| GatewayError::with_status(502, "插件返回的视频地址无效"))?;
    if parsed.scheme() != "https" {
        return Err(GatewayError::with_status(502, "插件返回的视频地址必须是公网 HTTPS"));
    }
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) => {
            if !public_ip(std::net::IpAddr::V4(ip)) {
                return Err(GatewayError::with_status(502, "插件返回的视频地址指向内网或保留地址"));
            }
        }
        Some(url::Host::Ipv6(ip)) => {
            if !public_ip(std::net::IpAddr::V6(ip)) {
                return Err(GatewayError::with_status(502, "插件返回的视频地址指向内网或保留地址"));
            }
        }
        Some(url::Host::Domain(domain)) => {
            let lower = domain.to_ascii_lowercase();
            if lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
                || lower.ends_with(".internal")
                || !lower.contains('.')
            {
                return Err(GatewayError::with_status(502, "插件返回的视频地址不是公网域名"));
            }
            let port = parsed.port_or_known_default().unwrap_or(443);
            let resolved = tokio::net::lookup_host((domain, port))
                .await
                .map_err(|_| GatewayError::with_status(502, "视频地址域名解析失败"))?;
            let mut found = false;
            for address in resolved {
                found = true;
                if !public_ip(address.ip()) {
                    return Err(GatewayError::with_status(502, "插件返回的视频地址解析到内网或保留地址"));
                }
            }
            if !found {
                return Err(GatewayError::with_status(502, "视频地址域名没有可用解析结果"));
            }
        }
        None => return Err(GatewayError::with_status(502, "插件返回的视频地址缺少主机名")),
    }
    Ok(parsed)
}

async fn download_video(url: &str) -> Result<(Vec<u8>, String), GatewayError> {
    let parsed = public_video_url(url).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| GatewayError::with_status(502, "无法创建视频下载客户端"))?;
    let response = client
        .get(parsed)
        .send()
        .await
        .map_err(|_| GatewayError::with_status(502, "视频下载失败"))?;
    if !response.status().is_success() {
        return Err(GatewayError::with_status(
            502,
            format!("视频下载失败：上游返回 HTTP {}", response.status().as_u16()),
        ));
    }
    let mime = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.to_ascii_lowercase().starts_with("video/"))
        .unwrap_or("video/mp4")
        .to_string();
    let bytes = response.bytes().await.map_err(|_| GatewayError::with_status(502, "视频下载中断"))?;
    if bytes.is_empty() {
        return Err(GatewayError::with_status(502, "视频下载为空"));
    }
    if bytes.len() > MAX_VIDEO_BYTES {
        return Err(GatewayError::with_status(413, "视频文件超过 256 MiB 上限"));
    }
    Ok((bytes.to_vec(), mime))
}

pub async fn content(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    scope: Option<axum::Extension<key_scope::KeyScope>>,
) -> Response {
    let scope = scope.map(|axum::Extension(scope)| scope);
    let task = match visible_task(&state, &id, scope.as_ref()) {
        Ok(task) => task,
        Err(error) => return error_response(error),
    };
    let body = match call_retrieve(&task, &headers).await {
        Ok(body) => body,
        Err(error) => return error_response(error),
    };
    let status = body.get("status").and_then(Value::as_str).unwrap_or("");
    let url = body.get("url").and_then(Value::as_str).filter(|s| !s.is_empty());
    let Some(url) = url else {
        let message = if status == "completed" {
            "任务已完成但插件没有返回视频地址"
        } else if status == "failed" {
            "视频任务失败，无内容可取"
        } else {
            "视频尚未生成完成"
        };
        let status_code = if status == "completed" { StatusCode::BAD_GATEWAY } else { StatusCode::CONFLICT };
        return json_response(
            status_code,
            json!({ "error": { "message": message, "type": "invalid_request_error" } }),
        );
    };
    let (bytes, mime) = match download_video(url).await {
        Ok(value) => value,
        Err(error) => return error_response(error),
    };
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("video/mp4")));
    if let Ok(disposition) = HeaderValue::from_str(&format!("inline; filename=\"{}.mp4\"", task.id)) {
        response.headers_mut().insert(header::CONTENT_DISPOSITION, disposition);
    }
    response
}

pub async fn cancel(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> Response {
    json_response(
        StatusCode::NOT_IMPLEMENTED,
        json!({ "error": { "message": format!("视频任务 {id} 的提供商未声明取消能力"), "type": "not_supported" } }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_body_requires_model_and_prompt() {
        let error = video_body(&json!({"model": "m"})).unwrap_err();
        assert!(error.message.contains("prompt"));
        let error = video_body(&json!({"prompt": "p"})).unwrap_err();
        assert!(error.message.contains("model"));
        let (model, prompt) = video_body(&json!({"model": " kling-video-v3 ", "prompt": " p "})).unwrap();
        assert_eq!(model, "kling-video-v3");
        assert_eq!(prompt, "p");
    }

    #[test]
    fn string_field_keeps_numbers_as_text() {
        let value = json!({"seconds": 5, "resolution": "720P"});
        assert_eq!(string_field(&value, "seconds").as_deref(), Some("5"));
        assert_eq!(string_field(&value, "resolution").as_deref(), Some("720P"));
    }

    #[test]
    fn public_ip_rejects_private_loopback_and_mapped_addresses() {
        use std::net::IpAddr;
        assert!(public_ip("8.8.8.8".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("127.0.0.1".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("10.0.0.1".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("192.168.1.1".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("169.254.169.254".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("::1".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("fc00::1".parse::<IpAddr>().unwrap()));
        assert!(!public_ip("::ffff:192.168.1.1".parse::<IpAddr>().unwrap()));
    }

    #[tokio::test]
    async fn public_video_url_rejects_non_https_and_local_hosts() {
        assert!(public_video_url("http://example.com/a.mp4").await.is_err());
        assert!(public_video_url("https://localhost/a.mp4").await.is_err());
        assert!(public_video_url("https://127.0.0.1/a.mp4").await.is_err());
        assert!(public_video_url("https://[::1]/a.mp4").await.is_err());
        assert!(public_video_url("https://printer.local/a.mp4").await.is_err());
        assert!(public_video_url("https://8.8.8.8/a.mp4").await.is_ok());
    }
}
