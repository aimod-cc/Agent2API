use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::super::declaration::HotSwitch;
use super::super::paths;

#[derive(Clone)]
pub struct ServiceProcess {
    pub pid: u32,
    pub path: PathBuf,
    pub started: u64,
}

#[derive(Clone)]
pub struct HotSwitchTargets {
    pub roots: Vec<ServiceProcess>,
    pub services: Vec<ServiceProcess>,
}

pub enum HotSwitchRespawn {
    Ready,
    ClientClosed,
    Canceled,
    TimedOut,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Credential {
    pub username: String,
    pub bytes: Vec<u8>,
    pub persist: u32,
}

impl Drop for Credential {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.bytes.zeroize();
    }
}

fn system() -> sysinfo::System {
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing()
            .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
            .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet),
    );
    system
}

fn has_isolated_gemini_dir(cmd: &[OsString]) -> bool {
    cmd.iter().skip(1).any(|raw| {
        let arg = raw.to_string_lossy();
        arg == "--gemini_dir" || arg.starts_with("--gemini_dir=")
    })
}

fn is_self_or_descendant(system: &sysinfo::System, pid: u32, current: u32) -> bool {
    if pid == current {
        return true;
    }
    let mut cursor = match system.process(sysinfo::Pid::from_u32(pid)) {
        Some(process) => process,
        None => return false,
    };
    let mut seen = HashSet::from([pid]);
    while let Some(parent_pid) = cursor.parent().map(|id| id.as_u32()) {
        if parent_pid == current {
            return true;
        }
        if !seen.insert(parent_pid) {
            break;
        }
        let Some(parent) = system.process(sysinfo::Pid::from_u32(parent_pid)) else {
            break;
        };
        if parent.start_time() > cursor.start_time() {
            break;
        }
        cursor = parent;
    }
    false
}

fn observed_exe(process: &sysinfo::Process) -> Option<&Path> {
    process.exe().filter(|path| !path.as_os_str().is_empty())
}

fn matching_targets(executable: &Path) -> Result<Vec<(u32, PathBuf, u64)>, String> {
    let executable = paths::checked(executable, false)?;
    let system = system();
    let current = std::process::id();
    let mut matched = Vec::new();
    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if has_isolated_gemini_dir(process.cmd()) {
            continue;
        }
        let Some(exe) = observed_exe(process) else {
            continue;
        };
        if !paths::same(exe, &executable) {
            continue;
        }
        if is_self_or_descendant(&system, pid_u32, current) {
            continue;
        }
        matched.push((pid_u32, exe.to_path_buf(), process.start_time()));
    }
    Ok(matched)
}

pub fn running_executables(names: &[String], _include_all_args: bool) -> Result<Vec<PathBuf>, String> {
    let system = system();
    let current = std::process::id();
    let mut unique: Vec<PathBuf> = Vec::new();
    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if has_isolated_gemini_dir(process.cmd()) {
            continue;
        }
        if !names
            .iter()
            .any(|name| process.name().to_string_lossy().eq_ignore_ascii_case(name))
        {
            continue;
        }
        if is_self_or_descendant(&system, pid_u32, current) {
            continue;
        }
        let Some(path) = observed_exe(process) else {
            continue;
        };
        if !unique.iter().any(|existing| paths::same(existing, path)) {
            unique.push(path.to_path_buf());
        }
    }
    unique.sort();
    Ok(unique)
}

pub fn running(executable: &Path, _include_all_args: bool) -> Result<bool, String> {
    Ok(!matching_targets(executable)?.is_empty())
}

fn send_signal(pid: u32, signal: libc::c_int, deny_message: &str) -> Result<(), String> {
    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return Err("客户端进程标识无效".into());
    };
    if raw_pid <= 1 {
        return Err("不能结束系统关键进程".into());
    }
    let rc = unsafe { libc::kill(raw_pid, signal) };
    if rc == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Ok(()),
        _ => Err(deny_message.into()),
    }
}

fn verified_still_alive(
    executable: &Path,
    original: &[(u32, PathBuf, u64)],
) -> Result<Vec<(u32, PathBuf, u64)>, String> {
    let current = matching_targets(executable)?;
    let mut alive = Vec::new();
    for (pid, path, started) in current {
        if original
            .iter()
            .any(|(orig_pid, orig_path, orig_started)| {
                *orig_pid == pid && *orig_started == started && paths::same(orig_path, &path)
            })
        {
            alive.push((pid, path, started));
        } else {
            return Err("客户端在关闭期间产生了新进程，请手动关闭后重试".into());
        }
    }
    Ok(alive)
}

pub fn close(executable: &Path, _include_all_args: bool) -> Result<(), String> {
    let original = matching_targets(executable)?;
    if original.is_empty() {
        return Ok(());
    }
    for (pid, _, _) in &original {
        send_signal(*pid, libc::SIGTERM, "无法结束客户端，请先手动关闭程序")?;
    }
    let grace = Instant::now() + Duration::from_secs(5);
    while Instant::now() < grace {
        if verified_still_alive(executable, &original)?.is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let remaining = verified_still_alive(executable, &original)?;
    for (pid, _, _) in &remaining {
        send_signal(*pid, libc::SIGKILL, "客户端未能关闭，请手动关闭后重试")?;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if verified_still_alive(executable, &original)?.is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("客户端进程尚未全部退出，未写入凭证".into())
}

pub fn product(_: &Path) -> Result<(String, [u16; 3]), String> {
    Err("Linux 客户端不支持 Windows PE 版本校验".into())
}

pub fn verify_authenticode(_: &Path, _: &[String]) -> Result<(), String> {
    Err("Linux 客户端不支持 Windows 数字签名校验".into())
}

pub fn running_has_args(_: &Path, _: &[String]) -> Result<bool, String> {
    Ok(false)
}

pub fn hot_switch_targets(
    _: &Path,
    _: Option<&HotSwitch>,
) -> Result<Option<HotSwitchTargets>, String> {
    Ok(None)
}

pub fn stop_hot_services(_: &Path, _: &HotSwitchTargets) -> Result<(), String> {
    Err("当前平台暂不支持客户端在线重载".into())
}

pub fn wait_hot_services_respawn(
    _: &Path,
    _: &HotSwitch,
    _: &HotSwitchTargets,
    _: &CancellationToken,
) -> Result<HotSwitchRespawn, String> {
    Err("当前平台暂不支持客户端在线重载".into())
}

pub fn start(
    _: &Path,
    _: Option<&super::super::proxy::LaunchProxy>,
    _: &[String],
) -> Result<(), String> {
    Err("当前平台暂不支持自动启动图形客户端".into())
}

pub fn read_credential(_: &str) -> Result<Option<Credential>, String> {
    Err("当前平台尚未接通系统凭据库读取".into())
}

pub fn write_credential(_: &str, _: Option<&Credential>) -> Result<(), String> {
    Err("当前平台尚未接通系统凭据库写入".into())
}

pub fn running_isolated(_: &Path, _: &Path) -> Result<bool, String> {
    Ok(false)
}

pub fn running_isolated_dirs(_: &Path) -> HashSet<String> {
    HashSet::new()
}

pub fn close_isolated(_: &Path, _: &Path) -> Result<bool, String> {
    Err("当前平台暂不支持独立窗口多开".into())
}

pub fn focus_isolated(_: &Path, _: &Path) -> Result<bool, String> {
    Err("当前平台暂不支持独立窗口多开".into())
}

pub fn start_isolated(
    _: &Path,
    _: &Path,
    _: Option<&super::super::proxy::LaunchProxy>,
    _: &[String],
    _: &[(String, String)],
) -> Result<(), String> {
    Err("当前平台暂不支持独立窗口多开".into())
}
