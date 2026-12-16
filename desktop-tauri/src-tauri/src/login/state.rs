//! 登录任务状态、进度事件推送、轮询判定与取消收尾。

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use super::{target, LoginTarget};
use crate::state::ActiveLogin;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginState {
    pub active: bool,
    pub mode: Option<String>,
    pub edition: Option<String>,
    /// 进行中登录的 provider（前端据此复位正确的按钮，见 applyLoginState 的调用点）
    pub provider: Option<String>,
}

pub fn current_login(app: &AppHandle) -> Option<ActiveLogin> {
    app.state::<crate::state::AppState>()
        .login
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

/// 把登录进行状态推给渲染层（弹窗按钮据此启用/禁用与显示取消）
pub(super) fn emit_login_state(app: &AppHandle, state: LoginState) {
    let _ = app.emit("login:state", state);
}

/// 一次 `/wait` 的结果分类。
///
/// ── 为什么要把「任务失败」与「本地网关暂时读不到」分开 ────────
/// 原来的实现把两者都当成「打印一行、继续轮询」，于是**任何**失败都要等到
/// 5 分钟超时才反馈给用户，而且文案是「等待超时」——用户看不到真实原因
/// （小浣熊那边尤其明显：state 校验失败、授权码已失效都会被这条超时盖掉）。
/// 现在：任务已落定（done + error）就立刻结束等待并透出真实文案；
/// 只有传输层错误（本地网关瞬时不可达）才继续重试 —— 那类错误下一拍自愈，
/// 提前放弃反而会把一次正常的登录掐断。
pub(super) enum PollOutcome {
    /// `{pending:true,hint?}`；缺少明确 done 的响应也按等待处理。
    Pending(Option<String>),
    /// `{done:true, …}` —— 携带任务载荷（`{account, warning…}`，登录收尾
    /// 时透传给前端，例如 KukuAI 的「凭证已落库但未通过上游复核」警告）。
    Done(serde_json::Value),
    /// `{done:true, error:…}` —— 终态，文案原样给用户
    Failed(String, Option<Value>),
    /// 读不到结果：本地网关的传输层错误（连接失败 / 非 2xx 信封）。
    ///
    /// 仍然带文案，因为其中一类**不是**「稍后会自愈」：用户取消或任务过期时
    /// 后端把任务从表里删掉，`/wait` 回 404「登录任务不存在或已过期」。
    /// 那种情况必须结束等待（见 `task_gone`），否则关掉弹窗后这个循环会一直
    /// 转到 5 分钟超时 —— 表现为「取消后要等 5 分钟按钮才恢复」。
    Unreachable(String),
}

/// 读一次后端登录状态。
pub(super) async fn poll_once(target: &LoginTarget, state: &str) -> PollOutcome {
    let query = {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("state", state);
        query.finish()
    };
    let path = format!("/api/session/login/wait?{query}");
    let value = match target.call("GET", &path, None).await {
        Ok(value) => value,
        Err(error) if target::is_session_lost_error(&error) => {
            return PollOutcome::Failed(error, None);
        }
        Err(error) => return PollOutcome::Unreachable(error),
    };
    if value.get("pending").and_then(serde_json::Value::as_bool) == Some(true)
        || value.get("pending").is_some_and(serde_json::Value::is_object)
        || value.get("done").and_then(serde_json::Value::as_bool) != Some(true)
    {
        let hint = value.get("hint").or_else(|| value.pointer("/pending/hint"))
            .and_then(serde_json::Value::as_str).map(str::to_string);
        return PollOutcome::Pending(hint);
    }
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return PollOutcome::Failed(error.to_string(), value.get("diagnostic").cloned());
    }
    PollOutcome::Done(value)
}

/// 判断一条等待期错误是不是「任务已被后端清理」（取消 / 过期）。
/// 这两种情况下后端把任务从表里删掉了，`/wait` 回 404「登录任务不存在或已过期」。
pub(super) fn task_gone(message: &str) -> bool {
    !target::is_session_lost_error(message)
        && (message.contains("登录任务不存在") || message.contains("已过期"))
}

pub(super) fn close_login_windows(app: &AppHandle, login_state: &str) {
    let base = login_window_label(login_state);
    let prefix = format!("{base}-");
    for (label, window) in app.webview_windows() {
        if label == base || label.starts_with(&prefix) {
            let _ = window.destroy();
        }
    }
}

/// 远端切换服务器或重新登录/登出时中止残留的本机登录窗口，不向已变化的会话补发取消请求。
pub(crate) fn abort_active_for_session_change(app: &AppHandle) {
    let active = current_login(app);
    let control = app
        .state::<crate::state::AppState>()
        .login_cancel
        .lock()
        .ok()
        .and_then(|guard| guard.clone());
    if let Some(item) = control {
        item.cancel.cancel();
    }
    if let Some(active) = active {
        close_login_windows(app, &active.state);
        clear_active_login(app, &active.state);
    }
}

/// 通知后端中止轮询；用于用户关窗/点取消
pub async fn cancel(
    app: &AppHandle,
    target_state: Option<&str>,
    connection: Option<&str>,
) -> Result<bool, String> {
    let target_id = target_state.map(str::trim).filter(|s| !s.is_empty());
    let active = current_login(app);
    let control = app
        .state::<crate::state::AppState>()
        .login_cancel
        .lock()
        .ok()
        .and_then(|guard| guard.clone());
    if let Some(active) = active {
        let matched_control = control.as_ref().filter(|item| item.state == active.state);
        if let Some(expected) = target_id {
            let matches_request = matched_control
                .is_some_and(|item| !item.request_id.is_empty() && item.request_id == expected);
            if active.state != expected && !matches_request {
                if !expected.starts_with("starting-") && !expected.starts_with("req-") {
                    let target = LoginTarget::current(connection)?;
                    let res = target
                        .call(
                            "POST",
                            "/api/session/login/cancel",
                            Some(&json!({ "state": expected })),
                        )
                        .await;
                    return Ok(res
                        .ok()
                        .and_then(|v| v.get("canceled").and_then(Value::as_bool))
                        .unwrap_or(false));
                }
                return Ok(false);
            }
        }
        let target = LoginTarget::from_active(&active);
        if let Some(item) = matched_control {
            item.cancel.cancel();
        }
        close_login_windows(app, &active.state);
        clear_active_login(app, &active.state);
        let mut body = json!({ "state": active.state });
        if let Some(item) = matched_control.filter(|item| !item.request_id.is_empty()) {
            body["requestId"] = json!(item.request_id);
        }
        let _ = target.call("POST", "/api/session/login/cancel", Some(&body)).await;
        return Ok(true);
    }
    if let Some(expected) = target_id {
        let target = LoginTarget::current(connection)?;
        let res = target
            .call(
                "POST",
                "/api/session/login/cancel",
                Some(&json!({ "state": expected, "requestId": expected })),
            )
            .await;
        return Ok(res
            .ok()
            .and_then(|v| v.get("canceled").and_then(Value::as_bool))
            .unwrap_or(false));
    }
    Ok(false)
}

/// 推送当前登录进度；`login:state` 只含公开状态，已通过白名单校验的系统浏览器授权链接仅通过 `login:progress` 推给界面展示与复制。
pub(super) fn emit_login_progress(app: &AppHandle, flow: &str, started: &Value, instructions: &str, hint: Option<&str>) {
    emit_login_progress_detail(app, flow, started, instructions, hint, None, None);
}

pub(super) fn emit_login_progress_detail(
    app: &AppHandle,
    flow: &str,
    started: &Value,
    instructions: &str,
    hint: Option<&str>,
    auth_url: Option<&str>,
    browser_opened: Option<bool>,
) {
    let Some(active) = current_login(app).filter(|active| active.state == flow) else { return; };
    let manual_callback = started.get("manualCallback").and_then(Value::as_bool) == Some(true);
    let callback_input = if manual_callback && started.get("callbackInput").and_then(Value::as_str) == Some("code") {
        "code"
    } else { "url" };
    let managed = started["managedLogin"] == true;
    let mut state_payload = json!({
        "active": true, "provider": active.provider, "edition": active.edition, "mode": active.mode,
        "state": flow, "manualCallback": manual_callback, "callbackInput": callback_input,
        "managedLogin": managed, "methodIndex": started["methodIndex"],
        "remainingMs": started["remainingMs"], "timeoutMs": started["timeoutMs"],
        "instructions": instructions, "hint": hint,
    });
    if managed {
        state_payload["phase"] = started["phase"].clone();
        state_payload["saved"] = started["saved"].clone();
    }
    let mut progress = state_payload.clone();
    if let Some(url) = auth_url.filter(|value| !value.trim().is_empty()) {
        progress["authUrl"] = json!(url);
        if let Some(opened) = browser_opened {
            progress["browserOpened"] = json!(opened);
        }
    }
    let _ = app.emit("login:progress", &progress);
    // 兼容仅订阅 onLoginState 的共享 UI 桥，保持原有公开字段且不附带授权链接。
    let _ = app.emit("login:state", &state_payload);
}

/// 只结束本次登录，旧窗口的关闭事件不能清掉后来发起的登录。
pub(super) fn clear_active_login(app: &AppHandle, expected_state: &str) {
    let state = app.state::<crate::state::AppState>();
    if let Ok(mut guard) = state.login.lock() {
        if guard.as_ref().is_some_and(|active| active.state == expected_state) {
            *guard = None;
            if let Ok(mut cancel_guard) = state.login_cancel.lock() {
                if cancel_guard.as_ref().is_some_and(|item| item.state == expected_state) {
                    *cancel_guard = None;
                }
            }
            emit_login_state(app, LoginState { active: false, mode: None, edition: None, provider: None });
        }
    };
}

pub(super) fn login_is_current(app: &AppHandle, expected_state: &str) -> bool {
    current_login(app).is_some_and(|active| active.state == expected_state)
}

pub(super) fn login_is_current_for(app: &AppHandle, expected_state: &str, target: &LoginTarget) -> bool {
    current_login(app).is_some_and(|active| active.state == expected_state && target.matches_active(&active))
}

pub(super) fn login_window_label(login_state: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("login-{:x}", Sha256::digest(login_state.as_bytes()))
}
