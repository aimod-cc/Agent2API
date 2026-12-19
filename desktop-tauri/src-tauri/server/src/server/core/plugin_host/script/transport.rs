mod lifecycle;
mod pending;
mod frozen;
pub(in crate::server::core::plugin_host) use lifecycle::{HttpDeadline, HttpHandle};

use std::sync::Arc;
use std::time::Duration;

use agent2api_provider_protocol as proto;
use base64::Engine;
use serde_json::{json, Value};

use crate::server::core::{egress, proxies::{ResolvedProxy, ProxyResolution, resolve_account_proxy}};
use lifecycle::Download;
use crate::server::core::plugin_host::wasm::conversation::WorkBuddyExecution;

fn error(message: impl Into<String>) -> proto::WireError {
    proto::WireError::with_code(message, proto::WireError::INTERNAL)
}

fn cancellation() -> proto::WireError {
    proto::WireError::with_code("脚本上游请求已取消", proto::WireError::ABORTED)
}

pub fn resolve_proxy(params: &Value) -> Result<Value, proto::WireError> {
    let proxy = match resolve_account_proxy(params.get("config")) {
        Some(ProxyResolution::Resolved(proxy)) => Some(proxy),
        Some(ProxyResolution::Failed(message)) => return Err(error(message)),
        None => None,
    };
    Ok(match proxy {
        Some(proxy) => crate::server::core::proxies::chain::wire_json(&proxy).map_err(error)?,
        None => Value::Null,
    })
}

pub(super) fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback()
            || address.to_ipv4_mapped().is_some_and(|address| address.is_loopback()),
        None => false,
    }
}

pub(super) fn proxy_for(url: &url::Url, params: &Value) -> Result<Option<ResolvedProxy>, proto::WireError> {
    // 插件的本机浏览器控制与回调不能发往账号的远程代理。
    if is_loopback(url) { return Ok(None); }
    ResolvedProxy::from_json(params.get("proxy").unwrap_or(&Value::Null)).map_err(error)
}

pub async fn open(params: &Value) -> Result<Value, proto::WireError> {
    // 脚本 JSON 不是可信期限入口；不能悄悄忽略字段后声称已执行总期限。
    if params.get("timeout_ms").is_some() {
        return Err(proto::WireError::with_code("此入口不接受单请求总期限参数", "bad_params"));
    }
    let (result, handle) = open_with_client(params, None, None, false, HttpDeadline::default()).await?;
    handle.detach();
    Ok(result)
}

pub(in crate::server::core::plugin_host) enum RequestBody {
    Bytes(bytes::Bytes),
    Multipart(reqwest::multipart::Form),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::server::core::plugin_host) enum SubmissionFailureKind {
    /// 宿主传输层已确认任何请求字节都未发出（发送前校验/建连/TLS/DNS/代理握手阶段失败）。
    ConfirmedNotSent,
    /// 请求可能已送达上游（已开始发送、等待响应头超时、等待中途被取消，或非建连阶段错误）。
    SentOrUncertain,
}

#[derive(Debug)]
pub(in crate::server::core::plugin_host) struct SubmissionOpenError {
    pub error: proto::WireError,
    pub kind: SubmissionFailureKind,
}

impl SubmissionOpenError {
    fn not_sent(error: proto::WireError) -> Self {
        Self { error, kind: SubmissionFailureKind::ConfirmedNotSent }
    }

    fn uncertain(error: proto::WireError) -> Self {
        Self { error, kind: SubmissionFailureKind::SentOrUncertain }
    }
}

pub(in crate::server::core::plugin_host) async fn open_body_with_policy(params: &Value, body: Option<RequestBody>,
    system_proxy_when_unset: bool, deadline: HttpDeadline) -> Result<(Value, HttpHandle), proto::WireError> {
    open_body_submission(params, body, system_proxy_when_unset, deadline)
        .await
        .map_err(|failure| failure.error)
}

pub(in crate::server::core::plugin_host) async fn open_body_submission(params: &Value, body: Option<RequestBody>,
    system_proxy_when_unset: bool, deadline: HttpDeadline) -> Result<(Value, HttpHandle), SubmissionOpenError> {
    open_with_client_classified(params, body, None, system_proxy_when_unset, deadline).await
}

// 客户端和期限都是宿主构造的类型化值，不能从插件 JSON 注入 DNS/代理/重定向/期限策略。
pub(in crate::server::core::plugin_host) async fn open_pinned(params: &Value, client: reqwest::Client,
    deadline: HttpDeadline) -> Result<(Value, HttpHandle), proto::WireError> {
    open_with_client(params, None, Some(client), false, deadline).await
}

pub(in crate::server::core::plugin_host) async fn open_pinned_submission(params: &Value, body: Option<RequestBody>,
    client: reqwest::Client, deadline: HttpDeadline) -> Result<(Value, HttpHandle), SubmissionOpenError> {
    open_with_client_classified(params, body, Some(client), false, deadline).await
}

// 仅宿主可传整个冻结包装、原强执行占用和非Clone发送票；JSON不能替换它们。
// 本分支同步登记唯一worker后独立发送；外层只等结果，取消/trap不丢已execute的future。
pub(in crate::server::core::plugin_host) async fn open_frozen_once<F>(params: &Value, body: bytes::Bytes,
    owner: egress::managed::FrozenHttpClient, execution: Arc<WorkBuddyExecution>, deadline: HttpDeadline,
    headers_deadline: HttpDeadline, permit: F,
) -> Result<(Value, HttpHandle), proto::WireError>
where F: FnOnce(&reqwest::Request) -> Result<(), proto::WireError> + Send + 'static {
    frozen::open(params, body, owner, execution, deadline, headers_deadline, permit).await
}

async fn open_with_client(params: &Value, body: Option<RequestBody>, pinned: Option<reqwest::Client>,
    system_proxy_when_unset: bool, deadline: HttpDeadline) -> Result<(Value, HttpHandle), proto::WireError> {
    open_with_client_classified(params, body, pinned, system_proxy_when_unset, deadline)
        .await
        .map_err(|failure| failure.error)
}

async fn open_with_client_classified(params: &Value, body: Option<RequestBody>, pinned: Option<reqwest::Client>,
    system_proxy_when_unset: bool, deadline: HttpDeadline) -> Result<(Value, HttpHandle), SubmissionOpenError> {
    deadline.check().map_err(SubmissionOpenError::not_sent)?;
    deadline
        .run_result(
            open_inner_classified(params, body, pinned, system_proxy_when_unset, deadline),
            || SubmissionOpenError::uncertain(HttpDeadline::error()),
        )
        .await
}

async fn open_inner_classified(params: &Value, body: Option<RequestBody>, pinned: Option<reqwest::Client>,
    system_proxy_when_unset: bool, deadline: HttpDeadline) -> Result<(Value, HttpHandle), SubmissionOpenError> {
    deadline.check().map_err(SubmissionOpenError::not_sent)?;
    let sensitive = pinned.is_some();
    let url = params["url"]
        .as_str()
        .ok_or_else(|| SubmissionOpenError::not_sent(error("脚本请求缺少地址")))?;
    let url = url::Url::parse(url).map_err(|_| SubmissionOpenError::not_sent(error("脚本请求地址无效")))?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(SubmissionOpenError::not_sent(error("脚本请求只允许不含账号信息的 HTTP 地址")));
    }
    let client = match pinned {
        Some(client) => client,
        None => {
            let proxy = proxy_for(&url, params).map_err(SubmissionOpenError::not_sent)?;
            egress::resolved_client(proxy.as_ref(), system_proxy_when_unset && !is_loopback(&url), "", &[])
                .map_err(|msg| SubmissionOpenError::not_sent(error(msg)))?
        }
    };
    deadline.check().map_err(SubmissionOpenError::not_sent)?;
    let method = reqwest::Method::from_bytes(params["method"].as_str().unwrap_or("GET").as_bytes())
        .map_err(|_| SubmissionOpenError::not_sent(error("脚本请求方法无效")))?;
    let mut request = client.request(method, url.clone());
    let multipart = matches!(body, Some(RequestBody::Multipart(_)));
    let mut sent_headers = Vec::new();
    if let Some(headers) = params["headers"].as_object() {
        if headers.len() > 128 {
            return Err(SubmissionOpenError::not_sent(error("脚本请求头过多")));
        }
        for (key, value) in headers {
            if multipart && key.eq_ignore_ascii_case("content-type") { continue; }
            if matches!(
                key.to_ascii_lowercase().as_str(),
                "host"
                    | "connection"
                    | "content-length"
                    | "transfer-encoding"
                    | "proxy-authorization"
            ) {
                continue;
            }
            if let Some(value) = value.as_str() {
                request = request.header(key, value);
                sent_headers.push((key.clone(), value.to_string()));
            }
        }
    }
    let capture = params["trace"].as_str().and_then(super::trace::find);
    let mut sent_body = Value::Null;
    if let Some(body) = body {
        request = match body {
            // 资源承载的正文在调试开启时同样留痕；未开启不解析，避免额外复制。
            RequestBody::Bytes(bytes) => {
                if capture.is_some() {
                    sent_body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                }
                request.body(bytes)
            }
            RequestBody::Multipart(form) => request.multipart(form),
        };
    } else if let Some(body) = params["body"].as_str() {
        if body.len() > 120 * 1024 * 1024 {
            return Err(SubmissionOpenError::not_sent(error("脚本请求体过大")));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(body)
            .map_err(|_| SubmissionOpenError::not_sent(error("脚本请求体编码无效")))?;
        deadline.check().map_err(SubmissionOpenError::not_sent)?;
        if capture.is_some() {
            sent_body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        }
        request = request.body(bytes);
    }
    deadline.check().map_err(SubmissionOpenError::not_sent)?;
    if let Some(capture) = &capture {
        capture.reset_request(
            url.as_str(),
            params["provider"].as_str().unwrap_or(""),
            &sent_headers,
            &sent_body,
        );
    }
    let handle = lifecycle::register(params, deadline, capture.clone(), sensitive, system_proxy_when_unset)
        .map_err(SubmissionOpenError::not_sent)?;
    let download = &handle.download;
    let mut guard = download.wait(download.response.lock()).await
        .map_err(SubmissionOpenError::not_sent)?;
    let timeout = crate::server::config::timeout_settings()
        .headers_ms()
        .clamp(1000, 600_000);
    let response = download.wait(tokio::time::timeout(Duration::from_millis(timeout), request.send())).await
        .map_err(SubmissionOpenError::uncertain)?
        .map_err(|_| {
            if let Some(trace) = &download.usage_trace {
                trace.failed(crate::server::core::usage_query::network::FailureKind::RequestTimeout,
                    "连接或等待响应头超时");
            }
            SubmissionOpenError::uncertain(proto::WireError::with_code("脚本上游连接等待超时", "timeout"))
        })?
        .map_err(|failure| {
            // reqwest::Error::is_connect / is_builder 仅在请求报文未写出任何字节到已建立连接之前出现；
            // 其余发送中或等待响应头阶段错误均保持 SentOrUncertain。
            let confirmed_not_sent = failure.is_connect() || failure.is_builder();
            if let (Some(trace), Some(kind)) = (&download.usage_trace,
                crate::server::core::usage_query::network::classify(&failure, false)) {
                trace.failed(kind, &egress::describe_error_detail(&failure));
            }
            let wire = if sensitive { error("受控账号服务器连接失败") } else { error(egress::describe_error_detail(&failure)) };
            if confirmed_not_sent {
                SubmissionOpenError::not_sent(wire)
            } else {
                SubmissionOpenError::uncertain(wire)
            }
        })?;
    if let Some(trace) = &download.usage_trace { trace.response(response.status().as_u16()); }
    if let Some(trace_id) = params["trace"].as_str() {
        super::trace::note_upstream_request_id(trace_id, response.headers());
    }
    if let Some(capture) = &capture {
        capture.attach_response(response.status().as_u16(), response.headers());
    }
    let headers: serde_json::Map<String, Value> = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_string(), Value::String(value.to_string())))
        })
        .collect();
    // 按原始条目保留同名头；Set-Cookie 不能合并或按逗号拆分。
    let headers_raw: Vec<(String, String)> = response.headers().iter().filter_map(|(name, value)| {
        value.to_str().ok().map(|value| (name.as_str().to_string(), value.to_string()))
    }).collect();
    let result = json!({ "id": handle.id(), "status": response.status().as_u16(), "headers": headers,
        "headers_raw": headers_raw, "url": response.url().as_str() });
    download.check().map_err(SubmissionOpenError::uncertain)?;
    *guard = Some(response);
    download.check().map_err(SubmissionOpenError::uncertain)?;
    drop(guard);
    Ok((result, handle))
}

pub async fn read(params: &Value) -> Result<Value, proto::WireError> {
    let id = params["id"].as_str().ok_or_else(|| error("缺少脚本网络会话"))?;
    let download = lifecycle::find(id)?;
    if download.holds_frozen() { return Err(error("封闭HTTP响应只允许原Context持有的具体对象读取")); }
    read_download(id, &download).await
}

/// io 错误 → 读失败的种类。只有固定的几个名字，不带错误原文（错误码里就用它）。
fn io_read_failure_kind(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::UnexpectedEof => "unexpected_eof",
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted => "connection_reset",
        std::io::ErrorKind::BrokenPipe => "broken_pipe",
        std::io::ErrorKind::TimedOut => "timeout",
        _ => "read_error",
    }
}

/// reqwest 的错误是一条链：外层是它自己的分类（超时 / 建连 / 读响应体），往里才是
/// hyper 与 io 的原因，越靠里越具体。所以先沿链找认识的 io 错误，找不到再退回外层分类。
fn read_failure_kind(failure: &reqwest::Error) -> &'static str {
    if failure.is_timeout() { return "timeout"; }
    if failure.is_connect() { return "connect"; }
    let mut source = std::error::Error::source(failure);
    while let Some(cause) = source {
        if let Some(error) = cause.downcast_ref::<std::io::Error>() {
            let kind = io_read_failure_kind(error);
            if kind != "read_error" { return kind; }
        }
        source = cause.source();
    }
    if failure.is_body() { "body_read" } else { "read_error" }
}

/// 与 `provider_http:` 同一种形态：前缀 + 一段 JSON，只放机器可读的分类。
fn read_failure_code(failure: &reqwest::Error) -> String {
    format!("stream_read:{}", json!({ "kind": read_failure_kind(failure) }))
}

async fn read_download(id: &str, download: &Arc<Download>) -> Result<Value, proto::WireError> {
    let result = read_inner(download).await;
    let done = result.as_ref().is_ok_and(|value| value["done"] == true);
    let result = if done { result } else { match download.check() { Ok(()) => result, Err(error) => Err(error) } };
    if result.is_err() || done {
        // 包括拿锁、pending、取消等早退错误，不能只删 Context 归属而留下全局下载。
        lifecycle::close_matching(id, download);
    }
    result
}

async fn read_inner(download: &Download) -> Result<Value, proto::WireError> {
    download.check()?;
    *download.wait(download.touched.lock()).await? = std::time::Instant::now();
    download.check()?;
    let mut guard = download.wait(download.response.lock()).await?;
    download.check()?;
    let cached = {
        let mut pending = download.wait(download.pending.lock()).await?;
        download.check()?;
        let encoded = pending.read_encoded(download.chunk_limit)?;
        download.check()?;
        encoded
    };
    download.check()?;
    if let Some(data) = cached {
        let result = json!({ "data": data, "done": false });
        download.check()?;
        return Ok(result);
    }
    let response = guard.as_mut().ok_or_else(|| error("脚本上游响应头尚未就绪"))?;
    let wait = crate::server::config::timeout_settings().stream_idle_ms().clamp(1000, 1_800_000);
    let result = download.wait(tokio::time::timeout(Duration::from_millis(wait), response.chunk())).await?;
    match result {
        Ok(Ok(Some(bytes))) => {
            if let Some(capture) = download.capture().await? { capture.push(&bytes); }
            download.check()?;
            if download.chunk_limit != usize::MAX && bytes.len() > pending::MAX_BYTES {
                return Err(error("上游单次网络分片过大"));
            }
            let size = bytes.len().min(download.chunk_limit);
            if size < bytes.len() {
                let mut pending = download.wait(download.pending.lock()).await?;
                download.check()?;
                pending.store(&bytes[size..])?;
                download.check()?;
            }
            download.check()?;
            let data = base64::engine::general_purpose::STANDARD.encode(&bytes[..size]);
            drop(bytes);
            download.check()?;
            let result = json!({ "data": data, "done": false });
            download.check()?;
            Ok(result)
        }
        Ok(Ok(None)) => {
            download.finish()?;
            if let Some(trace) = &download.usage_trace { trace.finish(); }
            Ok(json!({ "done": true }))
        }
        Ok(Err(failure)) => {
            if let (Some(trace), Some(kind)) = (&download.usage_trace,
                crate::server::core::usage_query::network::classify(&failure, true)) {
                trace.failed(kind, &egress::describe_error_detail(&failure));
            }
            // 描述照旧（敏感的请求不透出细节），只在错误码里带上是哪一种读失败
            let code = read_failure_code(&failure);
            Err(if download.sensitive { proto::WireError::with_code("受控账号服务器响应中断", code) }
                else { proto::WireError::with_code(egress::describe_error_detail(&failure), code) })
        }
        Err(_) => {
            if let Some(trace) = &download.usage_trace {
                trace.failed(crate::server::core::usage_query::network::FailureKind::ResponseTimeout,
                    "读取上游响应超时");
            }
            Err(proto::WireError::with_code("脚本上游响应空闲超时", "timeout"))
        }
    }
}

pub fn close(params: &Value) {
    if let Some(id) = params["id"].as_str() { lifecycle::close_id(id); }
}

pub fn clear() {
    lifecycle::clear_scripts();
    super::protocol::clear();
    super::websocket::clear();
}

pub fn convert(params: &Value) -> Result<Value, proto::WireError> {
    let body = &params["body"];
    let model = params["model"].as_str().unwrap_or("");
    match params["protocol"].as_str().unwrap_or("chat") {
        "anthropic" => {
            crate::server::core::protocol::anthropic_outbound::anthropic_request_from_chat(
                body, model,
            )
            .map_err(error)
        }
        "responses" => {
            crate::server::core::protocol::responses_outbound::responses_request_from_chat(
                body, model,
            )
            .map_err(error)
        }
        "chat" => {
            // 按 key 写入只对对象成立：serde_json 的可变索引遇到字符串、数组
            // 这类值会 panic，而 release 档 `panic = "abort"`，脚本插件一次 rpc
            // 就能带走整个进程 —— 形状不对回错误。缺省（null）照旧补成对象。
            if !body.is_object() && !body.is_null() {
                return Err(proto::WireError::with_code(
                    "协议转换请求体必须是对象",
                    "bad_params",
                ));
            }
            let mut body = body.clone();
            body["model"] = json!(model);
            Ok(body)
        }
        _ => Err(proto::WireError::with_code(
            "脚本插件使用了尚未支持的模型协议",
            proto::WireError::UNSUPPORTED,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        convert, io_read_failure_kind, open_body_with_policy, open_pinned_submission,
        HttpDeadline, SubmissionFailureKind,
    };
    use serde_json::json;

    /// 回归：chat 协议的 `body` 不是对象时回 `bad_params`，而不是按 key 写入。
    ///
    /// 旧实现直接 `body["model"] = …`：serde_json 的可变索引遇到字符串、数组
    /// 这类值会 panic，而 release 档 `panic = "abort"`，脚本插件一次 rpc
    /// （`script.protocol.request`）就能带走整个进程。
    #[test]
    fn convert_rejects_non_object_chat_body_without_panicking() {
        for body in [json!("x"), json!(["x"])] {
            let error = convert(&json!({ "protocol": "chat", "model": "m", "body": body }))
                .expect_err("非对象请求体必须被拒绝");
            assert_eq!(error.code.as_deref(), Some("bad_params"));
        }
    }

    /// 对象请求体照常写入 model，不能被上面的修复误伤。
    #[test]
    fn convert_sets_model_on_object_chat_body_without_panicking() {
        let converted = convert(&json!({
            "protocol": "chat",
            "model": "m",
            "body": { "messages": [] },
        }))
        .expect("对象请求体必须转换成功");
        assert_eq!(converted, json!({ "model": "m", "messages": [] }));
    }

    /// 读上游响应体中途失败时，错误码要带上是哪一种失败。
    ///
    /// 此前读失败一律回 `internal`：插件分不清是上游提前关了连接、连接被重置，
    /// 还是超时。用本机回环服务造一个「声明 100 字节、只发 7 字节就关连接」的
    /// 截断响应来验证，不依赖外网。
    #[tokio::test]
    async fn truncated_upstream_body_reports_why_the_read_failed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            // 先把请求头读完再回：带着没读的数据关连接，内核发的是 RST 而不是 FIN，
            // 客户端那边看到的就成了「连接被重置」，这里要造的「响应体被截断」不复现。
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let read = socket.read(&mut buf).await.unwrap();
                assert!(read > 0, "客户端没发完请求头就断了");
                request.extend_from_slice(&buf[..read]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                .await
                .unwrap();
            drop(socket);
        });
        let params = json!({
            "id": "read-failure-truncated",
            "method": "GET",
            "url": format!("http://{address}/test"),
            "provider": "test",
        });
        let (head, handle) =
            open_body_with_policy(&params, None, false, HttpDeadline::default()).await.unwrap();
        assert_eq!(head["status"], 200);
        let first = handle.read().await.unwrap();
        assert!(first["data"].as_str().is_some());
        let error = handle.read().await.unwrap_err();
        assert_eq!(error.code.as_deref(), Some(r#"stream_read:{"kind":"unexpected_eof"}"#));
        server.await.unwrap();
    }

    /// 错误码只放固定的种类名：认识的几种 io 错误各有固定名字，其余一律 `read_error`；
    /// 错误描述（哪怕带着敏感文本）不参与。
    #[test]
    fn io_error_kinds_map_to_fixed_read_failure_names() {
        use std::io::ErrorKind;
        let cases = [
            (ErrorKind::UnexpectedEof, "unexpected_eof"),
            (ErrorKind::ConnectionReset, "connection_reset"),
            (ErrorKind::ConnectionAborted, "connection_reset"),
            (ErrorKind::BrokenPipe, "broken_pipe"),
            (ErrorKind::TimedOut, "timeout"),
            (ErrorKind::NotFound, "read_error"),
            (ErrorKind::InvalidData, "read_error"),
            (ErrorKind::Other, "read_error"),
        ];
        for (kind, expected) in cases {
            let error = std::io::Error::new(kind, "Authorization: secret");
            assert_eq!(io_read_failure_kind(&error), expected, "{kind:?}");
        }
    }

    #[tokio::test]
    async fn open_pinned_submission_refused_connect_is_confirmed_not_sent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);

        let params = json!({
            "id": "open-connect-refused",
            "method": "POST",
            "url": format!("http://{address}/api/v2/chat/completions"),
            "provider": "codearts",
        });
        let client = reqwest::Client::new();
        let failure = open_pinned_submission(&params, None, client, HttpDeadline::default())
            .await
            .err()
            .expect("已关闭端口建连必须失败");
        assert_eq!(failure.kind, SubmissionFailureKind::ConfirmedNotSent);
    }

    #[tokio::test]
    async fn open_pinned_submission_disconnect_after_request_write_is_sent_or_uncertain() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            use tokio::io::AsyncReadExt;
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let read = socket.read(&mut buf).await.unwrap();
                assert!(read > 0, "测试需要确认请求头已写出到服务端后再断开");
                request.extend_from_slice(&buf[..read]);
            }
            drop(socket);
        });

        let params = json!({
            "id": "open-disconnect-after-send",
            "method": "POST",
            "url": format!("http://{address}/api/v2/chat/completions"),
            "provider": "codearts",
        });
        let client = reqwest::Client::new();
        let failure = open_pinned_submission(&params, None, client, HttpDeadline::default())
            .await
            .err()
            .expect("请求已写出但服务端未返回响应头就断开必须报错");
        assert_eq!(failure.kind, SubmissionFailureKind::SentOrUncertain);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn open_pinned_submission_deadline_during_headers_wait_is_sent_or_uncertain() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
        let (_release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            use tokio::io::AsyncReadExt;
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let read = socket.read(&mut buf).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buf[..read]);
            }
            let _ = seen_tx.send(());
            let _ = release_rx.await;
        });

        let params = json!({
            "id": "open-headers-deadline",
            "method": "POST",
            "url": format!("http://{address}/api/v2/chat/completions"),
            "provider": "codearts",
        });
        let client = reqwest::Client::new();
        let deadline = HttpDeadline::at(tokio::time::Instant::now() + std::time::Duration::from_millis(80));
        let failure = open_pinned_submission(&params, None, client, deadline)
            .await
            .err()
            .expect("等待响应头超时必须失败");
        let _ = seen_rx.await;
        assert_eq!(failure.kind, SubmissionFailureKind::SentOrUncertain);
        drop(server);
    }
}
