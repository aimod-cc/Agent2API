//! 各提供商登录流程启动入口与模式分发。

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::{
    clear_active_login, current_login, emit_login_progress, emit_login_state, managed_wait,
    open_external, run_dynamic_login, run_embedded, LoginState, LoginTarget,
};
use crate::gateway;
use crate::state::ActiveLogin;

/// AutoClaw OAuth 登录：**授权地址已经由前端拿好了**，这里只负责开窗口 + 等待。
///
/// ── 为什么这条与另外五家的形态都不一样 ───────────────────────
/// 那五家的授权地址要么由后端问上游拿（workbuddy / CatPaw / Qoder / Cline），
/// 要么本地拼（小浣熊），壳侧统一做「POST /start → 拿 authUrl → 开窗口」。
/// AutoClaw 国际版多出一个**必须在浏览器里完成的强制风控验证码**（阿里云
/// 浏览器端 SDK，见 `providers::autoclaw::oauth` 的模块头），而主窗口就是
/// 那个浏览器环境 —— 于是顺序被倒过来：**前端先跑验证码、带着参数调网关拿
/// 授权地址，再把地址交给壳开窗口**。
///
/// 因此壳侧这条命令的入参是 `state` + `authUrl`（而不是让壳自己去
/// `/login/start`）—— 那两个值前端已经拿到了，再让壳问一次等于把同一次登录
/// 发起两遍（网关侧会登记两个任务，而回调只认其中一个）。
///
/// ── 回调不需要壳侧识别 ──────────────────────────────────────
/// 授权码由浏览器**直接 302 到本机网关的 loopback 端口**
/// （`navigate_uri` 就是网关自己的地址），因此壳侧既不用捕获自定义协议、
/// 也不用转交回调 —— 与 CatPaw 那条同一形态（见 `core::login::catpaw`）。
/// 这也意味着 `mode = "external"`（系统浏览器）**同样可用**：
/// 回调落在本机网关，与浏览器在哪无关。
pub async fn start_autoclaw_oauth(
    app: &AppHandle,
    state: String,
    auth_url: String,
    mode: &str,
    connection: Option<String>,
) -> Result<serde_json::Value, String> {
    if state.trim().is_empty() || auth_url.trim().is_empty() {
        return Err("缺少登录状态或授权地址，请重新发起".to_string());
    }
    let target = LoginTarget::current(connection.as_deref())?;
    let use_external = mode == "external";
    let mode_id = if use_external { "external" } else { "embedded" };
    {
        let state_guard = app.state::<crate::state::AppState>();
        let mut guard = state_guard.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: state.clone(),
            edition: "intl".into(),
            mode: mode_id.into(),
            provider: "autoclaw-intl".to_string(),
            connection: target.connection().map(str::to_string),
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode_id.into()),
            edition: Some("intl".into()),
            provider: Some("autoclaw-intl".to_string()),
        },
    );

    let result = if use_external {
        open_external(app, &target, &auth_url, "AutoClaw 国际版登录页", &state).await
    } else {
        // social_restore 传 false：那项能力只属于 WorkBuddy 的登录页。
        // provider 传 "autoclaw-intl"：它决定白名单（这家不设限，见 allowed_hosts
        // 的 AutoClaw 段 —— 回调落在 loopback，设限会把回调一起拦掉）。
        run_embedded(
            app,
            &target,
            "autoclaw-intl",
            &auth_url,
            "登录 AutoClaw 国际版账号",
            &state,
            false,
            None,
            false,
        )
        .await
    };
    if result
        .as_ref()
        .map(|value| value.get("ok").and_then(serde_json::Value::as_bool))
        != Ok(Some(true))
    {
        let _ = target
            .call(
                "POST",
                "/api/session/login/cancel",
                Some(&json!({ "state": state })),
            )
            .await;
    }
    clear_active_login(app, &state);
    result
}

/// 启动插件声明的登录方式，保留本机窗口捕获与受控托管流程。
pub async fn start_with_options(
    app: &AppHandle,
    edition: String,
    mode: String,
    provider: String,
    social_restore: bool,
    options: Option<Value>,
    connection: Option<String>,
) -> Result<Value, String> {
    let provider = provider.trim().to_string();
    if provider.is_empty() { return Err("缺少提供商身份，请从添加账号页面重新选择".into()); }
    let Some(options) = options.filter(|value| value.is_object()) else {
        return Err("请从添加账号页面选择当前提供商声明的登录方式；旧版默认登录入口已停止支持。".into());
    };
    if options.get("methodIndex").and_then(Value::as_u64)
        .filter(|index| *index <= 9_007_199_254_740_991).is_none() {
        return Err("登录方式索引必须是非负安全整数".into());
    }
    let target = LoginTarget::current(connection.as_deref())?;
    if provider == "deepseek-web" {
        if current_login(app).is_some() {
            return Err("已有登录流程在进行，请先完成当前登录或等待超时".into());
        }
        if mode == "external" {
            return Err("DeepSeek 自动网页登录需要桌面内嵌窗口；系统浏览器登录后请使用粘贴令牌。".into());
        }
        return crate::deepseek_login::start(app, &options, &target).await;
    }
    target.wait_ready().await?;
    let provider = provider.as_str();
    // 远端模式下插件全部运行在远端服务器，本机未加载插件目录，合法性由远端 /login/start 判定。
    if !target.is_remote() && !crate::server::core::providers::is_executable_provider(provider) {
        return Err(format!("提供商未在运行时目录中登记：{provider}"));
    }
    let mut request = json!({
        "provider": provider, "edition": edition, "mode": mode,
        "socialRestore": social_restore, "options": options,
    });
    // HTTP 新契约带完整 options，同时兼容当前 API 的平铺读取。缺省字段不补
    // null（inputs 缺省是 {}，proxy 的显式 null 则必须保留为直连）。
    for key in ["methodIndex", "inputs", "proxy", "locale"] {
        if let Some(value) = options.get(key) { request[key] = value.clone(); }
    }
    if provider == "raccoon" && mode == "external" {
        request["callbackOrigin"] = json!(target.raccoon_callback_origin()?);
    }
    target.prepare_session().await?;
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(|_| "无法生成登录流程标识")?;
    let reservation = format!("starting-{}", nonce.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    let request_id = options
        .get("requestId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| reservation.clone());
    request["requestId"] = json!(request_id);
    let cancel_signal = crate::state::LoginCancel::new();
    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        if guard.is_some() {
            return Err("已有登录流程在进行，请先完成当前登录或等待超时".into());
        }
        *guard = Some(ActiveLogin {
            state: reservation.clone(), edition: edition.clone(), mode: mode.clone(),
            provider: provider.into(),
            connection: target.connection().map(str::to_string),
        });
        if let Ok(mut cancel_guard) = state.login_cancel.lock() {
            *cancel_guard = Some(crate::state::PendingLoginControl {
                state: reservation.clone(),
                request_id: request_id.clone(),
                cancel: cancel_signal.clone(),
            });
        };
    }
    emit_login_state(app, LoginState {
        active: true, provider: Some(provider.into()), edition: Some(edition.clone()), mode: Some(mode.clone()),
    });
    let request_generation = target.session_revision();
    let request_started = tokio::time::Instant::now();
    // 稍微宽于后端插件 RPC 的 120s 超时，确保真实插件/本地 CLI 错误先返回而不是在 60s 被网关调用超时掩盖。
    let response = tokio::select! {
        biased;
        _ = cancel_signal.wait() => {
            clear_active_login(app, &reservation);
            return Ok(json!({ "ok": false, "canceled": true }));
        }
        res = target.call_without_auth_replay_with_timeout("POST", "/api/session/login/start", Some(&request), 135_000) => res,
    };
    let mut started = match response {
        Ok(value) => value,
        Err(error) => {
            clear_active_login(app, &reservation);
            if cancel_signal.is_cancelled() {
                return Ok(json!({ "ok": false, "canceled": true }));
            }
            return Err(error);
        }
    };
    if cancel_signal.is_cancelled() {
        if let Some(flow) = started.get("state").or_else(|| started.get("flow")).and_then(Value::as_str).filter(|value| !value.trim().is_empty()) {
            let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow, "requestId": request_id }))).await;
        }
        clear_active_login(app, &reservation);
        return Ok(json!({ "ok": false, "canceled": true }));
    }
    if started.get("managedLogin").and_then(Value::as_bool) == Some(true) {
        if !target.check_session(request_generation) {
            clear_active_login(app, &reservation);
            return Err("管理会话已变化，本次登录资格已失效；不会继续查询或重发原流程。".into());
        }
        let remaining = started.get("remainingMs").and_then(Value::as_u64).unwrap_or(0)
            .min(15 * 60 * 1000).saturating_sub(request_started.elapsed().as_millis() as u64);
        started["remainingMs"] = json!(remaining);
    }
    let Some(flow) = started.get("state").or_else(|| started.get("flow"))
        .and_then(Value::as_str).filter(|value| !value.trim().is_empty())
    else {
        clear_active_login(app, &reservation);
        return Err("后端未返回登录状态".into());
    };
    let auth_url = match started.get("url").or_else(|| started.get("authUrl")) {
        None | Some(Value::Null) => "",
        Some(Value::String(value)) => value.as_str(),
        Some(_) => {
            let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
            clear_active_login(app, &reservation);
            return Err("后端返回的登录链接格式无效".into());
        }
    };
    let managed = started.get("managedLogin").and_then(Value::as_bool) == Some(true);
    if managed && (started["provider"] != provider || started["methodIndex"] != request["methodIndex"]
        || started["flow"] != flow || !auth_url.is_empty() || started["browserMode"] != "none"
        || started["manualCallback"] != false || started["callbackInput"] != "url"
        || started["remainingMs"].as_u64().unwrap_or(0) == 0) {
        let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
        clear_active_login(app, &reservation);
        return Err("托管登录启动信息无效，请重新发起".into());
    }
    let only_external = started.get("externalBrowser").and_then(Value::as_bool) == Some(true);
    let mode_id = if auth_url.trim().is_empty() { "auto" }
        else if only_external || mode == "external" { "external" } else { "embedded" };
    let claimed = {
        let state = app.state::<crate::state::AppState>();
        let claimed = match state.login.lock() {
            Ok(mut guard) if guard.as_ref().is_some_and(|active| active.state == reservation) => {
                *guard = Some(ActiveLogin {
                    state: flow.into(), edition: edition.clone(), mode: mode_id.into(), provider: provider.into(),
                    connection: target.connection().map(str::to_string),
                });
                if let Ok(mut cancel_guard) = state.login_cancel.lock() {
                    if cancel_guard.as_ref().is_some_and(|item| item.state == reservation) {
                        *cancel_guard = Some(crate::state::PendingLoginControl {
                            state: flow.into(),
                            request_id: request_id.clone(),
                            cancel: cancel_signal.clone(),
                        });
                    }
                }
                true
            }
            _ => false,
        };
        claimed
    };
    if !claimed {
        let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
        return Ok(json!({ "ok": false, "canceled": true }));
    }
    let auto_open_browser = options.get("autoOpenBrowser").and_then(Value::as_bool).unwrap_or(true);
    let mut instructions = started.get("instructions").and_then(Value::as_str).unwrap_or("").to_string();
    if only_external && mode == "embedded" && !auth_url.trim().is_empty() {
        if !instructions.is_empty() { instructions.push('\n'); }
        instructions.push_str("此登录方式只支持系统浏览器，已按提供商要求打开；不会伪装成内嵌窗口。");
    }
    emit_login_progress(app, flow, &started, &instructions, None);
    let result = if managed {
        managed_wait::wait(app, &target, provider, flow, &started, &instructions, request_generation).await
    } else {
        run_dynamic_login(app, &target, provider, flow, auth_url, mode_id, auto_open_browser, &started, &instructions).await
    };
    if !managed && result.as_ref().map(|value| value.get("ok").and_then(Value::as_bool)) != Ok(Some(true)) {
        let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
    }
    clear_active_login(app, flow);
    result
}

pub(crate) async fn start_provider_login(provider: &str, proxy: Option<Value>) -> Result<Value, String> {
    let metadata = gateway::call("GET", &format!("/api/session/login/methods?provider={provider}&locale=zh-CN"), None).await?;
    let methods: Vec<_> = metadata["methods"].as_array().into_iter().flatten()
        .filter(|method| method["type"] == "oauth" && method["unavailableReason"].is_null())
        .collect();
    let [method] = methods.as_slice() else {
        return Err("该提供商的网页登录方式无法唯一确认，请从添加账号页面选择".into());
    };
    let index = method["methodIndex"].as_u64().ok_or("插件登录方式索引无效")?;
    let mut inputs = serde_json::Map::new();
    for prompt in method["prompts"].as_array().into_iter().flatten() {
        if prompt["optional"] == true || !prompt["when"].is_null() { continue; }
        let Some(key) = prompt["key"].as_str() else { return Err("插件登录输入字段无效".into()); };
        let Some(default) = prompt["default"].as_str().filter(|value| !value.is_empty()) else {
            return Err("该登录方式需要填写信息，请从添加账号页面发起".into());
        };
        inputs.insert(key.to_string(), json!(default));
    }
    let mut request = json!({ "provider": provider, "methodIndex": index, "inputs": inputs, "mode": "embedded", "locale": "zh-CN" });
    if let Some(proxy) = proxy { request["proxy"] = proxy; }
    gateway::call("POST", "/api/session/login/start", Some(&request)).await
}

/// 无方式索引的旧入口不再启动登录。
pub async fn start(
    _app: &AppHandle,
    _edition: String,
    _mode: String,
    _provider: String,
    _social_restore: bool,
    _proxy: Option<Value>,
) -> Result<serde_json::Value, String> {
    Err("请从添加账号页面选择当前提供商声明的登录方式；旧版默认登录入口已停止支持。".into())
}

/// 小浣熊网页登录：内嵌窗口 + 回调由窗口自己捕获提交（见模块头）。
///
/// 只给内嵌窗口一种方式，理由见模块头（系统浏览器模式下自定义协议深链
/// 需要系统注册 `office-raccoon://`，那是官方客户端装的，装了才有）。
async fn start_raccoon(app: &AppHandle, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    let started = start_provider_login("raccoon", proxy).await?;
    let login_state = started
        .get("state")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录状态")?
        .to_string();
    let auth_url = started
        .get("authUrl")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录链接，请检查网络")?
        .to_string();

    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: login_state.clone(),
            edition: String::new(),
            mode: "embedded".into(),
            provider: "raccoon".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some("embedded".into()),
            edition: None,
            provider: Some("raccoon".to_string()),
        },
    );

    // social_restore 传 false：第三方入口恢复只针对 WorkBuddy 的登录页
    // （`run_embedded` 里也只对 provider == "workbuddy" 注入脚本），小浣熊
    // 没有这个开关概念，直传 false 表明「不参与这项能力」。
    let result = run_embedded(app, &LoginTarget::Local, "raccoon", &auth_url, "登录小浣熊账号", &login_state, false, None, false).await;
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// KukuAI 网页登录：**百度通行证官方登录页 + 壳侧读 Cookie 存储交回**。
///
/// 与其它家网页登录的差别（见 `providers/kuku/login.rs` 的模块头）：
/// passport 登录成功后的跳转不携带授权码（凭证在 `.baidu.com` 域 Cookie 里），
/// 因此不走「导航拦截 → 提交回调 URL」那条链，而是由壳侧在窗口跳转
/// `success.html` 后读 WebView2 的 Cookie 存储（`BDUSS` 是 HttpOnly，
/// 页面脚本读不到）POST 网关的 `POST /api/session/login/kuku/complete`
/// （见 `run_embedded` 的等待循环与 `submit_kuku_login`）。
///
/// 前端已不提供网页登录入口（短信流程的隐藏窗口覆盖了同一页面），此函数
/// 作为防御性保留（`start` 命令仍可能被老版本调用）。
async fn start_kuku(app: &AppHandle, mode: &str, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    // 登录态由壳侧读登录窗口的 Cookie 存储交回（见 `submit_kuku_login`）——
    // 系统浏览器里壳读不到，登录完成网关等不到 Cookie。因此 external 模式
    // 直接拒绝，不静默退回内嵌（用户点了 external 却弹出内嵌窗口，是
    // 「按钮与行为对不上」）。
    if mode == "external" {
        return Err(
            "KukuAI 的登录依赖壳侧读取登录窗口的 Cookie，只支持内嵌窗口；\
             请用「内嵌窗口」发起，或改用「粘贴 Cookie」添加账号"
                .to_string(),
        );
    }
    let started = start_provider_login("kuku", proxy).await?;
    let login_state = started
        .get("state")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录状态")?
        .to_string();
    let auth_url = started
        .get("authUrl")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录链接，请检查网络")?
        .to_string();

    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: login_state.clone(),
            edition: String::new(),
            mode: mode.into(),
            provider: "kuku".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode.into()),
            edition: None,
            provider: Some("kuku".to_string()),
        },
    );

    let result = run_embedded(app, &LoginTarget::Local, "kuku", &auth_url, "登录 KukuAI 账号", &login_state, false, None, false).await;
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// OrcaTerm 网页登录：**官方 OAuth 授权页 + 微信扫码 + 后端换令牌**。
///
/// 窗口打开的是 `orcaterm.com/oauth/authorize?...&session_id=<uuid>` —— 实测该
/// 页面**直接 302 到微信二维码**（appid `wx56e5199ef872dc22`，OrcaTerm 自己的
/// 开放平台应用），用户扫完上游把浏览器重定向到
/// `orcaterm://oauth_callback?session_id=…`，壳侧把那一跳截下来交给后端换令牌
/// （见 `providers/orcaterm/login.rs` 的模块头，那里也记录了「为什么不走
/// Web 控制台的 `ot_session`」）。
///
/// 与 raccoon 同一形态（回调 URL → 后端换码 → 落账号）。回调是自定义协议
/// `orcaterm://oauth_callback`，必须由**我们自己的窗口**拦下，因此只支持
/// 内嵌窗口：系统浏览器里那一跳会被交给系统处理（装了官方 OrcaTerm 客户端
/// 时被它接走，没装则是一个错误页），网关永远等不到 `session_id`。
async fn start_orcaterm(app: &AppHandle, mode: &str, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    if mode == "external" {
        return Err(
            "OrcaTerm 的回调是自定义协议（orcaterm://oauth_callback），只能由内嵌窗口接住；\
             请用「内嵌窗口」发起，或改用「粘贴 accessToken」/「导入桌面端登录态」添加账号"
                .to_string(),
        );
    }
    let started = start_provider_login("orcaterm", proxy).await?;
    let login_state = started
        .get("state")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录状态")?
        .to_string();
    let auth_url = started
        .get("authUrl")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录链接，请检查网络")?
        .to_string();

    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: login_state.clone(),
            edition: String::new(),
            mode: mode.into(),
            provider: "orcaterm".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode.into()),
            edition: None,
            provider: Some("orcaterm".to_string()),
        },
    );

    let result = run_embedded(
        app,
        &LoginTarget::Local,
        "orcaterm",
        &auth_url,
        "登录 OrcaTerm 账号",
        &login_state,
        false,
        None,
        false,
    )
    .await;
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// CatPaw 网页登录：**passport 登录页 + 上游回调打到网关自己的 loopback 端口**。
///
/// 与另两家的差别（见 `core::login::catpaw` 的模块头）：token 是**上游推给
/// 我们**的 —— 美团 passport 的 `login-callback` 页面把 `{token, state}` 表单
/// POST 到授权 URL 里给的 `redirect`，而那个地址就是本网关的
/// `127.0.0.1:<port>/api/session/login/catpaw-callback`。因此这里只需要
/// 「开窗口 → 轮询 /wait」，不需要壳侧做任何回调识别或转交。
///
/// `mode`：内嵌窗口与系统浏览器都支持（回调打回本机网关，与浏览器在哪无关），
/// 与 Qoder 同理；小浣熊那种「只有内嵌能收回调」的约束在这家不成立。
async fn start_catpaw(
    app: &AppHandle,
    mode: &str,
    proxy: Option<Value>,
) -> Result<serde_json::Value, String> {
    let started = start_provider_login("catpaw", proxy).await?;
    let login_state = started
        .get("state")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录状态")?
        .to_string();
    let auth_url = started
        .get("authUrl")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录链接，请检查网络")?
        .to_string();

    let use_external = mode == "external";
    let mode_id = if use_external { "external" } else { "embedded" };
    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: login_state.clone(),
            edition: String::new(),
            mode: mode_id.into(),
            provider: "catpaw".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode_id.into()),
            edition: None,
            provider: Some("catpaw".to_string()),
        },
    );

    let result = if use_external {
        // "CatPaw 官方登录页" 是给超时文案用的：这家没有「国际版 / 国内版」这一级，
        // 传空串会得到「已完成登录，但等待超时」这种缺主语的句子。
        open_external(app, &LoginTarget::Local, &auth_url, "CatPaw 官方登录页", &login_state).await
    } else {
        // social_restore 传 false：与小浣熊同理，这项能力只属于 WorkBuddy 的登录页。
        run_embedded(app, &LoginTarget::Local, "catpaw", &auth_url, "登录 CatPaw 账号", &login_state, false, None, false).await
    };
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}
