pub(crate) mod backup;
pub(crate) mod client_agents;
pub(crate) mod client_collectors;
pub(crate) mod client_collectors_sync;
pub(crate) mod client_proxies;
pub(crate) mod client_tools;
pub(crate) mod desktop_launch;
mod store;
pub(crate) mod stream;
mod transport;

use serde_json::{json, Value};
pub use store::{
    client_update_channels, client_update_proxy, client_update_schedule, initialize, page, remote,
    session_revision, set_client_update_channels, set_client_update_proxy,
    set_client_update_schedule, set_client_version, CLIENT_UPDATE_MAX_INTERVAL,
    CLIENT_UPDATE_MIN_INTERVAL,
};
use tauri::{AppHandle, Emitter, Manager};

// 远端窗口只运行安装包自带的页面，不把文件、安装器或本机免密管理能力授予远端模式。
pub fn guard<F>(
    handler: F,
) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static
where
    F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static,
{
    move |invoke| {
        if remote()
            && !matches!(
                invoke.message.command(),
                "server_action"
                    | "api_request"
                    | "api_request_text"
                    | "remote_stream_open"
                    | "remote_stream_read"
                    | "remote_stream_close"
                    | "export_accounts"
                    | "export_account_files"
                    | "export_database"
                    | "import_database"
                    | "direct_credentials"
                    | "backend_status"
                    | "wait_for_backend"
                    | "set_ui_locale"
                    | "set_window_theme"
                    | "set_zoom"
                    | "window_ready"
                    | "window_minimize"
                    | "window_toggle_maximize"
                    | "window_close"
                    | "window_is_maximized"
                    | "window_is_hidden"
                    | "get_app_settings"
                    | "save_app_settings"
                    | "get_graphics_settings"
                    | "take_update_check_request"
                    | "take_deep_link_imports"
                    | "open_release_page"
                    | "client_update_status"
                    | "client_update_check"
                    | "client_update_get_channels"
                    | "client_update_set_channels"
                    | "client_update_get_schedule"
                    | "client_update_set_schedule"
                    | "client_update_get_proxy"
                    | "client_update_set_proxy"
                    | "client_update_download"
                    | "client_update_progress"
                    | "client_update_cancel"
                    | "client_run_installer"
                    | "update_install_preflight"
                    | "open_update_download_dir"
                    | "pick_desktop_client"
                    | "read_local_desktop_credentials"
                    | "pick_agent_config_file"
                    | "pick_folder"
                    | "sync_branding_title"
                    | "start_login"
                    | "open_managed_login"
                    | "start_autoclaw_oauth_login"
                    | "login_state"
                    | "cancel_login"
                    | "float_island_show"
                    | "float_island_hide"
                    | "float_island_toggle"
                    | "float_island_is_visible"
                    | "float_island_set_bounds"
                    | "float_island_set_hitbox"
                    | "float_island_open_main"
                    | "float_island_open_web"
            )
        {
            invoke.resolver.reject("此操作仅适用于本机网关");
            return true;
        }
        handler(invoke)
    }
}

pub async fn desktop_launch_remote(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    transport::desktop_launch_server_call(
        connection.ok_or("缺少服务器标识，请重新打开页面")?,
        method,
        path,
        body,
    )
    .await
}

pub async fn request(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
    model_key: Option<&str>,
    text: bool,
) -> Result<Value, String> {
    transport::request(
        connection.ok_or("缺少服务器标识，请重新打开页面")?,
        method,
        path,
        body,
        model_key,
        text,
    )
    .await
}

pub async fn request_without_auth_replay(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_secs: u64,
) -> Result<Value, String> {
    transport::request_with_timeout(
        connection.ok_or("缺少服务器标识，请重新打开页面")?,
        method,
        path,
        body,
        timeout_secs,
        false,
    )
    .await
}

pub async fn ensure_session(connection: Option<&str>) -> Result<(), String> {
    transport::ensure_session(connection.ok_or("缺少服务器标识，请重新打开页面")?).await
}

pub fn check_connection(connection: Option<&str>) -> Result<(), String> {
    store::check(connection)
}

pub fn base_url(connection: Option<&str>) -> Result<String, String> {
    store::base_for_connection(connection)
}
pub async fn direct(
    connection: Option<&str>,
    base: Option<&str>,
    refresh: bool,
) -> Result<Value, String> {
    transport::direct(connection.unwrap_or(""), base.unwrap_or(""), refresh).await
}

pub fn ready_target(connection: Option<&str>) -> Result<Value, String> {
    let (p, _, c) = store::current(connection)?;
    if c.is_none() {
        return Err("需要登录远端服务器".into());
    }
    Ok(json!({"ready":true,"base":p.base}))
}

pub async fn status(connection: Option<&str>) -> Result<Value, String> {
    let (p, conn, c) = store::current(connection)?;
    let (phase, detail, metrics) = if c.is_none() {
        let probe = transport::probe(&p.base, &p.entry_path).await;
        store::check(Some(&conn))?;
        match probe {
            Err(e) => ("offline", Some(e), Value::Null),
            Ok(probe) => ("login", None, probe),
        }
    } else {
        // 已持有凭据时将健康探活与鉴权确认并行发送，减少远端往返耗时。
        let (probe, auth) = tokio::join!(transport::probe(&p.base, &p.entry_path), transport::check_auth(&conn));
        store::check(Some(&conn))?;
        match probe {
            Err(e) => ("offline", Some(e), Value::Null),
            Ok(probe) => match auth {
                Ok(_) => ("ready", None, probe),
                Err(e) => {
                    let (_, _, c) = store::current(Some(&conn))?;
                    (if c.is_none() { "login" } else { "error" }, Some(e), probe)
                }
            },
        }
    };
    Ok(json!({"base":p.base,"phase":phase,"ready":phase=="ready","detail":detail,"probe":metrics}))
}

#[tauri::command]
pub async fn server_action(
    app: AppHandle,
    action: String,
    input: Value,
    connection: Option<String>,
) -> Result<Value, String> {
    let conn = connection.as_deref();
    let id = input["id"].as_str();
    let text = |key: &str| {
        input[key]
            .as_str()
            .ok_or_else(|| format!("缺少参数：{key}"))
    };
    store::check(conn)?;
    match action.as_str() {
        "state" => store::snapshot(),
        "challenge" => transport::challenge(conn).await,
        "probe" => transport::probe(text("base")?, input["entryPath"].as_str().unwrap_or("")).await,
        "save" => store::change(|s| {
            s.check(conn)?;
            let id = s.save(
                id,
                input["name"].as_str().unwrap_or(""),
                text("base")?,
                input["entryPath"].as_str().unwrap_or(""),
            )?;
            Ok(json!({"id":id,"state":s.public(),"page":s.page()}))
        }),
        "syncEntry" => store::change(|s| {
            s.check(conn)?;
            s.sync_active_entry(input["entryPath"].as_str().unwrap_or(""))
        }),
        "delete" => store::change(|s| {
            s.check(conn)?;
            s.remove(text("id")?)?;
            Ok(s.public())
        }),
        "prefs" => store::change(|s| {
            s.check(conn)?;
            s.prefs(
                input["autoConnectLast"].as_bool().ok_or("启动偏好无效")?,
                input["rememberRemoteSession"]
                    .as_bool()
                    .ok_or("登录偏好无效")?,
            )?;
            Ok(s.public())
        }),
        "select" => {
            let target = text("id")?;
            let base = if target != store::LOCAL {
                let (base, entry_path) = store::base_and_entry_of(target)?;
                let url = url::Url::parse(&base).map_err(|_| "服务器地址无效")?;
                let loopback = match url.host() {
                    Some(url::Host::Domain(name)) => name == "localhost",
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    _ => false,
                };
                if loopback
                    && crate::backend::running_port(&app.state::<crate::state::AppState>())
                        .is_some_and(|port| Some(port) == url.port_or_known_default())
                {
                    return Err("这是当前本机网关，请使用列表中的本机服务".into());
                }
                transport::probe(&base, &entry_path).await?;
                Some(base)
            } else {
                None
            };
            let (restart, page, before) = store::change(|s| {
                s.check(conn)?;
                if let Some(base) = &base {
                    if s.base(target)? != base {
                        return Err("服务器地址已变化".into());
                    }
                }
                let before = s.clone();
                let restart = s.select(target, input["remove"].as_str())?;
                Ok((restart, s.page(), before))
            })?;
            stream::clear();
            crate::login::abort_active_for_session_change(&app);
            if restart {
                let result = match crate::commands::schedule_app_restart(&app) {
                    Ok(ticket) => ticket.wait().await.map(|_| ()),
                    Err(e) => Err(e),
                };
                if let Err(error) = result {
                    store::change(|s| {
                        *s = before;
                        Ok(())
                    })?;
                    return Err(error);
                }
            } else {
                crate::float_island::on_remote_server_changed(&app);
            }
            Ok(json!({"restart":restart,"page":page}))
        }
        "login" | "setup" | "key" | "exchange" | "logout" => {
            let conn = conn.ok_or("仅适用于远端服务器")?;
            if action == "logout" {
                transport::logout(conn).await?;
            } else {
                transport::login(conn, &action, &input).await?;
                client_collectors_sync::wake();
            }
            stream::clear();
            crate::login::abort_active_for_session_change(&app);
            let _ = app.emit("management-session-changed", ());
            store::snapshot()
        }
        "oauthStart" | "oauthPoll" => {
            let res = transport::oauth(
                conn.ok_or("仅适用于远端服务器")?,
                &input,
                action == "oauthPoll",
            )
            .await?;
            if action == "oauthPoll" {
                client_collectors_sync::wake();
            }
            Ok(res)
        }
        _ => Err("未知的服务器操作".into()),
    }
}
pub fn title(app: &AppHandle, connection: Option<&str>) -> Result<(), String> {
    let (p, _, _) = store::current(connection)?;
    if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
        w.set_title(&format!(
            "{}Agent2API · {}",
            if cfg!(debug_assertions) { "[Dev] " } else { "" },
            if p.name.is_empty() { p.base } else { p.name }
        ))
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}
