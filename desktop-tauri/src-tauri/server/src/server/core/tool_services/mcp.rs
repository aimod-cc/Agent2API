//! MCP 端点的 JSON-RPC 骨架（Streamable HTTP，单端点 POST，dual-era）。
//!
//! 两个服务（网络搜索 / 视觉分析）共用同一套分发：initialize 走 legacy 握手，
//! `server/discover` 与直接调用走 modern（无握手、无会话）。端点本身无状态，
//! 两代语义可以共存而不需要维护会话。
//!
//! 协议细节与 OmniProxy 的 `mcpProtocol` 一致：
//!   · 通知（`notifications/*` 或没有 id）不产生响应；
//!   · 批量数组（2025-03-26）与单条消息都接；
//!   · 参数不合法 → JSON-RPC `INVALID_PARAMS`；业务失败 → `isError` 结果，
//!     让模型有机会自我纠正。

use serde_json::{json, Value};

use super::search::{batch_items, extract_limit};
use crate::server::logging;

pub const MCP_MODERN_VERSION: &str = "2026-07-28";
pub const MCP_LEGACY_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub const MCP_LIST_TTL_MS: u64 = 3_600_000;

/// 一个批量请求（JSON-RPC 数组）最多带几条消息。
///
/// 每条 `tools/call` 自身还能带 10 条查询或网址，不设上限时一个请求就能放大成
/// 成千上万次付费上游调用；8 条足够真实的批量用法。
pub const MAX_BATCH_REQUESTS: usize = 8;

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum McpServerKind {
    WebSearch,
    Vision,
    ImageGeneration,
}

pub struct McpRequestContext {
    /// 对外网关基址，仅用于生成图片下载链接
    pub base_url: String,
    pub store: crate::server::core::account_store::AccountStore,
    pub scope: Option<crate::server::core::key_scope::KeyScope>,
    pub key_source: Option<std::sync::Arc<crate::server::config::model_key_source::Source>>,
    pub state: crate::server::ServerState,
    pub source: crate::server::request_stats::RequestSource,
    pub owner: String,
}

pub struct McpSpec {
    pub server_info: Value,
    pub instructions: &'static str,
    pub tools: Vec<Value>,
}

pub fn web_search_spec() -> McpSpec {
    McpSpec {
        server_info: json!({
            "name": super::WEB_SEARCH_PACKAGE,
            "title": "Web Search",
            "version": super::WEB_SEARCH_VERSION,
        }),
        instructions: "Batched web search and page fetching. Upstream providers are chosen by the Agent2API administrator; callers only pass queries or urls.",
        tools: vec![
            json!({
                "name": "web_search",
                "title": "Batched web search",
                "description": "Search 1-10 queries in parallel using the providers selected by the administrator, then merge duplicate sources across queries.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "queries": {
                            "type": "array",
                            "description": "Queries to search, each executed in parallel (1-10).",
                            "items": { "type": "string", "minLength": 1 },
                            "minItems": 1,
                            "maxItems": 10
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Optional max results per query per provider (1-100); automatically clamped to each provider's supported limit.",
                            "minimum": 1,
                            "maximum": 100
                        }
                    },
                    "required": ["queries"],
                    "additionalProperties": false
                }
            }),
            json!({
                "name": "web_fetch",
                "title": "Batched page fetching",
                "description": "Fetch and extract the readable content of 1-10 public http/https URLs using the single provider selected by the administrator.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "urls": {
                            "type": "array",
                            "description": "Page URLs to fetch and extract (1-10).",
                            "items": { "type": "string", "minLength": 1 },
                            "minItems": 1,
                            "maxItems": 10
                        }
                    },
                    "required": ["urls"],
                    "additionalProperties": false
                }
            }),
        ],
    }
}

pub fn vision_spec() -> McpSpec {
    McpSpec {
        server_info: json!({
            "name": super::VISION_PACKAGE,
            "title": "Vision Analysis",
            "version": super::VISION_VERSION,
        }),
        instructions: "Analyze images with a vision model selected by the Agent2API administrator. Pass image URLs or data URIs together with a prompt; the model reply is returned as text.",
        tools: vec![json!({
            "name": "image_analyze",
            "title": "Image analysis",
            "description": "Analyze 1-10 images with the vision model selected by the administrator. Each image is an http(s) URL or an image data URI; the prompt describes what to look for.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "images": {
                        "type": "array",
                        "description": "Images to analyze (1-10), each an http(s) URL or an image data URI.",
                        "items": { "type": "string", "minLength": 1 },
                        "minItems": 1,
                        "maxItems": 10
                    },
                    "prompt": {
                        "type": "string",
                        "description": "What to look for in the images; the model reply is returned as text.",
                        "minLength": 1
                    }
                },
                "required": ["images", "prompt"],
                "additionalProperties": false
            }
        })],
    }
}

pub fn spec(kind: McpServerKind) -> McpSpec {
    match kind {
        McpServerKind::WebSearch => web_search_spec(),
        McpServerKind::Vision => vision_spec(),
        McpServerKind::ImageGeneration => super::image_mcp::spec(false),
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

fn tool_result(payload: Value) -> Value {
    json!({
        "resultType": "complete",
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&payload).unwrap_or_default() }],
        "structuredContent": payload,
    })
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "resultType": "complete",
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true,
    })
}

fn negotiate_version(requested: Option<&str>) -> String {
    if let Some(value) = requested {
        if value == MCP_MODERN_VERSION || MCP_LEGACY_VERSIONS.contains(&value) {
            return value.to_string();
        }
    }
    MCP_LEGACY_VERSIONS[0].to_string()
}

async fn call_tool(
    kind: McpServerKind,
    name: &str,
    args: &Value,
    ctx: &McpRequestContext,
) -> Result<Value, ToolCallError> {
    match kind {
        McpServerKind::ImageGeneration => Ok(super::image_mcp::call(name, args, ctx).await),
        McpServerKind::WebSearch => {
            let operation = if name == "web_search" {
                "search"
            } else if name == "web_fetch" {
                "fetch"
            } else {
                return Err(ToolCallError::InvalidParams(format!("Unknown tool: {name}")));
            };
            let field = if operation == "search" { "queries" } else { "urls" };
            let items = batch_items(args.get(field), field)
                .map_err(|error| ToolCallError::InvalidParams(error.message))?;
            let limit = if operation == "search" {
                extract_limit(args).map_err(|error| ToolCallError::InvalidParams(error.message))?
            } else {
                None
            };
            let started = logging::now_ms();
            let outcome = if operation == "search" {
                super::run_search(&ctx.store, ctx.scope.as_ref(), items.clone(), limit)
                    .await
                    .map(|run| (run.payload, run.successful))
            } else {
                super::run_fetch(&ctx.store, ctx.scope.as_ref(), items.clone())
                    .await
                    .map(|run| (run.payload, run.successful))
            };
            let duration = logging::now_ms() - started;
            match outcome {
                Ok((payload, successful)) => {
                    logging::log(
                        "[Tools]",
                        &format!("MCP web-search {operation}: {} 条输入 / {successful} 条成功 / {duration}ms", items.len()),
                    );
                    if successful == 0 {
                        let mut result = tool_error(format!("All {operation} items failed"));
                        result["structuredContent"] = payload;
                        return Ok(result);
                    }
                    Ok(tool_result(payload))
                }
                Err(error) => {
                    logging::log(
                        "[Tools]",
                        &format!("MCP web-search {operation} 失败：{}", error.message),
                    );
                    Ok(tool_error(error.message))
                }
            }
        }
        McpServerKind::Vision => {
            if name != "image_analyze" {
                return Err(ToolCallError::InvalidParams(format!("Unknown tool: {name}")));
            }
            let (images, prompt) = super::vision::parse_vision_args(args)
                .map_err(ToolCallError::InvalidParams)?;
            match super::run_vision(&ctx.state, images, prompt).await {
                Ok(payload) => Ok(tool_result(payload)),
                Err(error) => Ok(tool_error(error)),
            }
        }
    }
}

enum ToolCallError {
    InvalidParams(String),
}

/// 处理单条 JSON-RPC 请求；通知类消息返回 None
async fn dispatch_one(
    message: &Value,
    kind: McpServerKind,
    ctx: &McpRequestContext,
) -> Option<Value> {
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(rpc_error(Value::Null, INVALID_REQUEST, "Invalid JSON-RPC 2.0 request"));
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Some(rpc_error(Value::Null, INVALID_REQUEST, "Invalid JSON-RPC 2.0 request"));
    };
    if method.starts_with("notifications/") {
        return None;
    }
    if kind == McpServerKind::ImageGeneration && message.get("id").is_some()
        && !matches!(message.get("id"), Some(Value::String(_) | Value::Number(_))) {
        return Some(rpc_error(Value::Null, INVALID_REQUEST, "A string or number request ID is required"));
    }
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    if id.is_null() {
        return None;
    }
    let spec = if kind == McpServerKind::ImageGeneration {
        let store = ctx.store.clone();
        let scope = ctx.scope.clone();
        let editing = crate::server::core::blocking::run(move || super::image_config::editing_available(&store, scope.as_ref()))
            .await.unwrap_or(false);
        super::image_mcp::spec(editing)
    } else { spec(kind) };
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            Some(rpc_result(id, json!({
                "protocolVersion": negotiate_version(requested),
                "capabilities": { "tools": {} },
                "serverInfo": spec.server_info,
                "instructions": spec.instructions,
            })))
        }
        "server/discover" => Some(rpc_result(id, json!({
            "resultType": "complete",
            "ttlMs": if kind == McpServerKind::ImageGeneration { 0 } else { MCP_LIST_TTL_MS },
            "cacheScope": if kind == McpServerKind::ImageGeneration { "private" } else { "public" },
            "supportedVersions": [MCP_MODERN_VERSION, MCP_LEGACY_VERSIONS[0], MCP_LEGACY_VERSIONS[1], MCP_LEGACY_VERSIONS[2], MCP_LEGACY_VERSIONS[3]],
            "capabilities": { "tools": {} },
            "_meta": { "io.modelcontextprotocol/serverInfo": spec.server_info },
            "instructions": spec.instructions,
        }))),
        "ping" => Some(rpc_result(id, json!({}))),
        "tools/list" => Some(rpc_result(id, json!({
            "resultType": "complete",
            "ttlMs": if kind == McpServerKind::ImageGeneration { 0 } else { MCP_LIST_TTL_MS },
            "cacheScope": if kind == McpServerKind::ImageGeneration { "private" } else { "public" },
            "tools": spec.tools,
        }))),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if !spec.tools.iter().any(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
                && !(kind == McpServerKind::ImageGeneration && name == "edit_images") {
                return Some(rpc_error(id, INVALID_PARAMS, format!("Unknown tool: {name}")));
            }
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_tool(kind, name, &args, ctx).await {
                Ok(result) => Some(rpc_result(id, result)),
                Err(ToolCallError::InvalidParams(message)) => Some(rpc_error(id, INVALID_PARAMS, message)),
            }
        }
        _ => Some(rpc_error(id, METHOD_NOT_FOUND, format!("Method not found: {method}"))),
    }
}

/// 处理一个请求体（单条或批量），返回响应体；纯通知返回 None
pub async fn dispatch(
    body: &Value,
    kind: McpServerKind,
    ctx: &McpRequestContext,
) -> Option<Value> {
    if body.is_null() || (!body.is_object() && !body.is_array()) {
        return Some(rpc_error(Value::Null, PARSE_ERROR, "Request body must be a JSON-RPC 2.0 message"));
    }
    let messages: Vec<&Value> = match body {
        // 整批按一条无效请求回（JSON-RPC 2.0：批量本身不合法时只回一个错误对象），一条都不执行
        Value::Array(items) if items.len() > MAX_BATCH_REQUESTS => {
            return Some(rpc_error(
                Value::Null,
                INVALID_REQUEST,
                format!("A batch must contain at most {MAX_BATCH_REQUESTS} requests"),
            ));
        }
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut responses = Vec::new();
    for message in messages {
        if let Some(response) = dispatch_one(message, kind, ctx).await {
            responses.push(response);
        }
    }
    if responses.is_empty() {
        return None;
    }
    if body.is_array() {
        Some(Value::Array(responses))
    } else {
        Some(responses.remove(0))
    }
}

#[cfg(test)]
mod body_limit_tests {
    //! MCP 批量条数上限的回归用例。
    //!
    //! 用 `ping` 探批量：它不碰上下文里的存储、配置与网络，响应只取决于分发本身，
    //! 所以整组用例不需要任何上游。

    use super::*;
    use crate::server::{
        config,
        core::{
            account_store::AccountStore,
            auth::AuthService,
            auto_checkin::AutoCheckin,
            billing::BillingService,
            login::LoginService,
            update::UpdateManager,
            upstream::UpstreamService,
        },
        db::Db,
        request_stats::{RequestSource, RequestStats, Retention},
        ServerState,
    };
    use std::sync::{atomic::AtomicBool, Arc};

    /// `ping` 用不到上下文里的任何东西，但 `McpRequestContext` 按值带着整份
    /// `ServerState`，只能照 `keys_api` / `native_gateway_tests` 的写法搭一份最小的。
    fn context() -> (McpRequestContext, tempfile::TempDir) {
        let directory = tempfile::tempdir().expect("创建临时目录失败");
        let db = Db::open(&directory.path().join("agent2api.db")).expect("打开库失败");
        config::init(Some(db.clone()));
        let store = AccountStore::with_db(Some(db.clone()));
        let auth = AuthService::new(store.clone());
        let billing = BillingService::new(auth.clone());
        let state = ServerState {
            port: 0,
            panel_port: None,
            host: "127.0.0.1".parse().unwrap(),
            local_panel: false,
            config_dir: directory.path().to_path_buf(),
            ui_dir: None,
            ui_assets: None,
            login: LoginService::new(store.clone()),
            upstream: UpstreamService::new(store.clone(), auth.clone()),
            auto_checkin: AutoCheckin::new(store.clone(), billing.clone()),
            update: UpdateManager::new(directory.path().join("updates")),
            store,
            auth,
            billing,
            request_stats: Arc::new(RequestStats::with_db(Some(db.clone()), Retention::default)),
            advertisements: crate::server::core::advertisements::AdvertisementCache::new(Some(db.clone())),
            docs: crate::server::core::docs::DocsCache::new(Some(db.clone())),
            panel_events_stop: tokio_util::sync::CancellationToken::new(),
            drain_cutoff: tokio_util::sync::CancellationToken::new(),
            db: Some(db),
            upgrade_pending: Arc::new(AtomicBool::new(false)),
            startup_maintenance: Arc::new(AtomicBool::new(false)),
        };
        let context = McpRequestContext {
            base_url: String::new(),
            store: state.store().clone(),
            scope: None,
            key_source: None,
            state,
            source: RequestSource::default(),
            owner: String::new(),
        };
        (context, directory)
    }

    fn ping_batch(count: usize) -> Value {
        Value::Array(
            (1..=count)
                .map(|id| json!({ "jsonrpc": "2.0", "id": id, "method": "ping" }))
                .collect(),
        )
    }

    /// 批量超过上限：整批按一条无效请求回，一条都不执行。
    #[test]
    fn body_limits_mcp_rejects_batch_over_cap() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_mcp_rejects_batch_over_cap"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (context, _directory) = context();
                    let response = dispatch(
                        &ping_batch(MAX_BATCH_REQUESTS + 1),
                        McpServerKind::WebSearch,
                        &context,
                    )
                    .await
                    .expect("超限的批量应返回整包的错误响应");
                    assert!(
                        response.is_object(),
                        "超限的批量应回单个错误对象，而不是逐条响应的数组：{response}"
                    );
                    assert_eq!(response["error"]["code"], json!(INVALID_REQUEST));
                });
            },
        );
    }

    /// 批量正好等于上限：逐条照常响应。
    #[test]
    fn body_limits_mcp_serves_batch_at_cap() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_mcp_serves_batch_at_cap"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (context, _directory) = context();
                    let response = dispatch(
                        &ping_batch(MAX_BATCH_REQUESTS),
                        McpServerKind::WebSearch,
                        &context,
                    )
                    .await
                    .expect("批量应返回响应数组");
                    let responses = response.as_array().expect("批量响应应是数组");
                    assert_eq!(responses.len(), MAX_BATCH_REQUESTS);
                    assert!(
                        responses.iter().all(|item| item.get("result").is_some()),
                        "上限以内的批量应逐条响应：{response}"
                    );
                });
            },
        );
    }
}
