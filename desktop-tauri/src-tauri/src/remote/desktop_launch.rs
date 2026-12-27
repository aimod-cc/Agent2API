//! 远端模式下的本机客户端切号引擎（Windows 桌面壳侧）。
//!
//! 职责边界：
//! - 账号资格校验、令牌续期与凭证方案生成全部在云端完成（经 `remote-{spec,check,prepare}`）；
//! - 客户端路径检测、签名/产物校验、本地配置读取、加密备份日志、写入凭据与进程热切/重启全部在本机执行；
//! - 不启动本机网关、不触碰本机 `agent2api.db`、绝不向前端 WebView 暴露任何原始凭据。

#[path = "desktop_launch_worker.rs"]
mod worker;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio::time::Instant;

use agent2api_server::server::core::agents::files::write_atomic;
use agent2api_server::server::core::plugin_host::desktop_launch_local as local;

use super::{client_proxies, store, transport};

type LocalSettingsMap = BTreeMap<String, BTreeMap<String, local::Setting>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntentInput {
    intent: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RetryStartInput {
    intent: String,
    #[serde(default)]
    restart_confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConfirmInput {
    intent: String,
    confirmed: bool,
    #[serde(default)]
    restart_confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigureInput {
    selection: local::Selection,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    args: Option<String>,
    revision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemotePrepareSelection {
    provider: String,
    account: String,
    client: String,
    #[serde(default)]
    use_proxy: Option<bool>,
    #[serde(default)]
    local_proxy_id: Option<String>,
    #[serde(default)]
    save_local_proxy: bool,
    #[serde(default)]
    account_name: Option<String>,
    #[serde(default)]
    mode: local::LaunchMode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryInput {
    backup: String,
}

pub(super) struct OpState {
    pub phase: &'static str,
    pub message: String,
    pub confirmed: bool,
    pub worker: bool,
    pub committed: bool,
    pub started: bool,
    pub restored: bool,
    pub client_running: bool,
    pub backup: Option<String>,
    pub error: bool,
}

pub(super) struct RemoteOperation {
    pub id: String,
    pub connection: String,
    pub server_id: String,
    pub server_name: String,
    pub provider: String,
    pub account: String,
    pub account_name: String,
    pub client: local::Client,
    pub package: Value,
    pub executable: PathBuf,
    pub targets: Arc<BTreeMap<String, local::Target>>,
    pub setting: local::Setting,
    pub launch_args: Vec<String>,
    pub mode: local::LaunchMode,
    pub isolated: Option<local::IsolatedProfile>,
    pub restart: bool,
    pub hot_switch: bool,
    pub initial_running: bool,
    pub proxy_id: Option<String>,
    pub proxy_explicit: bool,
    pub proxy: local::LaunchProxyState,
    pub warnings: Vec<local::LaunchWarning>,
    pub pending_backup: Option<String>,
    pub cancel: local::CancellationToken,
    pub deadline: Instant,
    pub state: Mutex<OpState>,
    pub changed: Notify,
    pub recovery_only: bool,
}

impl RemoteOperation {
    pub(super) fn check(&self) -> Result<(), String> {
        store::check(Some(&self.connection))?;
        if self.cancel.is_cancelled() {
            return Err("本次启动已取消".into());
        }
        if Instant::now() >= self.deadline {
            return Err("本次启动确认已过期".into());
        }
        if read_local_setting(&self.provider, &self.client.id)? != self.setting {
            return Err("本机客户端设置已变化，请重新确认".into());
        }
        local::identity(&self.client, &self.executable)
    }

    pub(super) fn check_proxy(&self) -> Result<(), String> {
        if self.proxy.enabled && !self.proxy.available {
            return Err(self
                .proxy
                .error
                .clone()
                .unwrap_or_else(|| "当前本机代理不可用，无法带代理启动".into()));
        }
        if let Some(expected) = &self.proxy.resolved {
            let proxy_id = self
                .proxy_id
                .as_deref()
                .ok_or_else(|| "本机代理配置已变化，请重新确认".to_string())?;
            let resolution = client_proxies::resolve_launch_proxy(proxy_id, true);
            local::reverify_resolution(Some(resolution), expected)?;
        }
        Ok(())
    }

    pub(super) fn public(&self) -> Value {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let resources = if self.mode == local::LaunchMode::RestartOnly {
            Vec::new()
        } else if let Some(profile) = &self.isolated {
            vec![json!({
                "id": "oauth",
                "label": "独立窗口登录凭证",
                "location": profile.token_path.display().to_string(),
            })]
        } else {
            self.client
                .resources
                .iter()
                .map(|resource| {
                    json!({
                        "id": resource.id,
                        "label": resource.label,
                        "location": self.targets.get(&resource.id).map(local::Target::display),
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut proxy_json = self.proxy.to_json();
        if let Some(object) = proxy_json.as_object_mut() {
            object.insert(
                "proxyId".to_string(),
                json!(self.proxy_id.as_deref().unwrap_or("")),
            );
        }
        let is_isolated = self.mode == local::LaunchMode::IsolatedInstance;
        json!({
            "intent": self.id,
            "provider": self.provider,
            "account": self.account,
            "client": { "id": self.client.id, "label": self.client.label },
            "mode": self.mode,
            "phase": state.phase,
            "message": state.message,
            "error": state.error,
            "committed": state.committed,
            "started": state.started,
            "restored": state.restored,
            "running": state.client_running,
            "requiresRestart": self.restart,
            "hotSwitch": self.hot_switch,
            "switchOnly": self.client.switch_only,
            "proxy": proxy_json,
            "warnings": self.warnings,
            "executable": self.executable.display().to_string(),
            "package": self.package,
            "resources": resources,
            "backup": state.backup,
            "pendingBackup": self.pending_backup,
            "remainingMs": self.deadline.saturating_duration_since(Instant::now()).as_millis() as u64,
            "canRestore": !is_isolated
                && self.mode != local::LaunchMode::RestartOnly
                && (state.backup.is_some() || self.pending_backup.is_some())
                && !state.restored
                && !state.worker,
            "canRetryStart": !is_isolated
                && !self.client.switch_only
                && self.mode != local::LaunchMode::SwitchOnly
                && self.mode != local::LaunchMode::RestartOnly
                && state.committed
                && !state.started
                && !state.restored
                && !state.worker,
        })
    }

    pub(super) fn finish(&self, phase: &'static str, message: impl Into<String>, error: bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.phase = phase;
        state.message = message.into();
        state.error = error;
        state.worker = false;
        drop(state);
        self.changed.notify_waiters();
    }
}

fn table() -> &'static Mutex<HashMap<String, Arc<RemoteOperation>>> {
    static TABLE: OnceLock<Mutex<HashMap<String, Arc<RemoteOperation>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn settings_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn settings_file() -> PathBuf {
    crate::gateway::config_dir().join("desktop-clients.json")
}

fn read_all_local_settings() -> Result<LocalSettingsMap, String> {
    let path = settings_file();
    match fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| "本机客户端设置格式无效".to_string())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(LocalSettingsMap::new()),
        Err(_) => Err("本机客户端设置不可读".into()),
    }
}

pub(super) fn read_local_setting(provider: &str, client: &str) -> Result<local::Setting, String> {
    let _guard = settings_lock()
        .lock()
        .map_err(|_| "本机客户端设置状态不可用")?;
    let map = read_all_local_settings()?;
    Ok(map
        .get(provider)
        .and_then(|clients| clients.get(client))
        .cloned()
        .unwrap_or_default())
}

fn save_local_setting(
    provider: &str,
    client: &str,
    next: local::Setting,
    expected: &local::Setting,
) -> Result<(), String> {
    let _guard = settings_lock()
        .lock()
        .map_err(|_| "本机客户端设置状态不可用")?;
    let mut map = read_all_local_settings()?;
    let current = map
        .get(provider)
        .and_then(|clients| clients.get(client))
        .cloned()
        .unwrap_or_default();
    if &current != expected {
        return Err("本机客户端设置已变化，请重新确认".into());
    }
    map.entry(provider.into())
        .or_default()
        .insert(client.into(), next);
    let bytes = serde_json::to_vec_pretty(&map).map_err(|_| "本机客户端设置无法编码")?;
    if bytes.len() > 256 * 1024 {
        return Err("本机客户端设置过多".into());
    }
    let path = settings_file();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| "无法创建本机配置目录")?;
    }
    write_atomic(&path, &bytes)
}

pub(super) fn find(conn: &str, intent: &str) -> Result<Arc<RemoteOperation>, String> {
    let op = table()
        .lock()
        .map_err(|_| "本机启动状态不可用")?
        .get(intent)
        .cloned()
        .ok_or("本次启动状态不存在或已过期")?;
    if op.connection != conn {
        return Err("服务器连接已变化，本次切号已失效".into());
    }
    store::check(Some(conn))?;
    Ok(op)
}

fn insert(op: Arc<RemoteOperation>) -> Result<(), String> {
    let mut entries = table().lock().map_err(|_| "本机启动状态不可用")?;
    entries.retain(|_, item| {
        item.state
            .lock()
            .map(|state| state.worker || Instant::now() < item.deadline + Duration::from_secs(900))
            .unwrap_or(true)
    });
    if entries.len() >= 64 {
        return Err("本机启动操作较多，请稍后重试".into());
    }
    entries.insert(op.id.clone(), op);
    Ok(())
}

fn backup_running(id: &str) -> bool {
    table()
        .lock()
        .map(|entries| {
            entries.values().any(|item| {
                item.state
                    .lock()
                    .map(|state| {
                        state.worker
                            && (state.backup.as_deref() == Some(id)
                                || item.pending_backup.as_deref() == Some(id))
                    })
                    .unwrap_or(true)
            })
        })
        .unwrap_or(true)
}

fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::getrandom(&mut bytes).map_err(|_| "本机启动标识生成失败")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn parse_body<T: for<'de> Deserialize<'de>>(body: Option<&Value>) -> Result<T, String> {
    let value = body.ok_or("本机启动请求为空")?;
    serde_json::from_value(value.clone()).map_err(|_| "本机启动请求字段无效".into())
}

fn validate_client_decl(raw: &Value) -> Result<local::Client, String> {
    let client: local::Client =
        serde_json::from_value(raw.clone()).map_err(|_| "远端返回的客户端声明格式无效")?;
    // 严格复用本机声明校验规则：防止任何未授权目录、非法可执行名或越权资源
    local::Declaration {
        version: 1,
        clients: vec![client.clone()],
    }
    .validate()?;
    Ok(client)
}

fn parse_remote_warnings(raw: Option<&Value>) -> Vec<local::LaunchWarning> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for item in items.iter().take(8) {
        let Ok(warning) = serde_json::from_value::<local::LaunchWarning>(item.clone()) else {
            continue;
        };
        let code_ok = !warning.code.is_empty()
            && warning.code.len() <= 64
            && warning
                .code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
        let message_ok = local::text(&warning.message, 512);
        let action_ok = warning
            .action
            .as_deref()
            .is_none_or(|action| action == "relogin");
        if code_ok && message_ok && action_ok {
            warnings.push(warning);
        }
    }
    warnings
}

fn valid_parts(provider: &str, client: &str, account: &str) -> Result<(), String> {
    if !local::identifier(provider)
        || !local::identifier(client)
        || !local::text(account, 512)
    {
        return Err("本机启动选择无效".into());
    }
    Ok(())
}

fn local_platform() -> Option<&'static str> {
    if cfg!(windows) {
        Some("windows")
    } else if cfg!(target_os = "linux") {
        Some("linux")
    } else {
        None
    }
}

pub async fn handle(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let conn = connection.ok_or("缺少服务器标识，请重新打开页面")?;
    store::check(Some(conn))?;
    let (route, query) = match path.split_once('?') {
        Some((route, query)) => (route, Some(query)),
        None => (path, None),
    };
    if method == "GET" && route == "/api/plugins/desktop-launch/active" {
        let (active, isolated_map) = tokio::task::spawn_blocking(|| {
            (
                local::detect_local_active_emails(),
                local::running_isolated_accounts_for("antigravity"),
            )
        })
        .await
        .map_err(|_| "本机登录状态读取中断")?;
        let items: Vec<Value> = active
            .into_iter()
            .map(|(client, email)| json!({ "client": client, "email": email }))
            .collect();
        let mut isolated: Vec<Value> = Vec::new();
        for (account, clients) in isolated_map {
            for item in clients {
                isolated.push(json!({
                    "account": account,
                    "client": item.client,
                    "label": item.label,
                }));
            }
        }
        return Ok(json!({ "active": items, "isolated": isolated }));
    }
    let Some(_) = local_platform() else {
        return Err("本机切号仅在 Windows 或 Linux 桌面端可用".into());
    };
    match (method, route) {
        ("GET", "/api/plugins/desktop-launch/pending") => pending(conn).await,
        ("POST", "/api/plugins/desktop-launch/recovery-prepare") => {
            let input: RecoveryInput = parse_body(body)?;
            recovery_prepare(conn, input.backup).await
        }
        ("POST", "/api/plugins/desktop-launch/settings") => {
            let selection: local::Selection = parse_body(body)?;
            settings(conn, selection).await
        }
        ("PATCH", "/api/plugins/desktop-launch/settings") => {
            let input: ConfigureInput = parse_body(body)?;
            configure(conn, input.selection, input.path, input.args, &input.revision).await
        }
        ("POST", "/api/plugins/desktop-launch/prepare") => {
            let selection: RemotePrepareSelection = parse_body(body)?;
            prepare(conn, selection).await
        }
        ("POST", "/api/plugins/desktop-launch/confirm") => {
            let input: ConfirmInput = parse_body(body)?;
            if !input.confirmed {
                return Err("请确认本次切换凭证并启动客户端".into());
            }
            confirm(conn, &input.intent, input.restart_confirmed)
        }
        ("GET", "/api/plugins/desktop-launch/status") => {
            let intent = query
                .and_then(|q| {
                    url::form_urlencoded::parse(q.as_bytes())
                        .find(|(k, _)| k == "intent")
                        .map(|(_, v)| v.into_owned())
                })
                .ok_or("缺少本机启动标识")?;
            Ok(find(conn, &intent)?.public())
        }
        ("POST", "/api/plugins/desktop-launch/cancel") => {
            let input: IntentInput = parse_body(body)?;
            cancel(conn, &input.intent)
        }
        ("POST", "/api/plugins/desktop-launch/retry-start") => {
            let input: RetryStartInput = parse_body(body)?;
            worker::retry_start(conn, &input.intent, input.restart_confirmed).await
        }
        ("POST", "/api/plugins/desktop-launch/restore") => {
            let input: ConfirmInput = parse_body(body)?;
            worker::restore(conn, &input.intent, input.confirmed).await
        }
        ("POST", "/api/plugins/desktop-launch/isolated/close") => {
            let selection: local::Selection = parse_body(body)?;
            isolated_control(conn, selection, false).await
        }
        ("POST", "/api/plugins/desktop-launch/isolated/focus") => {
            let selection: local::Selection = parse_body(body)?;
            isolated_control(conn, selection, true).await
        }
        _ => Err("不支持的本机切号请求".into()),
    }
}

async fn fetch_remote_spec(
    conn: &str,
    provider: &str,
    client: &str,
) -> Result<(local::Client, Value), String> {
    let data = transport::desktop_launch_call(
        conn,
        "/api/plugins/desktop-launch/remote-spec",
        &json!({ "provider": provider, "client": client }),
        20,
    )
    .await?;
    let client_decl = validate_client_decl(&data["client"])?;
    if client_decl.id != client {
        return Err("远端返回的客户端声明与选择不符".into());
    }
    if local_platform().is_none_or(|platform| client_decl.platform != platform) {
        return Err("当前本机操作系统不支持该客户端".into());
    }
    Ok((client_decl, data["package"].clone()))
}

async fn settings(conn: &str, selection: local::Selection) -> Result<Value, String> {
    valid_parts(&selection.provider, &selection.client, &selection.account)?;
    let (client_decl, package) = fetch_remote_spec(conn, &selection.provider, &selection.client).await?;
    let setting = read_local_setting(&selection.provider, &selection.client)?;
    let isolated_supported = local::isolated_supported(&selection.provider, &client_decl);
    let isolated_profile = if isolated_supported {
        local::isolated_profile_for(&selection.provider, &client_decl.id, &selection.account).ok()
    } else {
        None
    };
    let client_for_probe = client_decl.clone();
    let configured = setting.path.clone();
    let (detected, isolated_running) = tokio::task::spawn_blocking(move || {
        let detected = local::detect(&client_for_probe, &configured);
        let isolated_running = match (&detected, &isolated_profile) {
            (Ok(Some(exe)), Some(profile)) => {
                local::running_isolated(exe, &profile.user_data_dir).unwrap_or(false)
            }
            _ => false,
        };
        (detected, isolated_running)
    })
    .await
    .map_err(|_| "客户端位置检查中断")?;
    store::check(Some(conn))?;
    Ok(json!({
        "provider": selection.provider,
        "client": client_decl.id,
        "path": setting.path,
        "args": if client_decl.switch_only { "" } else { setting.args.as_str() },
        "switchOnly": client_decl.switch_only,
        "isolatedSupported": isolated_supported,
        "isolatedRunning": isolated_running,
        "detected": detected.as_ref().ok().and_then(|p| p.as_ref()).map(|p| p.display().to_string()),
        "error": detected.err(),
        "revision": local::revision(&package, &setting),
        "permission": "per_operation_confirmation",
    }))
}

async fn isolated_control(
    conn: &str,
    selection: local::Selection,
    focus_only: bool,
) -> Result<Value, String> {
    valid_parts(&selection.provider, &selection.client, &selection.account)?;
    let (client_decl, _) = fetch_remote_spec(conn, &selection.provider, &selection.client).await?;
    if !local::isolated_supported(&selection.provider, &client_decl) {
        return Err("当前客户端暂不支持独立窗口多开".into());
    }
    let setting = read_local_setting(&selection.provider, &client_decl.id)?;
    let provider = selection.provider;
    let account = selection.account;
    let override_path = setting.path;
    let res = tokio::task::spawn_blocking(move || {
        let executable =
            local::detect(&client_decl, &override_path)?.ok_or("没有找到本机客户端程序")?;
        if focus_only {
            local::focus_isolated_instance(&executable, &provider, &client_decl.id, &account)
        } else {
            local::close_isolated_instance(&executable, &provider, &client_decl.id, &account)
        }
    })
    .await
    .map_err(|_| "独立窗口操作中断")??;
    store::check(Some(conn))?;
    Ok(res)
}

async fn configure(
    conn: &str,
    selection: local::Selection,
    path: Option<String>,
    args: Option<String>,
    revision: &str,
) -> Result<Value, String> {
    valid_parts(&selection.provider, &selection.client, &selection.account)?;
    let (client_decl, package) = fetch_remote_spec(conn, &selection.provider, &selection.client).await?;
    let previous = read_local_setting(&selection.provider, &selection.client)?;
    if local::revision(&package, &previous) != revision {
        return Err("插件或客户端设置已变化，请重新读取".into());
    }
    let path_supplied = path.is_some();
    let mut next_path = path.unwrap_or_else(|| previous.path.clone());
    let next_args = if client_decl.switch_only {
        if args.as_deref().is_some_and(|value| !value.trim().is_empty()) {
            return Err("当前客户端不支持配置启动参数".into());
        }
        String::new()
    } else {
        args.map(|value| value.trim().to_string())
            .unwrap_or_else(|| previous.args.clone())
    };
    if next_path.len() > 2048 {
        return Err("本机客户端路径无效".into());
    }
    local::parse_args(&next_args)?;
    if !next_path.is_empty() && (path_supplied || next_path != previous.path) {
        let client_for_check = client_decl.clone();
        let candidate = next_path.clone();
        let resolved = tokio::task::spawn_blocking(move || local::resolve_override(&client_for_check, &candidate))
            .await
            .map_err(|_| "程序路径检查中断")??;
        next_path = resolved.display().to_string();
    }
    store::check(Some(conn))?;
    save_local_setting(
        &selection.provider,
        &selection.client,
        local::Setting {
            path: next_path,
            args: next_args,
        },
        &previous,
    )?;
    settings(conn, selection).await
}

async fn prepare(conn: &str, selection: RemotePrepareSelection) -> Result<Value, String> {
    valid_parts(&selection.provider, &selection.client, &selection.account)?;
    let (profile, _, _) = store::current(Some(conn))?;
    let server_id = profile.id;
    let server_name = if profile.name.trim().is_empty() {
        profile.base
    } else {
        profile.name
    };
    let account_name: String = selection
        .account_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&selection.account)
        .chars()
        .take(128)
        .collect();
    let (client_decl, package, warnings) = if selection.mode == local::LaunchMode::RestartOnly {
        let (client_decl, package) =
            fetch_remote_spec(conn, &selection.provider, &selection.client).await?;
        (client_decl, package, Vec::new())
    } else {
        let checked = transport::desktop_launch_call(
            conn,
            "/api/plugins/desktop-launch/remote-check",
            &json!({
                "provider": selection.provider,
                "account": selection.account,
                "client": selection.client,
            }),
            30,
        )
        .await?;
        let client_decl = validate_client_decl(&checked["client"])?;
        if client_decl.id != selection.client {
            return Err("远端返回的客户端声明与选择不符".into());
        }
        if local_platform().is_none_or(|platform| client_decl.platform != platform) {
            return Err("当前本机操作系统不支持该客户端".into());
        }
        if checked["available"] != true {
            let reason = checked["reason"]
                .as_str()
                .filter(|value| !value.is_empty())
                .unwrap_or("该账号没有可切换的完整凭证");
            return Err(reason.into());
        }
        let warnings = parse_remote_warnings(checked.get("warnings"));
        (client_decl, checked["package"].clone(), warnings)
    };

    let mode = if client_decl.switch_only {
        if matches!(
            selection.mode,
            local::LaunchMode::RestartOnly | local::LaunchMode::IsolatedInstance
        ) {
            return Err("当前客户端不支持此操作方式，仅支持更换凭证".into());
        }
        local::LaunchMode::SwitchOnly
    } else {
        selection.mode
    };
    let isolated_profile = if mode == local::LaunchMode::IsolatedInstance {
        if !local::isolated_supported(&selection.provider, &client_decl) {
            return Err("当前客户端暂不支持独立窗口多开".into());
        }
        Some(local::isolated_profile_for(
            &selection.provider,
            &client_decl.id,
            &selection.account,
        )?)
    } else {
        None
    };
    let proxy_supported = mode != local::LaunchMode::SwitchOnly && client_decl.proxy_launch.is_some();
    let explicit_proxy_id = selection.local_proxy_id.as_deref().map(str::trim);
    if !proxy_supported
        && mode != local::LaunchMode::SwitchOnly
        && (selection.use_proxy == Some(true)
            || explicit_proxy_id.is_some_and(|id| !id.is_empty()))
    {
        return Err("当前客户端不支持使用代理启动".into());
    }
    let selected_proxy_id = if mode == local::LaunchMode::SwitchOnly || !proxy_supported {
        None
    } else {
        match explicit_proxy_id {
            Some("") => None,
            Some(id) => {
                if id.len() > 128 || id.chars().any(char::is_control) {
                    return Err("本机代理标识无效".into());
                }
                Some(id.to_string())
            }
            None => client_proxies::get_launch_binding(
                &server_id,
                &selection.provider,
                &selection.account,
                &client_decl.id,
            ),
        }
    };
    let requested_use_proxy = if mode == local::LaunchMode::SwitchOnly {
        None
    } else if selected_proxy_id.is_some() {
        Some(selection.use_proxy.unwrap_or(true))
    } else {
        Some(false)
    };
    let setting = read_local_setting(&selection.provider, &client_decl.id)?;
    let launch_args = if client_decl.switch_only || mode == local::LaunchMode::SwitchOnly {
        Vec::new()
    } else {
        local::parse_args(&setting.args)?
    };
    let launch_args_for_probe = launch_args.clone();
    let client_for_probe = client_decl.clone();
    let override_path = setting.path.clone();
    let selected_proxy_id_for_probe = selected_proxy_id.clone();
    let isolated_for_probe = isolated_profile.clone();

    let (executable, targets, running, hot_switch, proxy_state, pending) =
        tokio::task::spawn_blocking(move || {
            let proxy_state = if mode == local::LaunchMode::SwitchOnly || !proxy_supported {
                local::LaunchProxyState::disabled()
            } else if let Some(ref proxy_id) = selected_proxy_id_for_probe {
                let resolution = client_proxies::resolve_launch_proxy(proxy_id, true);
                local::prepare_state_from_resolution(true, Some(resolution), requested_use_proxy)?
            } else {
                local::prepare_state_from_resolution(true, None, requested_use_proxy)?
            };
            let executable = local::detect(&client_for_probe, &override_path)?
                .ok_or("没有找到本机客户端，请先选择程序位置")?;
            let targets = if matches!(
                mode,
                local::LaunchMode::RestartOnly | local::LaunchMode::IsolatedInstance
            ) {
                BTreeMap::new()
            } else {
                let targets = local::targets(&client_for_probe, &executable)?;
                for target in targets.values() {
                    target.probe()?;
                }
                targets
            };
            let running = if let Some(profile) = &isolated_for_probe {
                local::running_isolated(&executable, &profile.user_data_dir)?
            } else {
                local::running(&executable, client_for_probe.switch_only)?
            };
            let hot_switch = if mode == local::LaunchMode::SwitchAndRestart
                && running
                && !client_for_probe.switch_only
                && proxy_state.resolved.is_none()
            {
                local::hot_switch_targets(&executable, client_for_probe.hot_switch.as_ref())?
                    .is_some()
                    && local::running_has_args(&executable, &launch_args_for_probe)?
            } else {
                false
            };
            let pending = if matches!(
                mode,
                local::LaunchMode::RestartOnly | local::LaunchMode::IsolatedInstance
            ) {
                None
            } else {
                local::Journal::pending(&executable, &targets)?
            };
            Ok::<_, String>((executable, targets, running, hot_switch, proxy_state, pending))
        })
        .await
        .map_err(|_| "本机客户端检查中断")??;

    store::check(Some(conn))?;
    if selection.save_local_proxy
        && proxy_supported
        && mode != local::LaunchMode::SwitchOnly
        && (selected_proxy_id.is_none() || (proxy_state.enabled && proxy_state.available))
    {
        let _ = client_proxies::save_launch_binding(
            &server_id,
            &server_name,
            &selection.provider,
            &selection.account,
            &account_name,
            &client_decl.id,
            &client_decl.label,
            proxy_state
                .enabled
                .then_some(selected_proxy_id.as_deref())
                .flatten(),
        );
    }
    let restart = match mode {
        local::LaunchMode::SwitchAndRestart => running && !hot_switch,
        local::LaunchMode::SwitchOnly => client_decl.switch_only && running,
        local::LaunchMode::RestartOnly | local::LaunchMode::IsolatedInstance => running,
    };
    let id = random_id()?;
    let op = Arc::new(RemoteOperation {
        id,
        connection: conn.to_string(),
        server_id,
        server_name,
        provider: selection.provider,
        account: selection.account,
        account_name,
        client: client_decl,
        package,
        executable,
        targets: Arc::new(targets),
        setting,
        launch_args,
        mode,
        isolated: isolated_profile,
        restart,
        hot_switch,
        initial_running: running,
        proxy_id: selected_proxy_id,
        proxy_explicit: selection.save_local_proxy,
        proxy: proxy_state,
        warnings,
        pending_backup: pending,
        cancel: local::CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(180),
        state: Mutex::new(OpState {
            phase: "awaiting_confirmation",
            message: String::new(),
            confirmed: false,
            worker: false,
            committed: false,
            started: false,
            restored: false,
            client_running: running,
            backup: None,
            error: false,
        }),
        changed: Notify::new(),
        recovery_only: false,
    });
    insert(op.clone())?;
    Ok(op.public())
}

fn confirm(conn: &str, intent: &str, restart_confirmed: bool) -> Result<Value, String> {
    let op = find(conn, intent)?;
    {
        let state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        if state.confirmed || state.worker || state.phase != "awaiting_confirmation" {
            drop(state);
            return Ok(op.public());
        }
    }
    if op.recovery_only {
        return Err("恢复确认不能用于启动另一个账号".into());
    }
    let client = op.client.clone();
    let executable = op.executable.clone();
    let targets = op.targets.clone();
    let use_proxy = op.proxy.resolved.is_some();
    let launch_args = op.launch_args.clone();
    let mode = op.mode;
    let isolated_for_confirm = op.isolated.clone();
    let keep_client_untouched = !client.switch_only && mode == local::LaunchMode::SwitchOnly;

    let (running, hot_switch, pending) = {
        local::identity(&client, &executable)?;
        let running = if let Some(profile) = &isolated_for_confirm {
            local::running_isolated(&executable, &profile.user_data_dir)?
        } else {
            local::running(&executable, client.switch_only)?
        };
        let hot_switch = if mode == local::LaunchMode::SwitchAndRestart
            && running
            && !client.switch_only
            && !use_proxy
        {
            local::hot_switch_targets(&executable, client.hot_switch.as_ref())?.is_some()
                && local::running_has_args(&executable, &launch_args)?
        } else {
            false
        };
        let pending = if matches!(
            mode,
            local::LaunchMode::RestartOnly | local::LaunchMode::IsolatedInstance
        ) {
            None
        } else {
            local::Journal::pending(&executable, &targets)?
        };
        (running, hot_switch, pending)
    };
    op.check()?;
    if mode != local::LaunchMode::SwitchOnly {
        op.check_proxy()?;
    }
    if !matches!(
        mode,
        local::LaunchMode::RestartOnly | local::LaunchMode::IsolatedInstance
    ) && (op.pending_backup.is_some() || pending.is_some())
    {
        return Err("上次本机切换未完整结束，请先恢复原凭证".into());
    }
    if !keep_client_untouched && running && !op.initial_running {
        return Err(if mode == local::LaunchMode::IsolatedInstance {
            "该账号的独立窗口在准备后已启动，请重新确认"
        } else {
            "客户端在准备后已启动，请重新确认"
        }
        .into());
    }
    if op.hot_switch && running && !hot_switch {
        return Err("客户端后台服务状态已变化，请重新确认".into());
    }
    if op.restart && !restart_confirmed {
        return Err(if mode == local::LaunchMode::IsolatedInstance {
            "该账号的独立窗口正在运行，请确认已保存内容并允许重启该窗口"
        } else if op.client.switch_only {
            "客户端正在运行，请确认已保存内容并允许关闭后切换"
        } else {
            "客户端正在运行，请确认已保存内容并允许重启"
        }
        .into());
    }
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        if state.confirmed || state.worker || state.phase != "awaiting_confirmation" {
            drop(state);
            return Ok(op.public());
        }
        state.confirmed = true;
        state.worker = true;
        state.phase = if mode == local::LaunchMode::RestartOnly {
            if running { "closing" } else { "starting" }
        } else {
            "preparing"
        };
    }
    if op.proxy.supported && mode != local::LaunchMode::SwitchOnly {
        let proxy_to_save = op.proxy.enabled.then_some(op.proxy_id.as_deref()).flatten();
        if proxy_to_save.is_some() || op.proxy_explicit {
            let _ = client_proxies::save_launch_binding(
                &op.server_id,
                &op.server_name,
                &op.provider,
                &op.account,
                &op.account_name,
                &op.client.id,
                &op.client.label,
                proxy_to_save,
            );
        }
    }
    let runner = op.clone();
    agent2api_server::spawn_task(async move {
        worker::run(runner).await;
    });
    Ok(op.public())
}

fn cancel(conn: &str, intent: &str) -> Result<Value, String> {
    let op = find(conn, intent)?;
    op.cancel.cancel();
    let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
    if !state.worker && !state.committed {
        state.phase = "canceled";
        state.message = if op.client.switch_only || op.mode == local::LaunchMode::SwitchOnly {
            "本次切换已取消"
        } else {
            "本次启动已取消"
        }
        .into();
    }
    drop(state);
    Ok(op.public())
}

async fn pending(conn: &str) -> Result<Value, String> {
    store::check(Some(conn))?;
    let rows = tokio::task::spawn_blocking(local::pending_list)
        .await
        .map_err(|_| "本机启动备份读取中断")??;
    store::check(Some(conn))?;
    let rows = rows
        .into_iter()
        .filter(|journal| !backup_running(&journal.id))
        .collect::<Vec<_>>();
    let mut items = Vec::with_capacity(rows.len());
    for journal in rows {
        let label = match fetch_remote_spec(conn, &journal.provider, &journal.client).await {
            Ok((client_decl, _)) => client_decl.label,
            Err(_) => journal.client.clone(),
        };
        items.push(json!({
            "backup": journal.id,
            "provider": journal.provider,
            "account": journal.account,
            "client": journal.client,
            "executable": journal.executable.display().to_string(),
            "label": label,
        }));
    }
    Ok(json!({ "pending": items }))
}

async fn recovery_prepare(conn: &str, backup_id: String) -> Result<Value, String> {
    let journal = tokio::task::spawn_blocking(move || local::Journal::read(&backup_id))
        .await
        .map_err(|_| "本机启动备份读取中断")??;
    let id = journal.id.clone();
    if backup_running(&id) {
        return Err("本次客户端操作正在执行".into());
    }
    if !journal.recoverable()
        || !matches!(
            journal.phase.as_str(),
            "prepared" | "writing" | "committed" | "restoring" | "recovery_required"
        )
    {
        return Err("该备份没有未完成的凭证切换".into());
    }
    let (client_decl, package) = fetch_remote_spec(conn, &journal.provider, &journal.client).await?;
    let executable = journal.executable.clone();
    let target_client = client_decl.clone();
    let target_executable = executable.clone();
    let targets = tokio::task::spawn_blocking(move || {
        local::identity(&target_client, &target_executable)?;
        local::targets(&target_client, &target_executable)
    })
    .await
    .map_err(|_| "本机恢复客户端检查中断")??;
    for edit in &journal.edits[..journal.attempted] {
        let current = targets
            .get(&edit.resource)
            .ok_or("当前插件不再声明原凭证资源，未恢复")?;
        if serde_json::to_value(current).map_err(|_| "凭证资源无法编码")?
            != serde_json::to_value(&edit.target).map_err(|_| "备份资源无法编码")?
        {
            return Err("当前插件的凭证范围与备份不同，未扩大恢复权限".into());
        }
    }
    let setting = read_local_setting(&journal.provider, &client_decl.id)?;
    let running_executable = executable.clone();
    let switch_only = client_decl.switch_only;
    let running = tokio::task::spawn_blocking(move || local::running(&running_executable, switch_only))
        .await
        .map_err(|_| "本机恢复进程检查中断")??;
    store::check(Some(conn))?;
    let op = Arc::new(RemoteOperation {
        id: random_id()?,
        connection: conn.to_string(),
        server_id: String::new(),
        server_name: String::new(),
        provider: journal.provider.clone(),
        account: journal.account.clone(),
        account_name: journal.account.clone(),
        client: client_decl,
        package,
        executable,
        targets: Arc::new(targets),
        setting,
        launch_args: Vec::new(),
        mode: local::LaunchMode::SwitchAndRestart,
        isolated: None,
        restart: running,
        hot_switch: false,
        initial_running: running,
        proxy_id: None,
        proxy_explicit: false,
        proxy: local::LaunchProxyState::disabled(),
        warnings: Vec::new(),
        pending_backup: Some(id),
        cancel: local::CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(180),
        state: Mutex::new(OpState {
            phase: "awaiting_confirmation",
            message: String::new(),
            confirmed: false,
            worker: false,
            committed: false,
            started: false,
            restored: false,
            client_running: running,
            backup: None,
            error: false,
        }),
        changed: Notify::new(),
        recovery_only: true,
    });
    insert(op.clone())?;
    Ok(op.public())
}
