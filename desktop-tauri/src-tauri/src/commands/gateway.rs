//! 网关代理、后端状态、端口管理与面板认证命令。

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::backend;
use crate::gateway;
use crate::settings;
use crate::state::AppState;
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub retry: Option<ApiRetry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiRetry {
    Never,
}

/// 统一的管理 API 入口：返回后端 data，出错时返回可读消息。
#[tauri::command]
pub async fn api_request(request: ApiRequest, connection: Option<String>) -> Result<Value, String> {
    if crate::remote::remote() {
        if request.path.starts_with("/api/plugins/remote-desktop-launch/") {
            return crate::remote::desktop_launch_remote(
                connection.as_deref(),
                &request.method,
                &request.path,
                request.body.as_ref(),
            )
            .await;
        }
        if request.path.starts_with("/api/plugins/desktop-launch/") {
            return crate::remote::desktop_launch::handle(
                connection.as_deref(),
                &request.method,
                &request.path,
                request.body.as_ref(),
            )
            .await;
        }
        if request.path.starts_with("/api/client-proxies") {
            return crate::remote::client_proxies::handle(
                connection.as_deref(),
                &request.method,
                &request.path,
                request.body.as_ref(),
            )
            .await;
        }
        if request.path.starts_with("/api/client-agents") {
            return crate::remote::client_agents::handle(
                connection.as_deref(),
                &request.method,
                &request.path,
                request.body.as_ref(),
            )
            .await;
        }
        if request.path.starts_with("/api/client-tools") {
            return crate::remote::client_tools::handle(
                connection.as_deref(),
                &request.method,
                &request.path,
                request.body.as_ref(),
            )
            .await;
        }
        if request.path.starts_with("/api/client-collectors")
            || request.path.starts_with("/api/agents/client-local-direct")
        {
            return crate::remote::client_collectors::handle(
                connection.as_deref(),
                &request.method,
                &request.path,
                request.body.as_ref(),
            )
            .await;
        }
        if request.method.eq_ignore_ascii_case("GET")
            && (request.path == "/api/stats/requests/raw"
                || request.path.starts_with("/api/stats/requests/raw?"))
        {
            return crate::remote::client_collectors_sync::preview_remote_raw(
                connection.as_deref(),
                &request.path,
            )
            .await;
        }
        return crate::remote::request(
            connection.as_deref(), &request.method, &request.path,
            request.body.as_ref(), request.api_key.as_deref(), false,
        ).await;
    }
    match request.api_key.as_deref() {
        Some(key) => gateway::call_with_api_key(&request.method, &request.path, request.body.as_ref(), key).await,
        None if matches!(request.retry, Some(ApiRetry::Never)) => {
            gateway::call_without_auth_replay(&request.method, &request.path, request.body.as_ref()).await
        }
        None => gateway::call(&request.method, &request.path, request.body.as_ref()).await,
    }
}

#[tauri::command]
pub async fn sync_branding_title(app: AppHandle, connection: Option<String>) -> Result<(), String> {
    if crate::remote::remote() { return crate::remote::title(&app, connection.as_deref()); }
    let branding = gateway::call("GET", "/api/panel/branding", None).await?;
    let name = branding.get("displayName").and_then(Value::as_str).unwrap_or("Agent2API");
    let title = if name == "Agent2API" {
        crate::app_title().to_string()
    } else if cfg!(debug_assertions) {
        format!("[Dev] {name}")
    } else {
        name.to_string()
    };
    if let Some(window) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
        window.set_title(&title).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// 取原始文本（导出日志用）
#[tauri::command]
pub async fn api_request_text(method: String, path: String, connection: Option<String>) -> Result<String, String> {
    if crate::remote::remote() {
        return crate::remote::request(connection.as_deref(), &method, &path, None, None, true)
            .await.map(|v| v.as_str().unwrap_or_default().to_owned());
    }
    gateway::call_text(&method, &path).await
}

/// 后端就绪状态：渲染层可在启动阶段据此显示提示。
///
/// 返回的不只是「就绪与否」，还有**为什么没就绪** —— 端口冲突的详情
/// （性质、占用者、能否靠结束进程解决）都在 `failure` 里。界面据此决定
/// 是显示「网关启动中」还是给出「结束占用进程 / 更换端口」两个出口。
///
/// 之所以做成可反复查询而不是只发一次事件：事件可能在界面订阅之前就发出去了
/// （窗口还在加载），那时用户只能看到一个灰着的状态灯，不知道发生了什么。
#[tauri::command]
pub async fn backend_status(app: AppHandle, connection: Option<String>) -> Result<Value, String> {
    if crate::remote::remote() { return crate::remote::status(connection.as_deref()).await; }
    let port = gateway::proxy_port();
    let phase = crate::startup::phase();
    let ready = phase == "ready" && backend::is_ready(port).await;
    // 失败详情存在 AppState 里（由 ensure_ready 的失败分支写入）；
    // 端口已被显式指定过（环境变量）时，界面不该再提供「更换端口」——
    // 改设置也不会生效，只会让用户白忙一场
    let failure = app
        .state::<AppState>()
        .backend
        .lock()
        .ok()
        .and_then(|guard| guard.failure.clone());
    Ok(json!({
        "ready": ready,
        "phase": phase,
        "port": port,
        "portFromEnv": gateway::port_from_env().is_some(),
        "failure": failure,
    }))
}

#[tauri::command]
pub async fn wait_for_backend(connection: Option<String>) -> Result<Value, String> {
    if crate::remote::remote() { return crate::remote::ready_target(connection.as_deref()); }
    crate::startup::wait().await?;
    Ok(json!({ "ready": true, "port": gateway::proxy_port() }))
}

/// 请求整进程重启；共享同一次后台清理，失败通过原生提示报告，不重建后端单例。
pub(crate) fn schedule_app_restart(app: &AppHandle) -> Result<crate::exit::Ticket, String> {
    crate::exit::request_restart(app)
}

/// 重启应用（供界面在「结束占用进程」后重试启动，或用户手动触发）。
#[tauri::command]
pub async fn restart_app(app: AppHandle) -> Result<Value, String> {
    let port = gateway::proxy_port();
    schedule_app_restart(&app)?;
    Ok(json!({ "restarting": true, "port": port }))
}

/// 查占用网关端口的进程。
///
/// 端口没被占用（或查不到，例如系统保留段）时 `occupant` 为 null ——
/// 界面据此只给「更换端口」，不显示一个点了必然失败的「结束进程」。
#[tauri::command]
pub async fn port_occupant() -> Result<Value, String> {
    let port = gateway::proxy_port();
    let occupant = backend::occupant_of(port);
    Ok(json!({ "port": port, "occupant": occupant }))
}

/// 结束占用网关端口的进程，并在宽限期内确认端口真的释放。
///
/// 只结束 `port_occupant` 查到的那个 PID（不做按端口号的无差别清理：
/// 端口在两次查询之间易主时，无差别清理会杀掉无辜进程）。
/// 结束前由界面把进程名与路径显示给用户确认。
///
/// 成功后**不自动重启**：调用方（界面）需要先看到结果，再决定是否重启
/// 让网关重新启动（`restart_app`）。
#[tauri::command]
pub async fn end_port_occupant(app: AppHandle) -> Result<Value, String> {
    let port = gateway::proxy_port();
    let Some(occupant) = backend::occupant_of(port) else {
        return Err(format!(
            "端口 {port} 上没有查到监听进程，无法结束。\
             若该端口属于系统保留段，请改用「更换端口」。"
        ));
    };
    // 结束是阻塞的（OpenProcess + TerminateProcess + 等端口释放），
    // 放到阻塞线程池，别占着异步运行时的 worker
    let result = tauri::async_runtime::spawn_blocking(move || {
        let killed = backend::end_occupant(port, &occupant);
        // 无论结束是否成功都探一次端口现状：成功了要确认释放，
        // 失败了要告诉用户「现在端口上是什么情况」
        let release = backend::wait_port_released(port);
        (killed, release)
    })
    .await
    .map_err(|error| format!("结束进程任务失败: {error}"))?;

    let (killed, release) = result;
    // 结束失败（权限不足 / 是系统进程 / 是本程序自己）原样把说明透给界面
    killed.map_err(|conflict| conflict.message)?;
    let released = release.is_ok();
    if released {
        // 端口已释放：**清掉启动失败记录**。那条记录描述的是「启动时端口被占」，
        // 现在占用者已经不在了，留着会让界面一直显示「端口被占用」——
        // 而用户刚结束完进程，看到这个只会以为没生效。
        // 清掉后界面回到「网关启动中…」，如实反映「端口空着、网关还没起来」。
        if let Ok(mut guard) = app.state::<AppState>().backend.lock() {
            guard.failure = None;
        }
    }
    Ok(json!({ "port": port, "released": released }))
}

/// 校验一个端口能否用于监听（「更换端口」在保存前先试）。
///
/// 用真实的 bind 探测，而不是查 netsh 保留段：实测保留段列表里有些端口
/// 照样能绑上，列表既不充分也不必要（详见 port_conflict 模块头）。
/// 返回 `{ ok, message, conflict }` —— 不抛错，因为「端口不可用」是
/// 一种正常结果而非调用失败，界面要拿它的文案直接显示在输入框旁。
#[tauri::command]
pub async fn check_port(port: u16) -> Result<Value, String> {
    if port == 0 {
        return Ok(json!({ "ok": false, "message": "端口号必须在 1-65535 之间" }));
    }
    // 1024 以下的端口在 Windows 上通常需要管理员权限，直接拒绝能省掉
    // 一次「保存成功但重启后起不来」的往返
    if port < 1024 {
        return Ok(json!({
            "ok": false,
            "message": "端口 1-1023 是系统保留范围，普通程序无法监听，请用 1024 以上的端口",
        }));
    }
    let current = gateway::proxy_port();
    if port == current {
        return Ok(json!({ "ok": true, "message": "与当前端口相同，无需重启", "same": true }));
    }
    match crate::server::probe_port(port) {
        Ok(()) => Ok(json!({ "ok": true, "message": format!("端口 {port} 可用") })),
        Err(conflict) => Ok(json!({
            "ok": false,
            "message": conflict.message.clone(),
            "conflict": conflict,
        })),
    }
}

/// 更换网关端口：校验 → 写设置 → 重启应用。
///
/// 校验放在写盘之前，是为了让「端口不可用」被拦在设置文件之外 —— 否则文件里
/// 会留下一个起不来的端口，下次开机照样起不来。
///
/// 端口在服务端 bind 之后就改不了，所以必须重启（见 `schedule_app_restart`）。
#[tauri::command]
pub async fn change_port(app: AppHandle, port: u16) -> Result<Value, String> {
    if port < 1024 {
        return Err("端口 1-1023 是系统保留范围，请用 1024 以上的端口".to_string());
    }
    // 环境变量显式指定端口时，设置文件里的值不会生效 —— 与其静默失败，
    // 不如明确告诉用户该改哪里
    if gateway::port_from_env().is_some() {
        return Err(
            "当前端口由环境变量 AGENT2API_PROXY_PORT 指定，设置里的端口不会生效。\
             请修改该环境变量后重启程序。"
                .to_string(),
        );
    }
    if port == gateway::proxy_port() {
        return Ok(json!({ "changed": false, "port": port }));
    }
    // 真实 bind 探测：不可用就别写盘（详见 check_port 的说明）
    if let Err(conflict) = crate::server::probe_port(port) {
        return Err(conflict.message);
    }

    let mut current = settings::load();
    current.proxy_port = port;
    settings::save(&current)?;

    // 已保存后才申请重启；restarting只表示请求已接收，清理失败由同一原生提示报告。
    schedule_app_restart(&app).map_err(|error| format!("端口设置已保存，但未能申请重启：{error}"))?;
    Ok(json!({ "changed": true, "port": port, "restarting": true }))
}

// ── 局域网访问（issue #48）────────────────────────────────────
// 三条命令支撑设置页的「局域网访问」面板：查管理员注册状态、注册管理员、
// 切换局域网访问。与其它壳命令「只做转发」的取向有一处刻意偏离：注册直接调
// server 库（`access::setup_admin`）而不走 /api/panel/setup —— 那条 HTTP 路径
// 服务 headless 的公开注册页，带着 ALTCHA 人机验证与公开竞争语义；桌面壳是
// 本机受信进程，注册发生在**开启局域网监听之前**，两条路径的威胁模型不同。
// 哈希格式由 `access::hash_password` 收口，两条入口产出互通的凭证。

/// 查面板管理员是否已注册（设置页据此决定「开启局域网访问」要不要先走注册步）。
#[tauri::command]
pub async fn panel_admin_status() -> Result<Value, String> {
    crate::startup::wait().await?;
    Ok(json!({ "registered": crate::server::access::admin_registered() }))
}

/// 注册面板管理员（桌面壳的受信本地路径，见上组说明）。
///
/// 已有管理员时返回 `existed: true` 而不是报错：开启流程只关心「注册完有没有
/// 管理员」，重复注册（两台设备同时走流程之类的竞态）不该让用户看到失败。
#[tauri::command]
pub async fn panel_register(username: String, password: String) -> Result<Value, String> {
    crate::startup::wait().await?;
    let username = username.trim();
    if username.is_empty() || username.chars().count() > 64 {
        return Err("请填写管理员账号（64 字符以内）".to_string());
    }
    if password.len() < 8 {
        return Err("密码至少 8 位".to_string());
    }
    let username = username.to_string();
    // bcrypt 是刻意的慢函数，放阻塞线程池，别占异步 worker
    let hash = tauri::async_runtime::spawn_blocking(move || {
        crate::server::access::hash_password(&password)
    })
    .await
    .map_err(|error| format!("注册任务失败: {error}"))??;

    match crate::server::access::setup_admin(&username, &hash) {
        Ok(true) => {
            crate::server::logging::log(
                "[Security]",
                &format!("✅ 管理员「{username}」注册完成（桌面端）"),
            );
            Ok(json!({ "registered": true }))
        }
        Ok(false) => Ok(json!({ "registered": true, "existed": true })),
        Err(reason) => Err(reason),
    }
}

// ── 本机管理会话 ────────────────────────────────────────────
// 桌面壳始终使用独立会话；网页管理员的注册状态不决定桌面端是否需要登录。

/// 后端与本机会话准备好后返回状态；连接失败原样上报，不能当成未登录。
#[tauri::command]
pub async fn panel_session_status() -> Result<Value, String> {
    crate::startup::wait().await?;
    crate::gateway::call("GET", "/api/session", None).await?;
    Ok(json!({
        "registered": crate::server::access::admin_registered(),
        "authenticated": true,
    }))
}

/// 兼容旧页面的令牌保存入口；网页令牌不再作为本机壳的管理凭证。
#[tauri::command]
pub async fn panel_session_store(
    access_token: String,
    refresh_token: String,
    expires_in: Option<i64>,
) -> Result<Value, String> {
    crate::startup::wait().await?;
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("令牌为空".to_string());
    }
    let _ = expires_in;
    crate::panel_session::ensure_local_access()?;
    Ok(json!({ "saved": true }))
}

/// 撤销本机壳的会话；下一次管理操作会自动建立新的本机会话。
#[tauri::command]
pub async fn panel_session_clear() -> Result<Value, String> {
    crate::startup::wait().await?;
    crate::panel_session::clear();
    Ok(json!({ "cleared": true }))
}

/// 切换局域网访问：校验 →（需要时补首把 Key）→ 写设置 → 重启应用。
///
/// ── 开启前必须有面板管理员 ──────────────────────────────────
/// 监听一出回环，`/api/*` 的安全边界就是「管理员会话或 API Key」；没有管理员
/// 时这个边界不存在（启动期的未注册闸门只兜异常态）。界面流程是「先注册、
/// 后开启」，这里再挡一道防绕过。
///
/// ── 为什么在开启时补一把默认 Key ────────────────────────────
/// 局域网模型调用必须携带启用的 Key；尚未配置时补一把并提示用户。
/// 桌面管理使用独立的本机会话，不依赖这把 Key。
///
/// 重启用 [`schedule_app_restart`]：监听地址在 bind 之后就改不了，
/// 与 `change_port` 同一条铁律。
#[tauri::command]
pub async fn change_lan_access(app: AppHandle, enabled: bool, panel: bool) -> Result<Value, String> {
    crate::startup::wait().await?;
    if enabled && !crate::server::access::admin_registered() {
        return Err("尚未注册面板管理员：请先完成注册再开启网络访问".to_string());
    }
    // 面板托管只在局域网开启时有意义；关闭时一并归位
    let panel = enabled && panel;

    let mut created_key = None;
    if enabled && crate::server::config::current().active_api_keys().is_empty() {
        let entry = crate::server::core::api_keys::add(
            "默认",
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            crate::server::core::api_keys::KeyListModes::default(),
            None,
            None,
            None,
        )
            .map_err(|message| format!("自动创建网关 Key 失败: {message}"))?;
        crate::server::logging::log(
            "[Config]",
            &format!("✅ 已自动创建网关 Key「{}」（网络访问开启流程）", entry.name),
        );
        created_key = Some(entry.public_json());
    }

    let mut current = settings::load();
    current.lan_access = enabled;
    current.lan_panel = panel;
    settings::save(&current)?;

    schedule_app_restart(&app).map_err(|error| format!("网络设置已保存，但未能申请重启：{error}"))?;
    Ok(json!({
        "changed": true,
        "enabled": enabled,
        "panel": panel,
        "restarting": true,
        "createdKey": created_key,
    }))
}

/// 界面直连网关时的管理凭证；模型调用必须另外选择并携带模型 Key。
#[tauri::command]
pub async fn direct_credentials(connection: Option<String>, base: Option<String>, refresh: Option<bool>) -> Result<Value, String> {
    if crate::remote::remote() {
        return crate::remote::direct(connection.as_deref(), base.as_deref(), refresh.unwrap_or(false)).await;
    }
    crate::startup::wait().await?;
    Ok(Value::Object(crate::panel_session::credential_headers()?))
}

/// 本机在局域网里的地址（给「局域网访问」面板显示 `http://<IP>:<端口>/v1` 用）。
///
/// UDP connect 不发任何包，只是让内核按路由表选出默认出口的源地址 —— 机器
/// 有多块网卡时它就是「别人最可能访问到的那块」。拿不到（没有网络 / 只有
/// 回环）返回 null：这不是调用失败，界面按「查不到地址」显示，不弹错误。
#[tauri::command]
pub fn local_ip() -> Result<Option<String>, String> {
    let socket = match std::net::UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => socket,
        Err(_) => return Ok(None),
    };
    if socket.connect("8.8.8.8:80").is_err() {
        return Ok(None);
    }
    Ok(socket
        .local_addr()
        .ok()
        .map(|addr| addr.ip().to_string())
        .filter(|ip| ip != "0.0.0.0" && ip != "127.0.0.1"))
}
