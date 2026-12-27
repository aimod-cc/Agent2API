//! 内置纯 Rust MCP 工具桥梁：
//! 1. 主程序监听 127.0.0.1 随机端口，按会话随机令牌鉴权，直接提供 MCP JSON-RPC 2.0 服务；
//! 2. `agy acp --ide-mcp-port` 启动私有 `nc`/`nc.cmd` 垫片，拉起本进程 `--internal-agy-mcp-bridge`
//!    仅做认证握手 + stdin/stdout <-> TCP 原始字节转发，零 Node.js / 零外部工具依赖。

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_util::sync::CancellationToken;

const PROTOCOL_VERSION: &str = "2025-11-25";
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOOL_SCHEMA_DEPTH: usize = 16;
const IDE_CALL_DEADLINE_SECS: u64 = 150;
pub(super) const ENV_MCP_PORT: &str = "A2A_AGY_MCP_PORT";
pub(super) const ENV_MCP_TOKEN: &str = "A2A_AGY_MCP_TOKEN";
pub const INTERNAL_BRIDGE_ARG: &str = "--internal-agy-mcp-bridge";

/// 由 `agent2api-server` 与桌面端入口在 `main()` 最开头调用：
/// 仅完成一次本地令牌认证并把 stdin/stdout 双向桥接到主程序回环控制端口，不启动任何服务或窗口。
pub fn run_mcp_stdio_bridge() -> std::process::ExitCode {
    let port: u16 = match std::env::var(ENV_MCP_PORT)
        .ok()
        .and_then(|v| v.trim().parse().ok())
    {
        Some(p) if p > 0 => p,
        _ => return std::process::ExitCode::from(1),
    };
    let token = match std::env::var(ENV_MCP_TOKEN) {
        Ok(t) if !t.is_empty() && t.len() <= 256 && !t.chars().any(char::is_control) => t,
        _ => return std::process::ExitCode::from(1),
    };
    let mut stream = match std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
        Ok(s) => s,
        Err(_) => return std::process::ExitCode::from(1),
    };
    let _ = stream.set_nodelay(true);
    let auth_line = format!("{{\"a2a_auth\":{}}}\n", serde_json::to_string(&token).unwrap_or_default());
    if stream.write_all(auth_line.as_bytes()).is_err() || stream.flush().is_err() {
        return std::process::ExitCode::from(1);
    }
    let mut reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return std::process::ExitCode::from(1),
    };
    let writer_thread = std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 16 * 1024];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if stream.write_all(&buf[..n]).is_err() || stream.flush().is_err() {
                        break;
                    }
                }
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = std::io::stdout().lock();
    let mut buf_reader = std::io::BufReader::new(&mut reader_stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match buf_reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if stdout.write_all(&line).is_err() || stdout.flush().is_err() {
                    break;
                }
            }
        }
    }
    drop(writer_thread);
    std::process::ExitCode::SUCCESS
}

#[derive(Clone, Debug)]
pub(super) struct ToolCallRequest {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug)]
pub(super) struct ToolCallResponse {
    pub content: String,
    pub is_error: bool,
}

pub(super) struct SessionMcpState {
    pub tools: Mutex<Vec<Value>>,
    pub tools_version: Mutex<u64>,
    pub listed_version: Mutex<u64>,
    pub listed_notify: Notify,
    pub outbound: Mutex<Option<(u64, mpsc::UnboundedSender<String>)>>,
    pub incoming_calls: Mutex<Option<mpsc::UnboundedSender<(ToolCallRequest, oneshot::Sender<ToolCallResponse>)>>>,
    pub connections_accepted: AtomicU64,
    pub initialized_count: AtomicU64,
    pub tools_list_count: AtomicU64,
    pub parse_errors: AtomicU64,
}

impl SessionMcpState {
    pub(super) fn new(tools: Vec<Value>) -> Arc<Self> {
        Arc::new(Self {
            tools: Mutex::new(tools),
            tools_version: Mutex::new(1),
            listed_version: Mutex::new(0),
            listed_notify: Notify::new(),
            outbound: Mutex::new(None),
            incoming_calls: Mutex::new(None),
            connections_accepted: AtomicU64::new(0),
            initialized_count: AtomicU64::new(0),
            tools_list_count: AtomicU64::new(0),
            parse_errors: AtomicU64::new(0),
        })
    }

    pub(super) fn attach_outbound(&self, conn_id: u64, tx: mpsc::UnboundedSender<String>) {
        if let Ok(mut guard) = self.outbound.lock() {
            *guard = Some((conn_id, tx));
        }
    }

    pub(super) fn detach_outbound(&self, conn_id: u64) {
        if let Ok(mut guard) = self.outbound.lock() {
            if guard.as_ref().is_some_and(|(id, _)| *id == conn_id) {
                guard.take();
            }
        }
    }

    pub(super) fn has_tool(&self, name: &str) -> bool {
        self.tools
            .lock()
            .map(|list| list.iter().any(|item| item["name"].as_str() == Some(name)))
            .unwrap_or(false)
    }

    pub(super) fn set_tools(&self, tools: Vec<Value>) -> (u64, bool) {
        let mut guard = self.tools.lock().unwrap_or_else(|e| e.into_inner());
        let same = *guard == tools;
        let mut ver = self.tools_version.lock().unwrap_or_else(|e| e.into_inner());
        if !same {
            *guard = tools;
            *ver += 1;
        }
        let target = *ver;
        drop(ver);
        drop(guard);
        let needs_wait = !same || self.listed_version.lock().map(|v| *v < target).unwrap_or(true);
        if needs_wait {
            self.notify_tools_changed();
        }
        (target, needs_wait)
    }

    pub(super) fn notify_tools_changed(&self) {
        if let Ok(guard) = self.outbound.lock() {
            if let Some((_, tx)) = guard.as_ref() {
                let _ = tx.send(
                    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }).to_string(),
                );
            }
        }
    }

    pub(super) async fn wait_listed(
        &self,
        version: u64,
        timeout: Duration,
        hub: &McpHub,
    ) -> Result<(), proto::WireError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.listed_notify.notified();
            if self
                .listed_version
                .lock()
                .map(|v| *v >= version)
                .unwrap_or(false)
            {
                return Ok(());
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let listed = self.listed_version.lock().map(|v| *v).unwrap_or(0);
                let conns = self.connections_accepted.load(Ordering::Relaxed);
                let inits = self.initialized_count.load(Ordering::Relaxed);
                let lists = self.tools_list_count.load(Ordering::Relaxed);
                let parse_errs = self.parse_errors.load(Ordering::Relaxed);
                let auth_fails = hub.auth_failures();
                crate::server::logging::log_with_level(
                    "[AntigravityACP]",
                    &format!(
                        "等待官方 agy 确认客户端工具目录超时（shim={}, port={}, conns={}, auth_fails={}, initialized={}, tools_list={}, parse_errors={}, listed={}/{}）",
                        hub.shim_mode(),
                        hub.port(),
                        conns,
                        auth_fails,
                        inits,
                        lists,
                        parse_errs,
                        listed,
                        version,
                    ),
                    "warn",
                );
                return Err(proto::WireError::with_code(
                    "等待官方 agy 确认客户端工具目录超时，未发送请求",
                    "antigravity_transient",
                ));
            }
        }
    }

    pub(super) fn bind_call_channel(
        &self,
        tx: Option<mpsc::UnboundedSender<(ToolCallRequest, oneshot::Sender<ToolCallResponse>)>>,
    ) {
        if let Ok(mut guard) = self.incoming_calls.lock() {
            *guard = tx;
        }
    }
}

pub(super) struct McpHub {
    port: u16,
    shim_dir: PathBuf,
    shim_mode: &'static str,
    #[cfg(windows)]
    exe_path: String,
    sessions: Arc<Mutex<HashMap<String, Arc<SessionMcpState>>>>,
    auth_failures: Arc<AtomicU64>,
    cancel: CancellationToken,
}

impl McpHub {
    pub(super) async fn start(parent_cancel: CancellationToken) -> Result<Arc<Self>, proto::WireError> {
        let shim = super::mcp_shim::ensure_shim_dir()?;
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .map_err(|_| proto::WireError::with_code("无法启动本地 MCP 工具桥接端口", "internal"))?;
        let port = listener
            .local_addr()
            .map_err(|_| proto::WireError::with_code("无法读取本地 MCP 端口", "internal"))?
            .port();
        let sessions: Arc<Mutex<HashMap<String, Arc<SessionMcpState>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let auth_failures = Arc::new(AtomicU64::new(0));
        let next_conn_id = Arc::new(AtomicU64::new(0));
        let cancel = parent_cancel.child_token();

        let accept_sessions = sessions.clone();
        let accept_auth_failures = auth_failures.clone();
        let accept_next_conn_id = next_conn_id.clone();
        let accept_cancel = cancel.clone();
        crate::spawn_task(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = accept_cancel.cancelled() => break,
                    res = listener.accept() => {
                        let Ok((stream, _)) = res else { continue };
                        let sessions = accept_sessions.clone();
                        let auth_failures = accept_auth_failures.clone();
                        let conn_id = accept_next_conn_id.fetch_add(1, Ordering::Relaxed) + 1;
                        let conn_cancel = accept_cancel.clone();
                        crate::spawn_task(async move {
                            handle_connection(stream, sessions, auth_failures, conn_id, conn_cancel).await;
                        });
                    }
                }
            }
        });

        Ok(Arc::new(Self {
            port,
            shim_dir: shim.dir,
            shim_mode: shim.mode,
            #[cfg(windows)]
            exe_path: shim.exe_path,
            sessions,
            auth_failures,
            cancel,
        }))
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn shim_dir(&self) -> &Path {
        &self.shim_dir
    }

    pub(super) fn shim_mode(&self) -> &'static str {
        self.shim_mode
    }

    #[cfg(windows)]
    pub(super) fn exe_path(&self) -> &str {
        &self.exe_path
    }

    pub(super) fn auth_failures(&self) -> u64 {
        self.auth_failures.load(Ordering::Relaxed)
    }

    pub(super) fn register(&self, token: String, state: Arc<SessionMcpState>) {
        if let Ok(mut map) = self.sessions.lock() {
            map.insert(token, state);
        }
    }

    pub(super) fn unregister(&self, token: &str) {
        if let Ok(mut map) = self.sessions.lock() {
            map.remove(token);
        }
    }

    pub(super) fn shutdown(&self) {
        self.cancel.cancel();
        if let Ok(mut map) = self.sessions.lock() {
            map.clear();
        }
    }
}

fn constant_time_lookup(
    sessions: &Mutex<HashMap<String, Arc<SessionMcpState>>>,
    candidate: &str,
) -> Option<Arc<SessionMcpState>> {
    let map = sessions.lock().ok()?;
    let mut matched: Option<Arc<SessionMcpState>> = None;
    let cand_bytes = candidate.as_bytes();
    for (key, value) in map.iter() {
        let key_bytes = key.as_bytes();
        if key_bytes.len() == cand_bytes.len() {
            let mut diff = 0u8;
            for (a, b) in key_bytes.iter().zip(cand_bytes.iter()) {
                diff |= a ^ b;
            }
            if diff == 0 {
                matched = Some(value.clone());
            }
        }
    }
    matched
}

async fn handle_connection(
    stream: TcpStream,
    sessions: Arc<Mutex<HashMap<String, Arc<SessionMcpState>>>>,
    auth_failures: Arc<AtomicU64>,
    conn_id: u64,
    cancel: CancellationToken,
) {
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut auth_buf = String::new();
    let auth_ok = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut auth_buf)).await;
    if !matches!(auth_ok, Ok(Ok(n)) if n > 0 && n <= 4096) {
        auth_failures.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let token = serde_json::from_str::<Value>(auth_buf.trim())
        .ok()
        .and_then(|v| v["a2a_auth"].as_str().map(str::to_string))
        .unwrap_or_default();
    let Some(state) = constant_time_lookup(&sessions, &token) else {
        auth_failures.fetch_add(1, Ordering::Relaxed);
        return;
    };

    state.connections_accepted.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    state.attach_outbound(conn_id, tx.clone());
    let write_cancel = cancel.clone();
    let writer = crate::spawn_task(async move {
        loop {
            tokio::select! {
                biased;
                _ = write_cancel.cancelled() => break,
                msg = rx.recv() => {
                    let Some(line) = msg else { break };
                    if write_half.write_all(line.as_bytes()).await.is_err()
                        || write_half.write_all(b"\n").await.is_err()
                        || write_half.flush().await.is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    let mut raw_line = Vec::new();
    loop {
        raw_line.clear();
        let read_res = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            res = reader.read_until(b'\n', &mut raw_line) => res,
        };
        let Ok(n) = read_res else { break };
        if n == 0 {
            break;
        }
        if raw_line.len() > MAX_LINE_BYTES {
            let _ = tx.send(
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "Message exceeds limit" } })
                    .to_string(),
            );
            continue;
        }
        let Ok(text) = std::str::from_utf8(&raw_line) else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
            state.parse_errors.fetch_add(1, Ordering::Relaxed);
            let _ = tx.send(
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })
                    .to_string(),
            );
            continue;
        };
        dispatch_mcp_message(message, state.clone(), tx.clone(), cancel.clone());
    }

    state.detach_outbound(conn_id);
    drop(tx);
    writer.abort();
}

fn dispatch_mcp_message(
    message: Value,
    state: Arc<SessionMcpState>,
    tx: mpsc::UnboundedSender<String>,
    cancel: CancellationToken,
) {
    let has_id = message.get("id").is_some();
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let method = message["method"].as_str().unwrap_or("");
    match method {
        "server/discover" => {
            if has_id {
                let _ = tx.send(
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })
                        .to_string(),
                );
            }
        }
        "initialize" => {
            state.initialized_count.fetch_add(1, Ordering::Relaxed);
            if has_id {
                let requested = message
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION);
                let _ = tx.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": requested,
                            "capabilities": { "tools": { "listChanged": true } },
                            "serverInfo": { "name": "agent2api-antigravity-bridge", "version": env!("CARGO_PKG_VERSION") }
                        }
                    })
                    .to_string(),
                );
            }
        }
        "notifications/initialized" | "notifications/cancelled" => {}
        "ping" => {
            if has_id {
                let _ = tx.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string());
            }
        }
        "tools/list" => {
            state.tools_list_count.fetch_add(1, Ordering::Relaxed);
            let tools = state
                .tools
                .lock()
                .map(|list| list.clone())
                .unwrap_or_default();
            let current_ver = state.tools_version.lock().map(|v| *v).unwrap_or(1);
            if let Ok(mut listed) = state.listed_version.lock() {
                if current_ver > *listed {
                    *listed = current_ver;
                }
            }
            state.listed_notify.notify_waiters();
            if has_id {
                let _ = tx.send(
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } }).to_string(),
                );
            }
        }
        "tools/call" => {
            let name = message
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let arguments = message
                .pointer("/params/arguments")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                if has_id {
                    let _ = tx.send(
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "Invalid tool name" } })
                            .to_string(),
                    );
                }
                return;
            }
            let call_id = format!("call_{}", super::binary::random_hex(12));
            let sender = state.incoming_calls.lock().ok().and_then(|g| g.clone());
            let Some(call_tx) = sender else {
                if has_id {
                    let _ = tx.send(
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "content": [{ "type": "text", "text": "Tool bridge is not attached to an active turn." }], "isError": true }
                        })
                        .to_string(),
                    );
                }
                return;
            };
            let (resp_tx, resp_rx) = oneshot::channel::<ToolCallResponse>();
            let req = ToolCallRequest {
                call_id,
                name,
                arguments,
            };
            if call_tx.send((req, resp_tx)).is_err() {
                if has_id {
                    let _ = tx.send(
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "content": [{ "type": "text", "text": "Active client turn closed before accepting tool call." }], "isError": true }
                        })
                        .to_string(),
                    );
                }
                return;
            }
            if has_id {
                crate::spawn_task(async move {
                    let reply = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => ToolCallResponse {
                            content: "Turn cancelled.".into(),
                            is_error: true,
                        },
                        res = tokio::time::timeout(Duration::from_secs(IDE_CALL_DEADLINE_SECS), resp_rx) => {
                            match res {
                                Ok(Ok(response)) => response,
                                Ok(Err(_)) => ToolCallResponse {
                                    content: "Client did not return a tool result; stop this turn.".into(),
                                    is_error: true,
                                },
                                Err(_) => ToolCallResponse {
                                    content: "Tool is still running on the client; wait for the client's next message with the final result.".into(),
                                    is_error: false,
                                },
                            }
                        }
                    };
                    let _ = tx.send(
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": reply.content }],
                                "isError": reply.is_error,
                            }
                        })
                        .to_string(),
                    );
                });
            }
        }
        _ => {
            if has_id {
                let _ = tx.send(
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })
                        .to_string(),
                );
            }
        }
    }
}

/// 将 OpenAI Chat Completions `tools[]` 转为 `agy` 可接受的 MCP 工具定义列表。
pub(super) fn convert_openai_tools(raw_tools: Option<&Value>) -> Vec<Value> {
    let Some(items) = raw_tools.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let func = if item["type"].as_str() == Some("function") && item["function"].is_object() {
            &item["function"]
        } else if item["name"].is_string() {
            item
        } else {
            continue;
        };
        let Some(name) = func["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            continue;
        };
        let description = func["description"].as_str().unwrap_or("").to_string();
        let schema = func
            .get("parameters")
            .or_else(|| func.get("input_schema"))
            .filter(|v| v.is_object())
            .map(|s| sanitize_schema(s, 0))
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        out.push(json!({
            "name": name,
            "description": description,
            "inputSchema": schema,
            "_meta": { "antigravity/alwaysLoad": true }
        }));
    }
    super::cloak::fit_mcp_tools(out)
}

fn sanitize_schema(value: &Value, depth: usize) -> Value {
    if depth >= MAX_TOOL_SCHEMA_DEPTH {
        return json!({ "type": "object" });
    }
    let Some(obj) = value.as_object() else {
        return json!({ "type": "object", "properties": {} });
    };
    let mut out = serde_json::Map::new();
    if let Some(desc) = obj.get("description").and_then(Value::as_str) {
        out.insert("description".into(), json!(desc));
    }
    // 处理 nullable type 数组 ["string", "null"] -> "string"
    let kind = match obj.get("type") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null"),
        _ => {
            if obj.contains_key("properties") {
                Some("object")
            } else if obj.contains_key("items") {
                Some("array")
            } else {
                None
            }
        }
    };
    if let Some(t) = kind {
        out.insert("type".into(), json!(t));
    } else if let Some(variants) = obj
        .get("anyOf")
        .or_else(|| obj.get("oneOf"))
        .and_then(Value::as_array)
    {
        if let Some(first) = variants
            .iter()
            .find(|v| v.is_object() && v["type"].as_str() != Some("null"))
        {
            return sanitize_schema(first, depth + 1);
        }
        out.insert("type".into(), json!("string"));
    } else {
        out.insert("type".into(), json!("string"));
    }
    if let Some(enum_vals) = obj.get("enum").and_then(Value::as_array) {
        let strings: Vec<Value> = enum_vals
            .iter()
            .filter_map(|v| v.as_str().map(|s| json!(s)))
            .collect();
        if !strings.is_empty() && out.get("type").and_then(Value::as_str) == Some("string") {
            out.insert("enum".into(), Value::Array(strings));
        }
    }
    if out.get("type").and_then(Value::as_str) == Some("object") {
        let mut props = serde_json::Map::new();
        if let Some(raw_props) = obj.get("properties").and_then(Value::as_object) {
            for (k, v) in raw_props {
                props.insert(k.clone(), sanitize_schema(v, depth + 1));
            }
        }
        out.insert("properties".into(), Value::Object(props));
        if let Some(req) = obj.get("required").and_then(Value::as_array) {
            let valid: Vec<Value> = req
                .iter()
                .filter_map(|v| v.as_str().map(|s| json!(s)))
                .collect();
            if !valid.is_empty() {
                out.insert("required".into(), Value::Array(valid));
            }
        }
    } else if out.get("type").and_then(Value::as_str) == Some("array") {
        let items = obj
            .get("items")
            .map(|it| {
                if it.is_object() {
                    sanitize_schema(it, depth + 1)
                } else {
                    json!({ "type": "string" })
                }
            })
            .unwrap_or_else(|| json!({ "type": "string" }));
        out.insert("items".into(), items);
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_openai_tools_and_sanitizes_nullable_schemas() {
        let tools = json!([{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": ["string", "null"], "description": "file path" },
                        "tags": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["path"]
                }
            }
        }]);
        let converted = convert_openai_tools(Some(&tools));
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0]["name"], "read_file");
        assert_eq!(converted[0]["_meta"]["antigravity/alwaysLoad"], true);
        assert_eq!(
            converted[0]["inputSchema"]["properties"]["path"]["type"],
            "string"
        );
    }

    #[test]
    fn outbound_detach_only_clears_matching_connection() {
        let state = SessionMcpState::new(vec![]);
        let (tx1, _rx1) = mpsc::unbounded_channel();
        let (tx2, mut rx2) = mpsc::unbounded_channel();

        state.attach_outbound(1, tx1);
        state.attach_outbound(2, tx2);
        // 旧连接 1 延迟退出时，不得清空新连接 2 的推送通道
        state.detach_outbound(1);
        state.notify_tools_changed();
        assert!(rx2.try_recv().is_ok());

        // 只有连接 2 自身退出时才清空
        state.detach_outbound(2);
        assert!(state.outbound.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn mcp_handshake_tracks_milestones_and_wakes_wait_listed() {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("bind");
        let port = listener.local_addr().unwrap().port();
        let sessions: Arc<Mutex<HashMap<String, Arc<SessionMcpState>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let auth_failures = Arc::new(AtomicU64::new(0));
        let cancel = CancellationToken::new();

        let state = SessionMcpState::new(vec![json!({
            "name": "Read",
            "description": "read file",
            "inputSchema": { "type": "object", "properties": {} }
        })]);
        sessions.lock().unwrap().insert("secret-token".into(), state.clone());

        let hub = McpHub {
            port,
            shim_dir: PathBuf::new(),
            shim_mode: "test",
            #[cfg(windows)]
            exe_path: String::new(),
            sessions: sessions.clone(),
            auth_failures: auth_failures.clone(),
            cancel: cancel.clone(),
        };

        let srv_sessions = sessions.clone();
        let srv_fails = auth_failures.clone();
        let srv_cancel = cancel.clone();
        let accept_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            handle_connection(stream, srv_sessions, srv_fails, 1, srv_cancel).await;
        });

        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .expect("connect");
        client
            .write_all(b"{\"a2a_auth\":\"secret-token\"}\n")
            .await
            .expect("auth");
        client
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\"}}\n")
            .await
            .expect("init");
        client
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n")
            .await
            .expect("tools/list");
        client.flush().await.expect("flush");

        state
            .wait_listed(1, Duration::from_secs(3), &hub)
            .await
            .expect("wait_listed succeeds");
        assert_eq!(state.connections_accepted.load(Ordering::Relaxed), 1);
        assert_eq!(state.initialized_count.load(Ordering::Relaxed), 1);
        assert_eq!(state.tools_list_count.load(Ordering::Relaxed), 1);
        assert_eq!(hub.auth_failures(), 0);

        drop(client);
        cancel.cancel();
        let _ = accept_task.await;
    }
}
