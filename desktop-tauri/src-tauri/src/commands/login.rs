//! 账号登录流程控制命令。

use serde_json::{json, Value};
use tauri::AppHandle;

use crate::login::{self, LoginState};
/// 使用提供商声明的登录方式；options 中必须有 methodIndex。
/// 阻塞到完成、失败、取消或超时。
#[tauri::command]
pub async fn start_login(
    app: AppHandle,
    edition: String,
    mode: String,
    provider: Option<String>,
    social_restore: Option<bool>,
    options: Option<Value>,
    connection: Option<String>,
) -> Result<Value, String> {
    login::start_with_options(
        &app,
        edition,
        mode,
        provider.unwrap_or_default(),
        social_restore.unwrap_or(false),
        options,
        connection,
    )
    .await
}

/// AutoClaw 国际版 OAuth 登录：**授权地址已由前端拿好**，这里只开窗口并等待。
///
/// 入参 `state` 与 `authUrl` 来自 `POST /api/session/login/oauth/start`
/// （前端跑完风控验证码之后调的那条）。理由见 `login::start_autoclaw_oauth`：
/// 验证码只能在浏览器环境（主窗口）里跑，因此发起顺序与另外五家相反 ——
/// 前端拿地址、壳开窗口，而不是壳回头问后端要地址。
///
/// `mode`：`embedded`（缺省，内嵌 WebView）或 `external`（系统浏览器）——
/// 两者都可用，因为授权码由浏览器直接送到本机网关的 loopback 端口，
/// 与浏览器在哪无关（与 CatPaw 同理）。
#[tauri::command]
pub async fn start_autoclaw_oauth_login(
    app: AppHandle,
    state: String,
    auth_url: String,
    mode: Option<String>,
    connection: Option<String>,
) -> Result<Value, String> {
    login::start_autoclaw_oauth(
        &app,
        state,
        auth_url,
        &mode.unwrap_or_else(|| "embedded".to_string()),
        connection,
    )
    .await
}

/// KukuAI 手机验证码登录 · 发码：开登录窗口（注入短信自动流程脚本）后立即返回。
///
/// 与其它短信链路（AutoClaw / Loomy）不同：百度通行证的「发码」必须在页面里
/// 点（请求要带页面上生成的风控签名，见 `login::kuku_sms_script` 的说明），
/// 所以这里**不是**调后端 API，而是让壳打开一个隐藏登录窗口替用户自动填号发码。
/// 前端收到返回的 `state` 后进入「等验证码」状态，用户填码后走
/// [`login_kuku_sms_verify`]。
#[tauri::command]
pub async fn login_kuku_sms_send(
    app: AppHandle,
    phone: String,
    options: Option<Value>,
) -> Result<Value, String> {
    login::start_kuku_sms(&app, &phone, options.and_then(|value| value.get("proxy").cloned())).await
}

/// KukuAI 手机验证码登录 · 收码：把用户收到的验证码写入登录窗口，等登录完成。
///
/// 成功后返回 `{account, list}`（与 `POST /api/accounts` 添加账号的响应同形状，
/// 前端直接走「已添加账号」收尾逻辑）。手机号在发码时已随窗口带进去，
/// 这里只需要验证码。
#[tauri::command]
pub async fn login_kuku_sms_verify(
    app: AppHandle,
    code: String,
) -> Result<Value, String> {
    login::submit_kuku_sms_code(&app, &code).await
}

#[tauri::command]
pub fn login_state(app: AppHandle, connection: Option<String>) -> LoginState {
    let matches_connection = |active: &crate::state::ActiveLogin| {
        if crate::remote::remote() {
            connection.as_deref().is_some_and(|conn| active.connection.as_deref() == Some(conn))
        } else {
            active.connection.is_none()
        }
    };
    match login::current_login(&app).filter(matches_connection) {
        Some(active) => LoginState {
            active: true,
            mode: Some(active.mode),
            edition: Some(active.edition),
            provider: Some(active.provider),
        },
        None => LoginState { active: false, mode: None, edition: None, provider: None },
    }
}

#[tauri::command]
pub async fn cancel_login(
    app: AppHandle,
    state: Option<String>,
    connection: Option<String>,
) -> Result<Value, String> {
    let canceled = login::cancel(&app, state.as_deref(), connection.as_deref()).await?;
    Ok(json!({ "canceled": canceled }))
}
