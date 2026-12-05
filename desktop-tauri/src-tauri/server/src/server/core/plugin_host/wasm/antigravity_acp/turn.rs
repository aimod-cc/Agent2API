//! `agy acp` 进程池与 OpenAI Chat Completions <-> ACP 流式对话桥接。
//! 支持：会话复用保前缀缓存、实时客户端 MCP 工具往返（含并行工具批次）、思考流、图片输入、取消中断与宿主停机回收。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;

use super::super::context::Context;
use super::super::super::process_guard::ProcessGuard;
use super::super::super::StreamEvent;
use super::acp_proto::{self, AcpConn, AcpEvent, AcpRpcError};
use super::binary;
use super::mcp::{
    convert_openai_tools, McpHub, SessionMcpState, ToolCallRequest, ToolCallResponse,
    ENV_MCP_PORT, ENV_MCP_TOKEN,
};
use super::profile::{self, ProxyEnv};
use super::prompt::{self, PreparedRequest};

const MAX_POOLED_PROCS: usize = 16;
const IDLE_TTL: Duration = Duration::from_secs(10 * 60);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(30);
const TOOL_LIST_TIMEOUT: Duration = Duration::from_secs(8);
const TURN_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PARALLEL_TOOL_BATCH_MS: u64 = 60;

struct LiveTurnHandles {
    event_rx: mpsc::UnboundedReceiver<AcpEvent>,
    mcp_call_rx: mpsc::UnboundedReceiver<(ToolCallRequest, oneshot::Sender<ToolCallResponse>)>,
    prompt_rx: oneshot::Receiver<Result<Value, AcpRpcError>>,
    pending_tools: HashMap<String, oneshot::Sender<ToolCallResponse>>,
}

struct PooledProc {
    account_id: String,
    proxy: ProxyEnv,
    minimal_agent: bool,
    instructions_hash: String,
    instructions_in_session: bool,
    supports_images: bool,
    session_id: String,
    current_model: String,
    current_effort: String,
    config_options: Vec<Value>,
    history_hashes: Vec<String>,
    last_used: Instant,
    mcp_token: String,
    mcp_state: Arc<SessionMcpState>,
    conn: Arc<AcpConn>,
    workspace: PathBuf,
    _guard: ProcessGuard,
    child: tokio::process::Child,
    stderr_tail: Arc<Mutex<String>>,
    live_turn: Option<LiveTurnHandles>,
}

impl PooledProc {
    fn is_alive(&self) -> bool {
        !self.conn.is_closed()
    }

    fn matches_pending_tools(&self, account_id: &str, proxy: &ProxyEnv, prep: &PreparedRequest) -> bool {
        if self.account_id != account_id || self.proxy != *proxy || !self.is_alive() {
            return false;
        }
        let Some(live) = &self.live_turn else {
            return false;
        };
        if live.pending_tools.is_empty() || prep.trailing_tool_results.is_empty() {
            return false;
        }
        prep.trailing_tool_results
            .iter()
            .any(|(id, _)| live.pending_tools.contains_key(id))
    }

    fn matches_idle_continuation(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        minimal_agent: bool,
        prep: &PreparedRequest,
    ) -> bool {
        if self.account_id != account_id
            || self.proxy != *proxy
            || self.minimal_agent != minimal_agent
            || self.instructions_hash != prep.instructions_hash
            || self.live_turn.is_some()
            || !self.is_alive()
            || self.history_hashes.is_empty()
        {
            return false;
        }
        // 新请求必须是在原有历史基础上新增最后一条 user 消息
        if prep.messages.len() != self.history_hashes.len() + 1 {
            return false;
        }
        if prep.messages.last().and_then(|m| m["role"].as_str()) != Some("user") {
            return false;
        }
        prep.message_hashes[..self.history_hashes.len()] == self.history_hashes[..]
    }

    fn shutdown(mut self, hub: &McpHub) {
        hub.unregister(&self.mcp_token);
        self.mcp_state.bind_call_channel(None);
        self.conn.set_event_sink(None);
        self._guard.kill();
        let _ = self.child.start_kill();
        let ws = self.workspace.clone();
        crate::spawn_task(async move {
            let _ = tokio::fs::remove_dir_all(&ws).await;
        });
    }
}

pub(crate) struct AgyPool {
    hub: AsyncMutex<Option<Arc<McpHub>>>,
    procs: Mutex<Vec<PooledProc>>,
    cancel: CancellationToken,
}

impl Default for AgyPool {
    fn default() -> Self {
        Self {
            hub: AsyncMutex::new(None),
            procs: Mutex::new(Vec::new()),
            cancel: CancellationToken::new(),
        }
    }
}

impl AgyPool {
    async fn ensure_hub(&self) -> Result<Arc<McpHub>, proto::WireError> {
        let mut guard = self.hub.lock().await;
        if let Some(hub) = guard.as_ref() {
            return Ok(hub.clone());
        }
        let hub = McpHub::start(self.cancel.clone()).await?;
        *guard = Some(hub.clone());
        Ok(hub)
    }

    fn reap_expired(&self, hub: &McpHub) {
        let mut removed = Vec::new();
        if let Ok(mut list) = self.procs.lock() {
            let mut i = 0;
            while i < list.len() {
                let expired = list[i].last_used.elapsed() > IDLE_TTL || !list[i].is_alive();
                if expired {
                    removed.push(list.remove(i));
                } else {
                    i += 1;
                }
            }
        }
        for proc in removed {
            proc.shutdown(hub);
        }
    }

    fn take_matching_pending(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        prep: &PreparedRequest,
    ) -> Option<PooledProc> {
        let mut list = self.procs.lock().ok()?;
        let idx = list
            .iter()
            .position(|p| p.matches_pending_tools(account_id, proxy, prep))?;
        Some(list.remove(idx))
    }

    fn take_matching_idle(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        minimal_agent: bool,
        prep: &PreparedRequest,
    ) -> Option<PooledProc> {
        let mut list = self.procs.lock().ok()?;
        let idx = list
            .iter()
            .position(|p| p.matches_idle_continuation(account_id, proxy, minimal_agent, prep))?;
        Some(list.remove(idx))
    }

    fn put_back(&self, mut proc: PooledProc, hub: &McpHub) {
        if self.cancel.is_cancelled() || !proc.is_alive() {
            proc.shutdown(hub);
            return;
        }
        proc.last_used = Instant::now();
        let mut evicted = Vec::new();
        if let Ok(mut list) = self.procs.lock() {
            while list.len() >= MAX_POOLED_PROCS {
                // 优先淘汰最久未使用的空闲进程
                let victim = list
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.live_turn.is_none())
                    .min_by_key(|(_, p)| p.last_used)
                    .map(|(idx, _)| idx)
                    .or_else(|| {
                        list.iter()
                            .enumerate()
                            .min_by_key(|(_, p)| p.last_used)
                            .map(|(idx, _)| idx)
                    });
                match victim {
                    Some(idx) => evicted.push(list.remove(idx)),
                    None => break,
                }
            }
            list.push(proc);
        } else {
            proc.shutdown(hub);
        }
        for old in evicted {
            old.shutdown(hub);
        }
    }

    pub(crate) fn evict_account(&self, account_id: &str) {
        let mut removed = Vec::new();
        if let Ok(mut list) = self.procs.lock() {
            let mut i = 0;
            while i < list.len() {
                if list[i].account_id == account_id {
                    removed.push(list.remove(i));
                } else {
                    i += 1;
                }
            }
        }
        if let Ok(guard) = self.hub.try_lock() {
            if let Some(hub) = guard.as_ref() {
                for proc in removed {
                    proc.shutdown(hub);
                }
                return;
            }
        }
        for mut proc in removed {
            proc._guard.kill();
            let _ = proc.child.start_kill();
            let _ = std::fs::remove_dir_all(&proc.workspace);
        }
    }

    pub(crate) fn shutdown(&self) {
        self.cancel.cancel();
        let drained: Vec<PooledProc> = self
            .procs
            .lock()
            .map(|mut list| std::mem::take(&mut *list))
            .unwrap_or_default();
        if let Ok(mut guard) = self.hub.try_lock() {
            if let Some(hub) = guard.take() {
                for proc in drained {
                    proc.shutdown(&hub);
                }
                hub.shutdown();
                return;
            }
        }
        for mut proc in drained {
            proc._guard.kill();
            let _ = proc.child.start_kill();
            let _ = std::fs::remove_dir_all(&proc.workspace);
        }
    }
}

pub(super) async fn forward(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let account_id = context.account()?.to_string();
    let sink = context
        .sink
        .clone()
        .ok_or_else(|| proto::WireError::with_code("当前不是流式对话调用", "forbidden"))?;
    let body = params
        .get("body")
        .filter(|v| v.is_object())
        .ok_or_else(|| proto::WireError::with_code("Antigravity 对话缺少请求体", "bad_params"))?;
    let requested_model = params["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| body["model"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if requested_model.is_empty() || requested_model.len() > 256 {
        return Err(proto::WireError::with_code(
            "Antigravity 对话缺少有效模型名",
            "local_precondition",
        ));
    }
    let requested_effort = params["effort"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let custom_agy = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let minimal_agent = params["minimalAgent"].as_bool().unwrap_or(true);

    let prep = prompt::prepare_request(body).map_err(|reason| {
        proto::WireError::with_code(reason, format!("provider_http:{}", json!({ "status": 400, "code": "local_precondition" })))
    })?;
    let mcp_tools = convert_openai_tools(body.get("tools"));

    // 从宿主账号库读取当前账号真实加密凭据，绝不信任入参 JSON。
    let record = context
        .shared
        .callbacks
        .store_get("antigravity".into(), account_id.clone())
        .await?;
    let gemini_dir = profile::account_dir(&account_id)?;
    let before_snap = profile::seed_token_file(&gemini_dir, &record["secret"], false)?;
    let proxy = profile::resolve_proxy_env(context)?;
    let agy_bin = binary::discover(custom_agy)?;

    let pool = context.shared.antigravity_acp.clone();
    let hub = pool.ensure_hub().await?;
    pool.reap_expired(&hub);

    let call_cancel = context.shared.cancel.child_token();
    let conv_ended = context
        .conversation
        .as_ref()
        .map(|c| c.ended_token());

    // 尝试匹配 1) 等待工具结果的活进程，2) 空闲可续接进程，3) 新建进程
    let (mut proc, is_tool_resume, is_idle_continuation) =
        if let Some(p) = pool.take_matching_pending(&account_id, &proxy, &prep) {
            (p, true, false)
        } else if let Some(p) = pool.take_matching_idle(&account_id, &proxy, minimal_agent, &prep) {
            (p, false, true)
        } else {
            let p = spawn_acp_proc(
                &agy_bin.path,
                &account_id,
                &gemini_dir,
                &proxy,
                minimal_agent,
                &prep,
                mcp_tools.clone(),
                &hub,
                &call_cancel,
            )
            .await?;
            (p, false, false)
        };

    // 同步模型、思考等级和客户端工具列表
    if !is_tool_resume {
        if let Err(err) = configure_proc_for_turn(
            &mut proc,
            &requested_model,
            requested_effort.as_deref(),
            mcp_tools,
        )
        .await
        {
            proc.shutdown(&hub);
            return Err(err);
        }
    }

    let (mut live, should_send_prompt) = if is_tool_resume {
        let mut live = proc.live_turn.take().ok_or_else(|| {
            proto::WireError::with_code("工具等待会话状态已失效，请重试", "antigravity_transient")
        })?;
        // 把客户端传回的 tool 结果塞进对应的 MCP oneshot 通道
        let mut delivered = 0usize;
        for (call_id, result_text) in &prep.trailing_tool_results {
            if let Some(tx) = live.pending_tools.remove(call_id) {
                let _ = tx.send(ToolCallResponse {
                    content: result_text.clone(),
                    is_error: false,
                });
                delivered += 1;
            }
        }
        // 未匹配到的残留工具调用给出明确中止说明，避免 agy 死等
        for (_, tx) in live.pending_tools.drain() {
            let _ = tx.send(ToolCallResponse {
                content: "Tool call was skipped by the client.".into(),
                is_error: true,
            });
        }
        if delivered == 0 {
            proc.shutdown(&hub);
            return Err(proto::WireError::with_code(
                "未匹配到等待中的工具调用结果，请重试",
                "antigravity_transient",
            ));
        }
        (live, false)
    } else {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        proc.conn.set_event_sink(Some(event_tx));
        let (mcp_call_tx, mcp_call_rx) = mpsc::unbounded_channel();
        proc.mcp_state.bind_call_channel(Some(mcp_call_tx));

        let prompt_parts = if is_idle_continuation {
            prompt::build_delta_user_prompt(
                prep.messages.last().expect("non-empty"),
                proc.supports_images,
            )
        } else {
            prompt::build_replay_prompt(&prep, !proc.instructions_in_session, proc.supports_images)
        }
        .map_err(|reason| {
            proto::WireError::with_code(
                reason,
                format!("provider_http:{}", json!({ "status": 400, "code": "local_precondition" })),
            )
        })?;

        let conn_clone = proc.conn.clone();
        let sid = proc.session_id.clone();
        let (prompt_tx, prompt_rx) = oneshot::channel();
        crate::spawn_task(async move {
            let res = conn_clone
                .request(
                    "session/prompt",
                    json!({ "sessionId": sid, "prompt": prompt_parts }),
                    None,
                )
                .await;
            let _ = prompt_tx.send(res);
        });
        (
            LiveTurnHandles {
                event_rx,
                mcp_call_rx,
                prompt_rx,
                pending_tools: HashMap::new(),
            },
            true,
        )
    };
    let _ = should_send_prompt;

    // 驱动本次 HTTP 响应流：直到 1) 收到工具调用批次，2) session/prompt 结束，3) 出错或取消
    let chat_id = format!("chatcmpl-agy-{}", binary::random_hex(12));
    let created = crate::server::logging::now_ms() / 1000;
    let mut head_sent = false;
    let mut saw_output = false;
    let mut assistant_text = String::new();
    let mut collected_tools: Vec<(ToolCallRequest, oneshot::Sender<ToolCallResponse>)> = Vec::new();
    let mut tool_batch_deadline: Option<tokio::time::Instant> = None;
    let mut idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;

    let outcome = loop {
        let sleep_until = match tool_batch_deadline {
            Some(batch_dl) => batch_dl.min(idle_deadline),
            None => idle_deadline,
        };
        tokio::select! {
            biased;
            _ = sink.cancel.cancelled() => {
                proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                break Err(proto::WireError::with_code("Antigravity 对话已取消", "aborted"));
            }
            _ = call_cancel.cancelled() => {
                proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                break Err(proto::WireError::with_code("Antigravity 插件关闭中，对话已中断", "aborted"));
            }
            _ = async {
                match &conv_ended {
                    Some(tok) => tok.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                break Err(proto::WireError::with_code("下游连接已断开", "aborted"));
            }
            call = live.mcp_call_rx.recv() => {
                if let Some((req, resp_tx)) = call {
                    idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                    saw_output = true;
                    collected_tools.push((req, resp_tx));
                    if tool_batch_deadline.is_none() {
                        tool_batch_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(PARALLEL_TOOL_BATCH_MS));
                    }
                }
            }
            event = live.event_rx.recv() => {
                match event {
                    Some(AcpEvent::Text(chunk)) => {
                        idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                        saw_output = true;
                        assistant_text.push_str(&chunk);
                        if !head_sent {
                            send_sse_head(context, &sink)?;
                            head_sent = true;
                        }
                        let payload = json!({
                            "id": chat_id, "object": "chat.completion.chunk", "created": created,
                            "model": requested_model,
                            "choices": [{ "index": 0, "delta": { "role": "assistant", "content": chunk }, "finish_reason": null }]
                        });
                        send_sse_json(&sink, &payload).await?;
                    }
                    Some(AcpEvent::Thought(chunk)) => {
                        idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                        saw_output = true;
                        if !head_sent {
                            send_sse_head(context, &sink)?;
                            head_sent = true;
                        }
                        let payload = json!({
                            "id": chat_id, "object": "chat.completion.chunk", "created": created,
                            "model": requested_model,
                            "choices": [{ "index": 0, "delta": { "role": "assistant", "reasoning_content": chunk }, "finish_reason": null }]
                        });
                        send_sse_json(&sink, &payload).await?;
                    }
                    Some(AcpEvent::ConfigOptions(opts)) => {
                        proc.config_options = opts;
                    }
                    Some(AcpEvent::UsageUpdate { .. }) => {}
                    Some(AcpEvent::Closed(reason)) => {
                        let detail = format!("{} {}", reason, proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default());
                        break Err(acp_proto::classify_agy_error(&detail));
                    }
                    None => {
                        let detail = proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default();
                        break Err(acp_proto::classify_agy_error(&detail));
                    }
                }
            }
            res = &mut live.prompt_rx => {
                match res {
                    Ok(Ok(val)) => break Ok(TurnFinish::PromptDone(val)),
                    Ok(Err(rpc_err)) => {
                        let detail = format!("{} {}", rpc_err.message, proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default());
                        break Err(acp_proto::classify_agy_error(&detail));
                    }
                    Err(_) => {
                        let detail = proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default();
                        break Err(acp_proto::classify_agy_error(&detail));
                    }
                }
            }
            _ = tokio::time::sleep_until(sleep_until) => {
                if !collected_tools.is_empty() {
                    break Ok(TurnFinish::ToolsWaiting);
                }
                proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                break Err(acp_proto::classify_agy_error("timeout reading agy ACP output"));
            }
        }
    };

    match outcome {
        Ok(TurnFinish::ToolsWaiting) => {
            if !head_sent {
                send_sse_head(context, &sink)?;
                head_sent = true;
            }
            let mut assistant_tool_calls = Vec::new();
            for (idx, (req, resp_tx)) in collected_tools.into_iter().enumerate() {
                let args_str = serde_json::to_string(&req.arguments).unwrap_or_else(|_| "{}".into());
                let delta = json!({
                    "id": chat_id, "object": "chat.completion.chunk", "created": created,
                    "model": requested_model,
                    "choices": [{
                        "index": 0,
                        "delta": {
                            "role": "assistant",
                            "tool_calls": [{
                                "index": idx,
                                "id": req.call_id,
                                "type": "function",
                                "function": { "name": req.name, "arguments": args_str }
                            }]
                        },
                        "finish_reason": null
                    }]
                });
                send_sse_json(&sink, &delta).await?;
                assistant_tool_calls.push(json!({
                    "id": req.call_id,
                    "type": "function",
                    "function": { "name": req.name, "arguments": args_str }
                }));
                live.pending_tools.insert(req.call_id, resp_tx);
            }
            let stop_chunk = json!({
                "id": chat_id, "object": "chat.completion.chunk", "created": created,
                "model": requested_model,
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
            });
            send_sse_json(&sink, &stop_chunk).await?;
            send_sse_bytes(&sink, b"data: [DONE]\n\n").await?;

            // 更新历史哈希并把带着活工具等待的进程放回池里
            let mut next_hashes = prep.message_hashes;
            let synthetic_assistant = json!({
                "role": "assistant",
                "content": assistant_text,
                "tool_calls": assistant_tool_calls,
            });
            next_hashes.push(prompt::hash_message(&synthetic_assistant));
            proc.history_hashes = next_hashes;
            proc.live_turn = Some(live);
            pool.put_back(proc, &hub);
        }
        Ok(TurnFinish::PromptDone(result)) => {
            let stop_reason = result["stopReason"].as_str().unwrap_or("end_turn");
            if stop_reason == "refusal" && !saw_output {
                proc.shutdown(&hub);
                return Err(acp_proto::classify_agy_error("refusal"));
            }
            if !head_sent {
                send_sse_head(context, &sink)?;
                head_sent = true;
            }
            let finish = match stop_reason {
                "max_tokens" => "length",
                _ => "stop",
            };
            let usage = extract_acp_usage(&result["usage"]);
            let mut final_chunk = json!({
                "id": chat_id, "object": "chat.completion.chunk", "created": created,
                "model": requested_model,
                "choices": [{ "index": 0, "delta": {}, "finish_reason": finish }]
            });
            if let Some(usage_obj) = usage {
                final_chunk["usage"] = usage_obj;
            }
            send_sse_json(&sink, &final_chunk).await?;
            send_sse_bytes(&sink, b"data: [DONE]\n\n").await?;

            // 记录本轮完成后的历史哈希，放回空闲池供下一轮续接
            let mut next_hashes = prep.message_hashes;
            next_hashes.push(prompt::hash_message(&json!({
                "role": "assistant",
                "content": assistant_text,
            })));
            proc.history_hashes = next_hashes;
            proc.live_turn = None;
            proc.conn.set_event_sink(None);
            proc.mcp_state.bind_call_channel(None);
            pool.put_back(proc, &hub);
        }
        Err(error) => {
            proc.shutdown(&hub);
            if head_sent {
                let err_chunk = json!({
                    "error": {
                        "message": error.message,
                        "code": error.code,
                        "type": "upstream_error"
                    }
                });
                let _ = send_sse_json(&sink, &err_chunk).await;
            }
            return Err(error);
        }
    }

    let _ = head_sent;
    let refreshed_patch = profile::read_token_file(&gemini_dir)
        .ok()
        .flatten()
        .filter(|after| profile::token_advanced(&before_snap, after))
        .map(|after| after.to_patch());
    Ok(json!({ "refreshedToken": refreshed_patch }))
}

enum TurnFinish {
    ToolsWaiting,
    PromptDone(Value),
}

async fn spawn_acp_proc(
    agy_path: &Path,
    account_id: &str,
    gemini_dir: &Path,
    proxy: &ProxyEnv,
    minimal_agent: bool,
    prep: &PreparedRequest,
    mcp_tools: Vec<Value>,
    hub: &Arc<McpHub>,
    cancel: &CancellationToken,
) -> Result<PooledProc, proto::WireError> {
    let ws_root = profile::runtime_root().join("workspaces");
    profile::ensure_private_dir(&ws_root)?;
    let workspace = ws_root.join(format!("ws-{}", binary::random_hex(12)));
    acp_proto::write_agent_workspace(&workspace, minimal_agent)?;

    let mcp_token = binary::random_hex(24);
    let mcp_state = SessionMcpState::new(mcp_tools);
    hub.register(mcp_token.clone(), mcp_state.clone());

    let log_file = workspace.join("agy-acp.log");
    let mut cmd = tokio::process::Command::new(agy_path);
    cmd.current_dir(&workspace)
        .arg("acp")
        .arg("--agent")
        .arg(acp_proto::AGENT_NAME)
        .arg("--log-file")
        .arg(&log_file)
        .arg("--ide-mcp-port")
        .arg(hub.port().to_string())
        .arg(format!("--gemini_dir={}", gemini_dir.display()))
        .kill_on_drop(true)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    profile::apply_child_env(&mut cmd, proxy);
    let path_sep = if cfg!(windows) { ";" } else { ":" };
    let old_path = std::env::var("PATH").unwrap_or_default();
    cmd.env("PATH", format!("{}{path_sep}{old_path}", hub.shim_dir().display()))
        .env(ENV_MCP_PORT, hub.port().to_string())
        .env(ENV_MCP_TOKEN, &mcp_token);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        if !pathext.split(';').any(|ext| ext.eq_ignore_ascii_case(".CMD")) {
            cmd.env("PATHEXT", format!("{pathext};.CMD"));
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => {
            hub.unregister(&mcp_token);
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(proto::WireError::with_code(
                "启动官方 Antigravity CLI (agy acp) 失败",
                "antigravity_cli_missing",
            ));
        }
    };
    let guard = match ProcessGuard::new(&child) {
        Ok(g) => g,
        Err(reason) => {
            let _ = child.start_kill();
            hub.unregister(&mcp_token);
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(proto::WireError::with_code(reason, "internal"));
        }
    };
    let stdin = child.stdin.take().ok_or_else(|| {
        guard.kill();
        hub.unregister(&mcp_token);
        proto::WireError::with_code("无法打开 agy 标准输入管道", "internal")
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        guard.kill();
        hub.unregister(&mcp_token);
        proto::WireError::with_code("无法打开 agy 标准输出管道", "internal")
    })?;
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        crate::spawn_task(async move {
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        if let Ok(mut guard) = tail.lock() {
                            guard.push_str(&text);
                            if guard.len() > 16 * 1024 {
                                let keep = guard.len() - 16 * 1024;
                                guard.drain(..keep);
                            }
                        }
                    }
                }
            }
        });
    }

    let conn = AcpConn::spawn(stdin, stdout, mcp_state.clone());

    let handshake = async {
        let init = conn
            .request(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientInfo": { "name": "agent2api", "version": env!("CARGO_PKG_VERSION") },
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false
                    }
                }),
                Some(STARTUP_TIMEOUT),
            )
            .await
            .map_err(|e| acp_proto::classify_agy_error(&e.message))?;

        let caps = &init["agentCapabilities"];
        let supports_images = caps.pointer("/promptCapabilities/image").and_then(Value::as_bool)
            .or_else(|| caps.pointer("/prompt_capabilities/image").and_then(Value::as_bool))
            .unwrap_or(false);
        let supports_sys_append = caps
            .pointer("/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let instructions_in_session = supports_sys_append && !prep.instructions.trim().is_empty();

        let mut new_params = json!({
            "cwd": workspace.to_string_lossy(),
            "mcpServers": [],
        });
        if instructions_in_session {
            new_params["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": { "append": prep.instructions }
                }
            });
        }
        let session = conn
            .request("session/new", new_params, Some(STARTUP_TIMEOUT))
            .await
            .map_err(|e| acp_proto::classify_agy_error(&e.message))?;
        let session_id = session["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| proto::WireError::with_code("agy session/new 未返回会话编号", "antigravity_upstream"))?
            .to_string();
        let current_model = session
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let config_options = session["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok::<_, proto::WireError>((
            session_id,
            current_model,
            config_options,
            supports_images,
            instructions_in_session,
        ))
    };

    let (session_id, current_model, config_options, supports_images, instructions_in_session) =
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                guard.kill();
                let _ = child.start_kill();
                hub.unregister(&mcp_token);
                let _ = std::fs::remove_dir_all(&workspace);
                return Err(proto::WireError::with_code("Antigravity 会话初始化已取消", "aborted"));
            }
            res = handshake => match res {
                Ok(v) => v,
                Err(err) => {
                    guard.kill();
                    let _ = child.start_kill();
                    hub.unregister(&mcp_token);
                    let _ = std::fs::remove_dir_all(&workspace);
                    return Err(err);
                }
            }
        };

    Ok(PooledProc {
        account_id: account_id.to_string(),
        proxy: proxy.clone(),
        minimal_agent,
        instructions_hash: prep.instructions_hash.clone(),
        instructions_in_session,
        supports_images,
        session_id,
        current_model,
        current_effort: String::new(),
        config_options,
        history_hashes: Vec::new(),
        last_used: Instant::now(),
        mcp_token,
        mcp_state,
        conn,
        workspace,
        _guard: guard,
        child,
        stderr_tail,
        live_turn: None,
    })
}

async fn configure_proc_for_turn(
    proc: &mut PooledProc,
    requested_model: &str,
    requested_effort: Option<&str>,
    mcp_tools: Vec<Value>,
) -> Result<(), proto::WireError> {
    let (model_pick, thought_pick) = acp_proto::resolve_config_selection(
        &proc.config_options,
        requested_model,
        requested_effort,
    );
    let mut model_applied = false;
    if let Some((config_id, value)) = model_pick {
        let already = proc.config_options.iter().any(|opt| {
            opt["id"].as_str() == Some(config_id.as_str())
                && opt["currentValue"].as_str() == Some(value.as_str())
        });
        if !already {
            let reply = proc
                .conn
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": proc.session_id, "configId": config_id, "value": value }),
                    Some(CONFIG_TIMEOUT),
                )
                .await;
            match reply {
                Ok(res) => {
                    if let Some(opts) = res["configOptions"].as_array() {
                        proc.config_options = opts.clone();
                    }
                    proc.current_model = value;
                    model_applied = true;
                }
                Err(err) if err.code == -32601 => {}
                Err(err) => return Err(acp_proto::classify_agy_error(&err.message)),
            }
        } else {
            proc.current_model = value;
            model_applied = true;
        }
    }

    // 模型切换后重新解析一次 thought_level 选项
    let (_, refreshed_thought) = acp_proto::resolve_config_selection(
        &proc.config_options,
        requested_model,
        requested_effort,
    );
    if let Some((config_id, value)) = refreshed_thought.or(thought_pick) {
        let already = proc.config_options.iter().any(|opt| {
            opt["id"].as_str() == Some(config_id.as_str())
                && opt["currentValue"].as_str() == Some(value.as_str())
        });
        if !already {
            if let Ok(res) = proc
                .conn
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": proc.session_id, "configId": config_id, "value": value }),
                    Some(CONFIG_TIMEOUT),
                )
                .await
            {
                if let Some(opts) = res["configOptions"].as_array() {
                    proc.config_options = opts.clone();
                }
                proc.current_effort = value;
            }
        } else {
            proc.current_effort = value;
        }
    }

    if !model_applied && !proc.current_model.eq_ignore_ascii_case(requested_model) {
        proc.conn
            .request(
                "session/set_model",
                json!({ "sessionId": proc.session_id, "modelId": requested_model }),
                Some(CONFIG_TIMEOUT),
            )
            .await
            .map_err(|err| acp_proto::classify_agy_error(&err.message))?;
        proc.current_model = requested_model.to_string();
    }

    let has_tools = !mcp_tools.is_empty();
    let (target_ver, needs_wait) = proc.mcp_state.set_tools(mcp_tools);
    if has_tools && needs_wait {
        proc.mcp_state.wait_listed(target_ver, TOOL_LIST_TIMEOUT).await?;
    }
    Ok(())
}

fn send_sse_head(
    context: &mut Context,
    sink: &super::super::context::Sink,
) -> Result<(), proto::WireError> {
    if context.head_sent {
        return Ok(());
    }
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("content-type".to_string(), "text/event-stream".to_string());
    sink.events
        .send(StreamEvent::Head(proto::StreamHead {
            status: 200,
            headers,
            upstream: proto::UpstreamKind::Chat,
        }))
        .map_err(|_| proto::WireError::with_code("下游请求已结束", "aborted"))?;
    context.note_upstream_protocol("acp", true);
    context.confirm_stream_started();
    context.head_sent = true;
    Ok(())
}

async fn send_sse_json(
    sink: &super::super::context::Sink,
    value: &Value,
) -> Result<(), proto::WireError> {
    let line = format!("data: {value}\n\n");
    send_sse_bytes(sink, line.as_bytes()).await
}

async fn send_sse_bytes(
    sink: &super::super::context::Sink,
    bytes: &[u8],
) -> Result<(), proto::WireError> {
    for chunk in bytes.chunks(64 * 1024) {
        let credit = sink
            .credit
            .clone()
            .acquire_many_owned((chunk.len() + proto::FRAME_OVERHEAD_BYTES) as u32)
            .await
            .map_err(|_| proto::WireError::with_code("下游流已关闭", "aborted"))?;
        sink.events
            .send(StreamEvent::Chunk(chunk.to_vec()))
            .map_err(|_| proto::WireError::with_code("下游请求已结束", "aborted"))?;
        credit.forget();
    }
    Ok(())
}

fn extract_acp_usage(usage: &Value) -> Option<Value> {
    let obj = usage.as_object()?;
    let input = obj
        .get("inputTokens")
        .or_else(|| obj.get("input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let cached = obj
        .get("cachedReadTokens")
        .or_else(|| obj.get("cached_read_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output = obj
        .get("outputTokens")
        .or_else(|| obj.get("output_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let thought = obj
        .get("thoughtTokens")
        .or_else(|| obj.get("thought_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let prompt_tokens = input.saturating_add(cached);
    let completion_tokens = output.max(thought);
    if prompt_tokens == 0 && completion_tokens == 0 {
        return None;
    }
    let mut out = json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": prompt_tokens.saturating_add(completion_tokens),
    });
    if cached > 0 {
        out["prompt_tokens_details"] = json!({ "cached_tokens": cached });
    }
    if thought > 0 {
        out["completion_tokens_details"] = json!({ "reasoning_tokens": thought });
    }
    Some(out)
}
