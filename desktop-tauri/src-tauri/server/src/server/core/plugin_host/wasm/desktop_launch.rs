pub(crate) mod declaration;
pub(super) mod binding;
pub(crate) mod isolated;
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
    pub use super::isolated::{
        close_instance as close_isolated_instance, ensure_shared_config_junction,
        focus_instance as focus_isolated_instance, launch_env as isolated_launch_env,
        profile_for as isolated_profile_for,
        running_accounts_for as running_isolated_accounts_for,
        sanitized_launch_args as isolated_launch_args, supported as isolated_supported,
        write_isolated_credentials, IsolatedProfile, RunningIsolatedClient,
    };
    pub use super::lock::{client_lock, isolated_lock};
    pub use super::operations::{
        settings::{parse_args, revision, Setting},
        LaunchMode, LaunchWarning, PrepareSelection, Selection,
    };
    pub use super::paths::{detect, identity, resolve_override, same};
    pub use super::proxy::{
        prepare_state_from_resolution, reverify_resolution, LaunchProxy, LaunchProxyState,
    };
    pub use super::secret::Secret;
    pub use super::storage::{edits, pending_list, rollback, targets, Edit, Journal, Target};
    pub use super::windows::{
        close, close_isolated, focus_isolated, hot_switch_targets, running, running_has_args,
        running_isolated, start, start_isolated, stop_hot_services, wait_hot_services_respawn,
        HotSwitchRespawn,
    };
    pub use tokio_util::sync::CancellationToken;
}

pub(crate) use binding::{Caller, RemoteCaller};
pub(crate) use operations::{cancel, confirm, isolated_close, isolated_focus, prepare, retry_start, status, restore, settings, configure, LaunchWarning};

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

#[cfg(any(target_os = "linux", test))]
fn is_non_login_shell(shell: &str) -> bool {
    matches!(shell.trim().rsplit('/').next(), Some("nologin") | Some("false"))
}

#[cfg(any(target_os = "linux", test))]
fn passwd_shell_for_uid(passwd: &str, uid: u32) -> Option<&str> {
    for line in passwd.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split(':');
        let Some(_) = fields.next() else { continue; };
        let Some(_) = fields.next() else { continue; };
        let Some(uid_text) = fields.next() else { continue; };
        if uid_text.parse::<u32>().ok() != Some(uid) {
            continue;
        }
        let _gid = fields.next();
        let _gecos = fields.next();
        let _home = fields.next();
        return fields.next();
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_home_accessible_writable() -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    else {
        return false;
    };
    if !std::fs::metadata(&home).is_ok_and(|meta| meta.is_dir()) {
        return false;
    }
    let Ok(c_path) = CString::new(home.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c_path.as_ptr(), libc::R_OK | libc::W_OK | libc::X_OK) == 0 }
}

#[cfg(target_os = "linux")]
fn linux_current_user_non_login_shell() -> bool {
    static NON_LOGIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NON_LOGIN.get_or_init(|| {
        let uid: u32 = unsafe { libc::geteuid() };
        let Ok(passwd) = std::fs::read_to_string("/etc/passwd") else {
            return false;
        };
        passwd_shell_for_uid(&passwd, uid).is_some_and(is_non_login_shell)
    })
}

#[cfg(any(target_os = "linux", test))]
fn linux_host_supported_from(
    deployment: &str,
    home_accessible_writable: bool,
    non_login_shell: bool,
) -> Result<&'static str, String> {
    if deployment == "docker" {
        return Err("远程服务器运行在 Docker 容器中，暂不支持直接切换宿主机客户端".into());
    }
    if non_login_shell || !home_accessible_writable {
        if deployment == "systemd" {
            return Err("远程服务器以隔离的 Linux 系统服务模式运行，无法访问登录用户的客户端目录；请在服务器运行 sudo bash install.sh --upgrade 迁移至当前登录账号".into());
        }
        return Err("远程服务器当前运行环境无法访问或写入登录用户的客户端目录，暂不支持切换客户端".into());
    }
    Ok("linux")
}

pub(crate) fn host_supported() -> Result<&'static str, String> {
    let deployment = crate::server::core::system_info::deployment();
    #[cfg(windows)]
    {
        if deployment == "windows-service" {
            return Err("远程服务器以 Windows 后台服务模式运行，无法访问桌面用户的客户端与系统凭据库".into());
        }
        return Ok("windows");
    }
    #[cfg(target_os = "linux")]
    {
        return linux_host_supported_from(
            deployment,
            linux_home_accessible_writable(),
            linux_current_user_non_login_shell(),
        );
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = deployment;
        Err("当前服务器操作系统暂不支持客户端切号".into())
    }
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
        "methods": [declaration::CHECK, declaration::PREPARE], "storage": ["json_file", "sqlite", "keyring", "presence_file"],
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

#[cfg(test)]
mod tests {
    use super::{is_non_login_shell, linux_host_supported_from, passwd_shell_for_uid};

    #[test]
    fn recognizes_non_login_shells_from_passwd() {
        let passwd = "\
# comment
malformed-line
root:x:0:0:root:/root:/bin/bash
agent2api:x:999:987::/home/agent2api:/usr/sbin/nologin
nobody:x:65534:65534:nobody:/nonexistent:/bin/false
codex:x:1003:1003::/home/codex:/bin/zsh
";
        assert_eq!(passwd_shell_for_uid(passwd, 0), Some("/bin/bash"));
        assert_eq!(passwd_shell_for_uid(passwd, 999), Some("/usr/sbin/nologin"));
        assert_eq!(passwd_shell_for_uid(passwd, 65534), Some("/bin/false"));
        assert_eq!(passwd_shell_for_uid(passwd, 1003), Some("/bin/zsh"));
        assert_eq!(passwd_shell_for_uid(passwd, 4242), None);

        assert!(is_non_login_shell("/usr/sbin/nologin"));
        assert!(is_non_login_shell("/sbin/nologin"));
        assert!(is_non_login_shell("/bin/false"));
        assert!(is_non_login_shell("/usr/bin/false"));
        assert!(!is_non_login_shell("/bin/bash"));
        assert!(!is_non_login_shell("/bin/zsh"));
        assert!(!is_non_login_shell(""));
    }

    #[test]
    fn rejects_isolated_linux_systemd_and_unwritable_home_while_allowing_user_sessions() {
        assert_eq!(
            linux_host_supported_from("docker", true, false),
            Err("远程服务器运行在 Docker 容器中，暂不支持直接切换宿主机客户端".into())
        );
        // Official install.sh systemd unit: User=agent2api + ProtectHome=true
        let isolated_reason = "远程服务器以隔离的 Linux 系统服务模式运行，无法访问登录用户的客户端目录；请在服务器运行 sudo bash install.sh --upgrade 迁移至当前登录账号";
        assert_eq!(
            linux_host_supported_from("systemd", false, true),
            Err(isolated_reason.into())
        );
        // systemd with nologin user even if HOME points to a writable data dir
        assert_eq!(
            linux_host_supported_from("systemd", true, true),
            Err(isolated_reason.into())
        );
        // systemd with login user but ProtectHome=true or ProtectSystem=strict on HOME
        assert_eq!(
            linux_host_supported_from("systemd", false, false),
            Err(isolated_reason.into())
        );
        // User-level systemd (--user) or interactive foreground session with writable HOME
        assert_eq!(linux_host_supported_from("systemd", true, false), Ok("linux"));
        assert_eq!(linux_host_supported_from("foreground", true, false), Ok("linux"));
        // Non-systemd isolated runtime (e.g. nologin account or read-only/missing HOME)
        assert_eq!(
            linux_host_supported_from("foreground", false, false),
            Err("远程服务器当前运行环境无法访问或写入登录用户的客户端目录，暂不支持切换客户端".into())
        );
        assert_eq!(
            linux_host_supported_from("foreground", true, true),
            Err("远程服务器当前运行环境无法访问或写入登录用户的客户端目录，暂不支持切换客户端".into())
        );
    }
}
