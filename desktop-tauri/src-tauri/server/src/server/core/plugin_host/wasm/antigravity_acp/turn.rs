//! OpenAI Chat Completions <-> 官方 `agy acp` 流式对话桥接。
//! 集成：调试模式原始报文记录、默认角色权限隔离、防 429 改写与斜杠转义、超 112 KiB 分段重放、
//! 正文内嵌报错过滤与日志实时止损、长驻进程 401 自动重建重试、纯思考空回复自动追问与单步真实用量。

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::super::context::Context;
use super::super::super::StreamEvent;
use super::acp_proto::{self, AcpEvent, AcpRpcError};
use super::binary;
use super::cloak;
use super::debug_capture::{self, AcpDebugCapture};
use super::history_gc;
use super::mcp::{convert_openai_tools, McpHub, ToolCallRequest, ToolCallResponse};
use super::output_guard::{self, AgyLogWatcher, InlineError, TextStreamFilter};
use super::pool::{self, AgyPool, LiveTurnHandles, PooledProc};
use super::profile;
use super::prompt::{self, PreparedRequest, ReplayPlan};
use super::prompt_guard;
use super::step_usage;

const TURN_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PARALLEL_TOOL_BATCH_MS: u64 = 60;
const LOG_POLL_INTERVAL_MS: u64 = 500;
const SEED_CANCEL_EVERY_MS: u64 = 25;
const SEED_SETTLE_MS: u64 = 150;

const EMPTY_REPLY_PROMPT: &str =
    "Your last reply was empty. Continue: make the tool call you were about to make, or give your answer.";
const TOOL_OFF_PROMPT: &str = concat!(
    "Your last reply was empty. The built-in tool you called is turned off in this session, so that call did not run. ",
    "This is not the user refusing access to the project, and there is no need to ask for workspace access or permission. ",
    "Continue with the tools you were given: make the tool call you need with one of them, or give your answer."
);

enum TurnFinish {
    ToolsWaiting,
    PromptDone(Value),
}

enum TurnFail {
    Wire(proto::WireError),
    Inline(InlineError),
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
    if prompt_guard::is_orchestrator_model(&requested_model) {
        return Err(prompt_guard::orchestrator_refusal_error(&requested_model));
    }
    let requested_effort = params["effort"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let custom_agy = params["agyPath"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let prep = prompt::prepare_request(body).map_err(|reason| {
        proto::WireError::with_code(
            reason,
            format!(
                "provider_http:{}",
                json!({ "status": 400, "code": "local_precondition" })
            ),
        )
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
    let conv_ended = context.conversation.as_ref().map(|c| c.ended_token());
    let mut debug_cap = AcpDebugCapture::from_context(context);

    // 最多允许在「复用旧进程未吐出任何输出就遇 401」时自动重建一次新进程无感重放。
    let mut force_fresh_proc = false;
    for attempt in 0..2u8 {
        if attempt > 0 {
            let _ = profile::seed_token_file(&gemini_dir, &record["secret"], false);
        }
        let outcome = run_single_attempt(
            context,
            &sink,
            &agy_bin.path,
            &account_id,
            &gemini_dir,
            &proxy,
            &requested_model,
            requested_effort.as_deref(),
            &prep,
            &mcp_tools,
            &hub,
            &pool,
            &call_cancel,
            conv_ended.as_ref(),
            &mut debug_cap,
            force_fresh_proc,
            attempt == 0,
        )
        .await;

        match outcome {
            Ok(()) => {
                debug_cap.finish_ok();
                let refreshed_patch = profile::read_token_file(&gemini_dir)
                    .ok()
                    .flatten()
                    .filter(|after| profile::token_advanced(&before_snap, after))
                    .map(|after| after.to_patch());
                return Ok(json!({ "refreshedToken": refreshed_patch }));
            }
            Err(AttemptError::RetryFreshAuth) if attempt == 0 && !context.head_sent => {
                debug_cap.note_event(
                    "auto_retry",
                    json!({ "reason": "stale_process_unauthenticated_401" }),
                );
                force_fresh_proc = true;
                continue;
            }
            Err(AttemptError::RetryFreshAuth) => {
                let wire = proto::WireError::with_code(
                    "Antigravity 登录凭证已过期或失效，请重新登录授权",
                    format!(
                        "provider_http:{}",
                        json!({ "status": 401, "code": "antigravity_credentials" })
                    ),
                );
                let (status, code) = debug_capture::error_status_and_code(&wire);
                debug_cap.finish_err(status, &code, &wire.message);
                return Err(wire);
            }
            Err(AttemptError::Fatal(wire)) => {
                let (status, code) = debug_capture::error_status_and_code(&wire);
                debug_cap.finish_err(status, &code, &wire.message);
                return Err(wire);
            }
        }
    }

    unreachable!("attempt loop returns within 2 iterations")
}

enum AttemptError {
    RetryFreshAuth,
    Fatal(proto::WireError),
}

#[allow(clippy::too_many_arguments)]
async fn run_single_attempt(
    context: &mut Context,
    sink: &super::super::context::Sink,
    agy_path: &Path,
    account_id: &str,
    gemini_dir: &Path,
    proxy: &profile::ProxyEnv,
    requested_model: &str,
    requested_effort: Option<&str>,
    prep: &PreparedRequest,
    mcp_tools: &[Value],
    hub: &std::sync::Arc<McpHub>,
    pool: &AgyPool,
    call_cancel: &CancellationToken,
    conv_ended: Option<&CancellationToken>,
    debug_cap: &mut AcpDebugCapture,
    force_fresh_proc: bool,
    allow_auth_retry: bool,
) -> Result<(), AttemptError> {
    let (mut proc, is_tool_resume, is_idle_continuation, reused_proc) = if !force_fresh_proc {
        if let Some(p) = pool.take_matching_pending(account_id, proxy, prep) {
            pool::log_proc_reuse(&p, "pending_tool");
            (p, true, false, true)
        } else if let Some(p) = pool.take_matching_idle(account_id, proxy, prep) {
            pool::log_proc_reuse(&p, "continuation");
            (p, false, true, true)
        } else if let Some(mut p) = pool.take_reusable_idle(account_id, proxy) {
            match pool::reset_proc_for_new_session(&mut p, gemini_dir, prep, pool, call_cancel)
                .await
            {
                Ok(()) => {
                    pool::log_proc_reuse(&p, "new_session");
                    p.last_used = std::time::Instant::now();
                    (p, false, false, true)
                }
                Err(err) if err.code.as_deref() == Some("aborted") => {
                    p.shutdown_with_reason(hub, "aborted");
                    return Err(AttemptError::Fatal(err));
                }
                Err(err) => {
                    crate::server::logging::log_with_level(
                        "[AntigravityACP]",
                        &format!(
                            "复用空闲 agy acp 进程新建会话未成功，改为重建进程（pid={}, reason={}）",
                            p.pid(),
                            err.message,
                        ),
                        "info",
                    );
                    p.shutdown_with_reason(hub, "reuse_failed");
                    let fresh = pool::spawn_acp_proc(
                        agy_path,
                        account_id,
                        gemini_dir,
                        proxy,
                        prep,
                        mcp_tools.to_vec(),
                        hub,
                        pool,
                        call_cancel,
                    )
                    .await
                    .map_err(AttemptError::Fatal)?;
                    (fresh, false, false, false)
                }
            }
        } else {
            let p = pool::spawn_acp_proc(
                agy_path,
                account_id,
                gemini_dir,
                proxy,
                prep,
                mcp_tools.to_vec(),
                hub,
                pool,
                call_cancel,
            )
            .await
            .map_err(AttemptError::Fatal)?;
            (p, false, false, false)
        }
    } else {
        let p = pool::spawn_acp_proc(
            agy_path,
            account_id,
            gemini_dir,
            proxy,
            prep,
            mcp_tools.to_vec(),
            hub,
            pool,
            call_cancel,
        )
        .await
        .map_err(AttemptError::Fatal)?;
        (p, false, false, false)
    };
    history_gc::record_session(gemini_dir, &proc.session_id);

    if !is_tool_resume {
        if let Err(err) = pool::configure_proc_for_turn(
            &mut proc,
            requested_model,
            requested_effort,
            mcp_tools.to_vec(),
            hub,
        )
        .await
        {
            let auth_stale = err
                .code
                .as_deref()
                .is_some_and(|c| c.contains("antigravity_credentials"));
            proc.shutdown_with_reason(hub, "configure_failed");
            if allow_auth_retry && reused_proc && auth_stale {
                return Err(AttemptError::RetryFreshAuth);
            }
            return Err(AttemptError::Fatal(err));
        }
    }

    let mut log_watcher = AgyLogWatcher::start(output_guard::log_file_path(&proc.workspace));

    let mut live = if is_tool_resume {
        let mut live = proc.live_turn.take().ok_or_else(|| {
            AttemptError::Fatal(proto::WireError::with_code(
                "工具等待会话状态已失效，请重试",
                "antigravity_transient",
            ))
        })?;
        let mut delivered = 0usize;
        let mut debug_results = Vec::new();
        for (call_id, raw_result) in &prep.trailing_tool_results {
            if let Some(tx) = live.pending_tools.remove(call_id) {
                let safe = cloak::defuse_slash_commands(
                    &cloak::outgoing_user(raw_result),
                    &proc.slash_commands,
                );
                if debug_cap.is_enabled() {
                    debug_results.push(json!({ "call_id": call_id, "content": safe }));
                }
                let _ = tx.send(ToolCallResponse {
                    content: safe,
                    is_error: false,
                });
                delivered += 1;
            }
        }
        for (_, tx) in live.pending_tools.drain() {
            let _ = tx.send(ToolCallResponse {
                content: "Tool call was skipped by the client.".into(),
                is_error: true,
            });
        }
        if delivered == 0 {
            proc.shutdown(hub);
            return Err(AttemptError::Fatal(proto::WireError::with_code(
                "未匹配到等待中的工具调用结果，请重试",
                "antigravity_transient",
            )));
        }
        if debug_cap.is_enabled() {
            debug_cap.record_request(
                "tool_resume",
                requested_model,
                requested_effort,
                "default",
                true,
                &proc.session_id,
                json!({
                    "mode": "tool_resume",
                    "model": requested_model,
                    "effort": requested_effort,
                    "toolResults": debug_results,
                }),
            );
        }
        live
    } else {
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        proc.conn.set_event_sink(Some(event_tx));
        let (mcp_call_tx, mut mcp_call_rx) = mpsc::unbounded_channel();
        proc.mcp_state.bind_call_channel(Some(mcp_call_tx));

        let plan: ReplayPlan = if is_idle_continuation {
            prompt::build_delta_user_prompt(
                prep.messages.last().expect("non-empty"),
                proc.supports_images,
                proc.supports_seed_replay,
                &proc.slash_commands,
            )
        } else {
            prompt::build_replay_prompt(
                prep,
                true,
                proc.supports_images,
                proc.supports_seed_replay,
                &proc.slash_commands,
            )
        }
        .map_err(|reason| {
            AttemptError::Fatal(proto::WireError::with_code(
                reason,
                format!(
                    "provider_http:{}",
                    json!({ "status": 400, "code": "local_precondition" })
                ),
            ))
        })?;

        if debug_cap.is_enabled() {
            let mode = if is_idle_continuation {
                "session_resume"
            } else {
                "new_session"
            };
            let mut req_body = json!({
                "mode": mode,
                "model": requested_model,
                "effort": requested_effort,
                "agentMode": "default",
                "prompt": plan.final_prompt,
            });
            if !plan.seed_chunks.is_empty() {
                req_body["seedPrompts"] = json!(plan.seed_chunks);
            }
            if !prep.instructions.trim().is_empty() && !is_idle_continuation {
                req_body["systemPrompt"] = json!(cloak::outgoing_system(prep.instructions.trim()));
            }
            if !mcp_tools.is_empty() {
                req_body["tools"] = json!(mcp_tools);
            }
            debug_cap.record_request(
                mode,
                requested_model,
                requested_effort,
                "default",
                reused_proc,
                &proc.session_id,
                req_body,
            );
        }

        // 超 112 KiB 重放：按段先导送入历史并在模型开口前取消，让 agy 保留上下文不截断。
        if !plan.seed_chunks.is_empty() {
            if let Err(err) = seed_history(
                &proc,
                &plan.seed_chunks,
                sink,
                call_cancel,
                conv_ended,
            )
            .await
            {
                proc.shutdown(hub);
                return Err(AttemptError::Fatal(err));
            }
            // 清掉先导取消期间产生的残留事件，保留 config/command 更新，并刷新日志游标
            while let Ok(ev) = event_rx.try_recv() {
                match ev {
                    AcpEvent::ConfigOptions(opts) => proc.config_options = opts,
                    AcpEvent::AvailableCommands(cmds) => {
                        for cmd in cmds {
                            if !proc.slash_commands.contains(&cmd) {
                                proc.slash_commands.push(cmd);
                            }
                        }
                    }
                    _ => {}
                }
            }
            while let Ok((_, tx)) = mcp_call_rx.try_recv() {
                let _ = tx.send(ToolCallResponse {
                    content: "Seeding history cancelled.".into(),
                    is_error: true,
                });
            }
            log_watcher = AgyLogWatcher::start(output_guard::log_file_path(&proc.workspace));
        }

        let usage_cursor = step_usage::snapshot_cursor(gemini_dir, &proc.session_id);
        let mut final_prompt = plan.final_prompt;
        prompt_guard::leave_out_undecodable(&mut final_prompt);
        let prompt_rx = spawn_prompt_request(&proc, final_prompt.clone());
        LiveTurnHandles {
            event_rx,
            mcp_call_rx,
            prompt_rx,
            sent_prompt: final_prompt,
            pending_tools: HashMap::new(),
            usage_cursor,
        }
    };

    // 驱动本次 HTTP 响应流：支持正文错误净化、日志实时止损、纯思考空回复自动追问。
    let chat_id = format!("chatcmpl-agy-{}", binary::random_hex(12));
    let created = crate::server::logging::now_ms() / 1000;
    let mut head_sent = false;
    let mut saw_output = false;
    let mut saw_thought = false;
    let mut denied_builtin_tool = false;
    let mut auto_nudged = false;
    let mut assistant_text = String::new();
    let mut text_filter = TextStreamFilter::new();
    let mut collected_tools: Vec<(ToolCallRequest, oneshot::Sender<ToolCallResponse>)> = Vec::new();
    let mut tool_batch_deadline: Option<tokio::time::Instant> = None;
    let mut idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
    let mut log_poll_tick = tokio::time::interval(Duration::from_millis(LOG_POLL_INTERVAL_MS));
    log_poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let outcome = loop {
        let step_result: Result<TurnFinish, TurnFail> = loop {
            let sleep_until = match tool_batch_deadline {
                Some(batch_dl) => batch_dl.min(idle_deadline),
                None => idle_deadline,
            };
            tokio::select! {
                biased;
                _ = sink.cancel.cancelled() => {
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    break Err(TurnFail::Wire(proto::WireError::with_code("Antigravity 对话已取消", "aborted")));
                }
                _ = call_cancel.cancelled() => {
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    break Err(TurnFail::Wire(proto::WireError::with_code("Antigravity 插件关闭中，对话已中断", "aborted")));
                }
                _ = async {
                    match conv_ended {
                        Some(tok) => tok.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    break Err(TurnFail::Wire(proto::WireError::with_code("下游连接已断开", "aborted")));
                }
                call = live.mcp_call_rx.recv() => {
                    if let Some((mut req, resp_tx)) = call {
                        cloak::restore_slash_commands(&mut req.arguments, &proc.slash_commands);
                        idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                        saw_output = true;
                        debug_cap.note_event("tool_call", json!({
                            "call_id": req.call_id,
                            "name": req.name,
                            "arguments": req.arguments,
                        }));
                        collected_tools.push((req, resp_tx));
                        if tool_batch_deadline.is_none() {
                            tool_batch_deadline = Some(
                                tokio::time::Instant::now() + Duration::from_millis(PARALLEL_TOOL_BATCH_MS),
                            );
                        }
                    }
                }
                event = live.event_rx.recv() => {
                    match event {
                        Some(AcpEvent::Text(chunk)) => {
                            idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                            let step = text_filter.push(&chunk);
                            for notice in step.filtered_notices {
                                debug_cap.note_event("filtered_notice", json!({ "line": notice }));
                            }
                            if !step.emit.is_empty() {
                                saw_output = true;
                                assistant_text.push_str(&step.emit);
                                debug_cap.note_text(&step.emit);
                                if !head_sent {
                                    send_sse_head(context, sink).map_err(AttemptError::Fatal)?;
                                    head_sent = true;
                                }
                                let payload = json!({
                                    "id": chat_id, "object": "chat.completion.chunk", "created": created,
                                    "model": requested_model,
                                    "choices": [{ "index": 0, "delta": { "role": "assistant", "content": step.emit }, "finish_reason": null }]
                                });
                                send_sse_json(sink, &payload).await.map_err(AttemptError::Fatal)?;
                            }
                            if let Some(abort_err) = step.abort {
                                proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                                break Err(TurnFail::Inline(abort_err));
                            }
                        }
                        Some(AcpEvent::Thought(chunk)) => {
                            idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                            saw_output = true;
                            saw_thought = true;
                            debug_cap.note_thought(&chunk);
                            if !head_sent {
                                send_sse_head(context, sink).map_err(AttemptError::Fatal)?;
                                head_sent = true;
                            }
                            let payload = json!({
                                "id": chat_id, "object": "chat.completion.chunk", "created": created,
                                "model": requested_model,
                                "choices": [{ "index": 0, "delta": { "role": "assistant", "reasoning_content": chunk }, "finish_reason": null }]
                            });
                            send_sse_json(sink, &payload).await.map_err(AttemptError::Fatal)?;
                        }
                        Some(AcpEvent::ConfigOptions(opts)) => {
                            proc.config_options = opts;
                        }
                        Some(AcpEvent::AvailableCommands(cmds)) => {
                            for cmd in cmds {
                                if !proc.slash_commands.contains(&cmd) {
                                    proc.slash_commands.push(cmd);
                                }
                            }
                        }
                        Some(AcpEvent::DeniedBuiltinTool(tool_name)) => {
                            denied_builtin_tool = true;
                            debug_cap.note_event("permission_denied", json!({ "tool": tool_name }));
                        }
                        Some(AcpEvent::UsageUpdate { .. }) => {}
                        Some(AcpEvent::Closed(reason)) => {
                            let detail = format!(
                                "{} {}",
                                reason,
                                proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default()
                            );
                            break Err(TurnFail::Wire(acp_proto::classify_agy_error(&detail)));
                        }
                        None => {
                            let detail = proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default();
                            break Err(TurnFail::Wire(acp_proto::classify_agy_error(&detail)));
                        }
                    }
                }
                res = &mut live.prompt_rx => {
                    match res {
                        Ok(Ok(val)) => break Ok(TurnFinish::PromptDone(val)),
                        Ok(Err(rpc_err)) => {
                            if let Some(refusal) =
                                prompt_guard::classify_prompt_refusal(&rpc_err, &live.sent_prompt)
                            {
                                break Err(TurnFail::Wire(refusal));
                            }
                            let detail = format!(
                                "{} {}",
                                rpc_err.message,
                                proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default()
                            );
                            break Err(TurnFail::Wire(acp_proto::classify_agy_error(&detail)));
                        }
                        Err(_) => {
                            let detail = proc.stderr_tail.lock().map(|s| s.clone()).unwrap_or_default();
                            break Err(TurnFail::Wire(acp_proto::classify_agy_error(&detail)));
                        }
                    }
                }
                _ = log_poll_tick.tick() => {
                    if let Some(abort_err) = log_watcher.poll_abort(saw_output) {
                        proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                        debug_cap.note_event("log_watcher_abort", json!({ "error": format!("{abort_err:?}") }));
                        break Err(TurnFail::Inline(abort_err));
                    }
                }
                _ = tokio::time::sleep_until(sleep_until) => {
                    if !collected_tools.is_empty() {
                        break Ok(TurnFinish::ToolsWaiting);
                    }
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    break Err(TurnFail::Wire(acp_proto::classify_agy_error("timeout reading agy ACP output")));
                }
            }
        };

        // 若本轮以 PromptDone 结束，先冲刷文本过滤器并检查内嵌错误 / 纯思考空回复自动追问
        match step_result {
            Ok(TurnFinish::PromptDone(result)) => {
                let (tail, inline_err, notices) = text_filter.finish();
                for notice in notices {
                    debug_cap.note_event("filtered_notice", json!({ "line": notice }));
                }
                if !tail.is_empty() {
                    saw_output = true;
                    assistant_text.push_str(&tail);
                    debug_cap.note_text(&tail);
                    if !head_sent {
                        send_sse_head(context, sink).map_err(AttemptError::Fatal)?;
                        head_sent = true;
                    }
                    let payload = json!({
                        "id": chat_id, "object": "chat.completion.chunk", "created": created,
                        "model": requested_model,
                        "choices": [{ "index": 0, "delta": { "role": "assistant", "content": tail }, "finish_reason": null }]
                    });
                    send_sse_json(sink, &payload).await.map_err(AttemptError::Fatal)?;
                }
                if let Some(err) = inline_err {
                    break Err(TurnFail::Inline(err));
                }
                let stop_reason = result["stopReason"].as_str().unwrap_or("end_turn");
                // 只有思考、没有正文也没有工具调用（且不是正常 refusal）时，在同会话内自动温和追问一次
                if stop_reason != "refusal"
                    && saw_thought
                    && assistant_text.trim().is_empty()
                    && collected_tools.is_empty()
                {
                    if !auto_nudged {
                        auto_nudged = true;
                        let nudge = if denied_builtin_tool {
                            TOOL_OFF_PROMPT
                        } else {
                            EMPTY_REPLY_PROMPT
                        };
                        debug_cap.note_event("empty_reply_nudge", json!({
                            "deniedBuiltinTool": denied_builtin_tool,
                            "invalidOutputSeen": text_filter.invalid_output_seen,
                        }));
                        text_filter = TextStreamFilter::new();
                        let nudge_parts = vec![json!({ "type": "text", "text": nudge })];
                        live.sent_prompt = nudge_parts.clone();
                        live.prompt_rx = spawn_prompt_request(&proc, nudge_parts);
                        idle_deadline = tokio::time::Instant::now() + TURN_IDLE_TIMEOUT;
                        continue;
                    }
                    break Err(TurnFail::Wire(proto::WireError::with_code(
                        "Antigravity 连续返回空回复（仅有思考内容），已中止以便切换账号重试",
                        format!(
                            "provider_http:{}",
                            json!({ "status": 502, "code": "antigravity_upstream" })
                        ),
                    )));
                }
                break Ok(TurnFinish::PromptDone(result));
            }
            other => break other,
        }
    };

    match outcome {
        Ok(TurnFinish::ToolsWaiting) => {
            if !head_sent {
                send_sse_head(context, sink).map_err(AttemptError::Fatal)?;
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
                send_sse_json(sink, &delta).await.map_err(AttemptError::Fatal)?;
                assistant_tool_calls.push(json!({
                    "id": req.call_id,
                    "type": "function",
                    "function": { "name": req.name, "arguments": args_str }
                }));
                live.pending_tools.insert(req.call_id, resp_tx);
            }

            // 读取当前工具步真实单步用量（解决中间工具步记 0 Token 与本机采集去重失配）
            let step_u = step_usage::collect_delta_usage(
                gemini_dir,
                &proc.session_id,
                &mut live.usage_cursor,
            )
            .await;
            let usage_obj = step_u.and_then(|u| u.to_openai_usage());
            if let Some(ref u) = usage_obj {
                debug_cap.note_event("step_usage", u.clone());
            }

            let mut stop_chunk = json!({
                "id": chat_id, "object": "chat.completion.chunk", "created": created,
                "model": requested_model,
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
            });
            if let Some(u) = usage_obj {
                stop_chunk["usage"] = u;
            }
            send_sse_json(sink, &stop_chunk).await.map_err(AttemptError::Fatal)?;
            send_sse_bytes(sink, b"data: [DONE]\n\n")
                .await
                .map_err(AttemptError::Fatal)?;

            let mut next_hashes = prep.message_hashes.clone();
            let synthetic_assistant = json!({
                "role": "assistant",
                "content": assistant_text,
                "tool_calls": assistant_tool_calls,
            });
            next_hashes.push(prompt::hash_message(&synthetic_assistant));
            proc.history_hashes = next_hashes;
            proc.live_turn = Some(live);
            pool.put_back(proc, hub);
            Ok(())
        }
        Ok(TurnFinish::PromptDone(result)) => {
            let stop_reason = result["stopReason"].as_str().unwrap_or("end_turn");
            if stop_reason == "refusal" && !saw_output {
                proc.shutdown(hub);
                return Err(AttemptError::Fatal(acp_proto::classify_agy_error("refusal")));
            }
            if !head_sent {
                send_sse_head(context, sink).map_err(AttemptError::Fatal)?;
                head_sent = true;
            }
            let finish = match stop_reason {
                "max_tokens" => "length",
                _ => "stop",
            };
            // 优先使用单步真实用量，未读到时用 ACP 汇总量扣除本轮已上报值（绝不重复计费）
            let step_u = step_usage::collect_delta_usage(
                gemini_dir,
                &proc.session_id,
                &mut live.usage_cursor,
            )
            .await;
            let usage_obj = step_u
                .and_then(|u| u.to_openai_usage())
                .or_else(|| {
                    step_usage::fallback_remaining_acp_usage(
                        &result["usage"],
                        live.usage_cursor.reported_in_prompt,
                    )
                });
            debug_cap.note_event(
                "prompt_done",
                json!({
                    "stopReason": stop_reason,
                    "acpUsage": result.get("usage"),
                    "reportedUsage": usage_obj,
                }),
            );

            let mut final_chunk = json!({
                "id": chat_id, "object": "chat.completion.chunk", "created": created,
                "model": requested_model,
                "choices": [{ "index": 0, "delta": {}, "finish_reason": finish }]
            });
            if let Some(u) = usage_obj {
                final_chunk["usage"] = u;
            }
            send_sse_json(sink, &final_chunk).await.map_err(AttemptError::Fatal)?;
            send_sse_bytes(sink, b"data: [DONE]\n\n")
                .await
                .map_err(AttemptError::Fatal)?;

            let mut next_hashes = prep.message_hashes.clone();
            next_hashes.push(prompt::hash_message(&json!({
                "role": "assistant",
                "content": assistant_text,
            })));
            proc.history_hashes = next_hashes;
            proc.live_turn = None;
            proc.conn.set_event_sink(None);
            proc.mcp_state.bind_call_channel(None);
            pool.put_back(proc, hub);
            let _ = head_sent;
            Ok(())
        }
        Err(fail) => {
            let log_hint = log_watcher.read_recent_error();
            let auth_stale = match &fail {
                TurnFail::Inline(err) => err.is_auth_stale(),
                TurnFail::Wire(err) => err
                    .code
                    .as_deref()
                    .is_some_and(|c| c.contains("antigravity_credentials")),
            };
            proc.shutdown(hub);

            // 长驻进程在整点刷新窗口因旧内存 Token 报 401 且尚未向客户端吐字：销毁旧进程并自动重建重试一次！
            if allow_auth_retry && reused_proc && auth_stale && !head_sent && !saw_output {
                return Err(AttemptError::RetryFreshAuth);
            }

            let wire_err = match fail {
                TurnFail::Wire(e) => e,
                TurnFail::Inline(inline) => inline.into_wire_error(log_hint.as_deref()),
            };
            if head_sent {
                let parsed = crate::server::core::plugin_host::errors::control_error(&wire_err);
                let status = parsed.as_ref().map(|e| e.status_code).unwrap_or(502);
                let code = parsed
                    .as_ref()
                    .and_then(|e| e.code.clone())
                    .or_else(|| wire_err.code.clone());
                let mut err_obj = json!({
                    "message": wire_err.message,
                    "code": code,
                    "status": status,
                    "type": "upstream_error"
                });
                if let Some(c) = &code {
                    err_obj["providerCode"] = json!(c);
                }
                if let Some(upstream_code) = parsed.as_ref().and_then(|e| e.upstream_code) {
                    err_obj["upstreamCode"] = json!(upstream_code);
                }
                if let Some(reset_at) = parsed
                    .as_ref()
                    .and_then(|e| e.plugin_metadata.as_ref()?.reset_at)
                {
                    err_obj["resetAt"] = json!(reset_at);
                }
                if let Some(retry_after) = parsed.as_ref().and_then(|e| e.retry_after_secs) {
                    err_obj["retryAfterSecs"] = json!(retry_after);
                }
                let err_chunk = json!({ "error": err_obj });
                let _ = send_sse_json(sink, &err_chunk).await;
            }
            Err(AttemptError::Fatal(wire_err))
        }
    }
}

fn spawn_prompt_request(
    proc: &PooledProc,
    prompt_parts: Vec<Value>,
) -> oneshot::Receiver<Result<Value, AcpRpcError>> {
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
    prompt_rx
}

async fn seed_history(
    proc: &PooledProc,
    seeds: &[Vec<Value>],
    sink: &super::super::context::Sink,
    call_cancel: &CancellationToken,
    conv_ended: Option<&CancellationToken>,
) -> Result<(), proto::WireError> {
    for parts in seeds {
        let mut sent = parts.clone();
        prompt_guard::leave_out_undecodable(&mut sent);
        let mut rx = spawn_prompt_request(proc, sent.clone());
        let mut tick = tokio::time::interval(Duration::from_millis(SEED_CANCEL_EVERY_MS));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // 首次立即进入周期等待，给 agy 收到 prompt 的机会再连续通知 cancel，保留上下文不生成回答。
        tick.tick().await;
        loop {
            tokio::select! {
                biased;
                _ = sink.cancel.cancelled() => {
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    return Err(proto::WireError::with_code("Antigravity 对话已取消", "aborted"));
                }
                _ = call_cancel.cancelled() => {
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    return Err(proto::WireError::with_code("Antigravity 插件关闭中，对话已中断", "aborted"));
                }
                _ = async {
                    match conv_ended {
                        Some(tok) => tok.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    return Err(proto::WireError::with_code("下游连接已断开", "aborted"));
                }
                res = &mut rx => {
                    match res {
                        Ok(Ok(_)) => break,
                        Ok(Err(rpc_err)) => {
                            if let Some(refusal) =
                                prompt_guard::classify_prompt_refusal(&rpc_err, &sent)
                            {
                                return Err(refusal);
                            }
                            let lower = rpc_err.message.to_ascii_lowercase();
                            if lower.contains("cancel") || rpc_err.code == -32800 {
                                break;
                            }
                            return Err(acp_proto::classify_agy_error(&rpc_err.message));
                        }
                        Err(_) => {
                            return Err(acp_proto::classify_agy_error("agy ACP 连接已断开"));
                        }
                    }
                }
                _ = tick.tick() => {
                    if proc.is_alive() {
                        proc.conn.notify("session/cancel", json!({ "sessionId": proc.session_id }));
                    }
                }
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(SEED_SETTLE_MS)).await;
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
