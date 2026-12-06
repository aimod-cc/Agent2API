pub(crate) mod declaration;
pub(super) mod binding;
mod lock;
pub(crate) mod operations;
mod paths;
pub(crate) mod proxy;
pub(crate) mod recovery;
pub(crate) mod remote;
mod secret;
mod storage;
pub(super) mod windows;
pub(crate) use secret::Secret;

/// 暴露给桌面壳（`desktop-tauri/src-tauri`）在远端连接模式下复用的纯本机执行原语。
/// 不含任何账号数据库或 WASM 宿主调用，确保远端模式与本机网关共用同一套安全校验、加密备份与回滚引擎。
pub mod local {
    pub use super::super::antigravity_acp::detect_local_active_emails;
    pub use super::declaration::{identifier, text, Client, CredentialPlan, Declaration};
    pub use super::lock::client_lock;
    pub use super::operations::{
        settings::{parse_args, revision, Setting},
        LaunchMode, PrepareSelection, Selection,
    };
    pub use super::paths::{detect, identity, resolve_override, same};
    pub use super::proxy::{
        prepare_state_from_resolution, reverify_resolution, LaunchProxy, LaunchProxyState,
    };
    pub use super::secret::Secret;
    pub use super::storage::{edits, pending_list, rollback, targets, Edit, Journal, Target};
    pub use super::windows::{
        close, hot_switch_targets, running, running_has_args, start, stop_hot_services,
        wait_hot_services_respawn, HotSwitchRespawn,
    };
    pub use tokio_util::sync::CancellationToken;
}

pub(crate) use binding::{Caller, RemoteCaller};
pub(crate) use operations::{cancel, confirm, prepare, retry_start, status, restore, settings, configure};

use serde_json::{json, Value};
use super::manifest::Options;

pub(crate) fn validate_metadata(options: &Options, value: &Value) -> Result<(), String> {
    let metadata = &value[0]["desktop_launch"];
    match &options.manifest.desktop_launch {
        Some(declaration) if *metadata == declaration.summary() => Ok(()),
        None if metadata.is_null() => Ok(()),
        _ => Err("插件本机启动声明与权限清单不一致".into()),
    }
}

pub(crate) fn summaries() -> Value {
    let mut result = serde_json::Map::new();
    for provider in super::super::installed_ids() {
        if !super::super::serves_provider(&provider) { continue; }
        let Some(host) = super::super::host_for_provider(&provider).filter(|host| host.ready()) else { continue; };
        let Some(declaration) = host.options.wasm.as_ref().and_then(|options| options.manifest.desktop_launch.as_ref()) else { continue; };
        result.insert(provider, declaration.summary());
    }
    Value::Object(result)
}

pub(crate) fn host_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        std::env::consts::OS
    }
}

pub(crate) fn host_supported() -> Result<&'static str, String> {
    let deployment = crate::server::core::system_info::deployment();
    if cfg!(windows) {
        if deployment == "windows-service" {
            return Err("远程服务器以 Windows 后台服务模式运行，无法访问桌面用户的客户端与系统凭据库".into());
        }
        return Ok("windows");
    }
    if cfg!(target_os = "linux") {
        if deployment == "docker" {
            return Err("远程服务器运行在 Docker 容器中，暂不支持直接切换宿主机客户端".into());
        }
        return Ok("linux");
    }
    Err("当前服务器操作系统暂不支持客户端切号".into())
}

pub(crate) fn host_status() -> Value {
    let deployment = crate::server::core::system_info::deployment();
    match host_supported() {
        Ok(platform) => json!({
            "supported": true,
            "platform": platform,
            "deployment": deployment,
            "reason": "",
        }),
        Err(reason) => json!({
            "supported": false,
            "platform": host_platform(),
            "deployment": deployment,
            "reason": reason,
        }),
    }
}

pub(crate) fn contract() -> Value {
    json!({ "capability": declaration::CAPABILITY, "entry": "local_desktop_confirmation",
        "methods": [declaration::CHECK, declaration::PREPARE], "storage": ["json_file", "sqlite", "keyring"],
        "platforms": ["windows", "linux"], "implicitExecution": false, "credentialsReturnedToUi": false })
}

pub(crate) fn wipe(value: &mut Value) {
    use zeroize::Zeroize;
    match value {
        Value::String(text) => text.zeroize(),
        Value::Array(values) => values.iter_mut().for_each(wipe),
        Value::Object(fields) => fields.values_mut().for_each(wipe),
        _ => { *value = Value::Null; },
    }
}

pub(super) fn close_for_host(host: &super::super::Host) { operations::close_for_host(host); }
pub(super) async fn wait_for_host(host: &super::super::Host) { operations::wait_for_host(host).await; }
pub(super) fn release_ready(host: &super::super::Host) -> bool { operations::release_ready(host) }
