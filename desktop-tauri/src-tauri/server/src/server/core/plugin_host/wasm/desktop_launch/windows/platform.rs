mod credentials;
mod signature;
mod version;
pub use credentials::{read_credential, write_credential, Credential};
pub use signature::verify_authenticode;
pub use version::product;

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use windows::core::PWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, LPARAM, STILL_ACTIVE, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindow, SW_RESTORE, WM_CLOSE,
};

use super::super::declaration::HotSwitch;
use super::super::isolated;
use crate::server::core::plugin_host::wasm::desktop_launch::paths;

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

fn is_non_main_cmd(cmd: &[OsString]) -> bool {
    cmd.iter().skip(1).any(|raw| {
        let arg = raw.to_string_lossy().to_ascii_lowercase();
        arg == "--type"
            || arg.starts_with("--type=")
            || arg == "--import"
            || arg.starts_with("--import=")
            || arg == "--require"
            || arg.starts_with("--require=")
            || arg == "-r"
            || arg == "--loader"
            || arg.starts_with("--loader=")
            || arg == "--experimental-loader"
            || arg.starts_with("--experimental-loader=")
            || arg == "--ms-enable-electron-run-as-node"
            || arg == "--node-ipc"
            || arg == "node-ipc"
            || arg == "--usenodeipc"
            || arg == "--standalone"
            || arg == "--subclient_type"
            || arg.starts_with("--subclient_type=")
            || arg == "--override_ide_name"
            || arg.starts_with("--override_ide_name=")
            || arg == "--clientprocessid"
            || arg.starts_with("--clientprocessid=")
            || arg == "--max-old-space-size"
            || arg.starts_with("--max-old-space-size=")
            || arg == "--inspect"
            || arg.starts_with("--inspect=")
            || arg == "--inspect-brk"
            || arg.starts_with("--inspect-brk=")
            || arg == "--eval"
            || arg == "-e"
            || arg == "--print"
            || arg == "-p"
    })
}

fn run_as_node_pids(system: &mut sysinfo::System, candidates: &[sysinfo::Pid]) -> HashSet<u32> {
    if candidates.is_empty() { return HashSet::new(); }
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(candidates),
        false,
        sysinfo::ProcessRefreshKind::nothing().with_environ(sysinfo::UpdateKind::OnlyIfNotSet),
    );
    candidates.iter().filter(|pid| {
        system.process(**pid).is_some_and(|process| {
            process.environ().iter().any(|entry| {
                let text = entry.to_string_lossy();
                let Some((key, value)) = text.split_once('=') else { return false; };
                key.eq_ignore_ascii_case("ELECTRON_RUN_AS_NODE")
                    && matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true")
            })
        })
    }).map(|pid| pid.as_u32()).collect()
}

fn observed_exe(process: &sysinfo::Process) -> Option<&Path> {
    process.exe().filter(|path| !path.as_os_str().is_empty())
}

fn has_isolated_gemini_dir(cmd: &[OsString]) -> bool {
    cmd.iter().skip(1).any(|raw| {
        let arg = raw.to_string_lossy();
        arg == "--gemini_dir" || arg.starts_with("--gemini_dir=")
    })
}

pub fn running_executables(names: &[String], include_all_args: bool) -> Result<Vec<PathBuf>, String> {
    let mut system = system();
    let candidates: Vec<_> = system.processes().iter().filter(|(_, process)| {
        names.iter().any(|name| process.name().to_string_lossy().eq_ignore_ascii_case(name))
            && !has_isolated_gemini_dir(process.cmd())
            && !isolated::is_managed_user_data_arg(process.cmd())
            && (include_all_args || !is_non_main_cmd(process.cmd()))
    }).map(|(pid, _)| *pid).collect();
    let node_pids = if include_all_args { HashSet::new() } else { run_as_node_pids(&mut system, &candidates) };
    let mut unique: Vec<PathBuf> = Vec::new();
    for pid in candidates {
        if node_pids.contains(&pid.as_u32()) { continue; }
        let Some(path) = system.process(pid).and_then(observed_exe) else { continue; };
        if !unique.iter().any(|existing| paths::same(existing, path)) {
            unique.push(path.to_path_buf());
        }
    }
    unique.sort();
    Ok(unique)
}

fn has_explicit_profile(cmd: &[OsString]) -> bool {
    cmd.iter().skip(1).any(|raw| {
        let arg = raw.to_string_lossy();
        arg == "--user-data-dir" || arg.starts_with("--user-data-dir=")
    })
}

fn main_root_pids(system: &mut sysinfo::System, executable: &Path, include_all_args: bool) -> HashSet<u32> {
    let candidates: Vec<_> = system.processes().iter().filter(|(_, process)| {
        observed_exe(process).is_some_and(|path| paths::same(path, executable))
            && !has_isolated_gemini_dir(process.cmd())
            && !isolated::is_managed_user_data_arg(process.cmd())
            && (include_all_args || !is_non_main_cmd(process.cmd()))
    }).map(|(pid, _)| *pid).collect();
    let node_pids = if include_all_args { HashSet::new() } else { run_as_node_pids(system, &candidates) };
    let raw_roots: HashSet<u32> = candidates.into_iter().map(|pid| pid.as_u32())
        .filter(|pid| !node_pids.contains(pid)).collect();
    if include_all_args {
        return raw_roots;
    }
    raw_roots.iter().copied().filter(|pid| {
        let Some(process) = system.process(sysinfo::Pid::from_u32(*pid)) else { return false; };
        if has_explicit_profile(process.cmd()) { return true; }
        let mut cursor = process;
        let mut seen = HashSet::from([*pid]);
        while let Some(parent_pid) = cursor.parent().map(|id| id.as_u32()) {
            if !seen.insert(parent_pid) { break; }
            let Some(parent) = system.process(sysinfo::Pid::from_u32(parent_pid)) else { break; };
            if parent.start_time() > cursor.start_time() { break; }
            if raw_roots.contains(&parent_pid) { return false; }
            cursor = parent;
        }
        true
    }).collect()
}

fn expand_descendants(system: &sysinfo::System, roots: &HashSet<u32>, root_dir: &Path) -> HashSet<u32> {
    let mut selected = roots.clone();
    for _ in 0..32 {
        let mut changed = false;
        for (pid, process) in system.processes() {
            let pid_u32 = pid.as_u32();
            if selected.contains(&pid_u32) { continue; }
            let Some(parent_pid) = process.parent().map(|id| id.as_u32()) else { continue; };
            if !selected.contains(&parent_pid) { continue; }
            if system.process(sysinfo::Pid::from_u32(parent_pid)).is_some_and(|parent| parent.start_time() > process.start_time()) {
                continue;
            }
            if observed_exe(process).is_some_and(|path| paths::checked(path, false).is_ok_and(|path| path.starts_with(root_dir))) {
                changed |= selected.insert(pid_u32);
            }
        }
        if !changed { break; }
    }
    selected
}

fn verified_processes(system: &sysinfo::System, pids: &HashSet<u32>, root_dir: &Path) -> Result<Vec<(u32, PathBuf, u64)>, String> {
    let mut result = Vec::new();
    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if !pids.contains(&pid_u32) { continue; }
        let observed = observed_exe(process);
        match process_state(pid_u32)? {
            HandleState::Exited => continue,
            HandleState::Active(actual, started) => {
                let path = match observed {
                    Some(path) => paths::checked(path, false)?,
                    None => actual.clone(),
                };
                if !path.starts_with(root_dir) || !actual.starts_with(root_dir) {
                    return Err("客户端子进程不属于原安装目录".into());
                }
                if !paths::same(&actual, &path) { return Err("客户端进程路径已变化，未结束程序".into()); }
                result.push((pid_u32, actual, started));
            }
            HandleState::Exiting(started) => {
                let Some(observed) = observed else {
                    return Err("无法重新核对客户端进程，未结束程序".into());
                };
                let path = paths::checked(observed, false)?;
                if !path.starts_with(root_dir) {
                    return Err("客户端子进程不属于原安装目录".into());
                }
                let Some(started) = started else {
                    return Err("无法重新核对客户端进程，未结束程序".into());
                };
                result.push((pid_u32, path, started));
            }
        }
    }
    Ok(result)
}

fn targets(executable: &Path, include_all_args: bool) -> Result<Vec<(u32, PathBuf, u64)>, String> {
    let executable = paths::checked(executable, false)?;
    let mut system = system();
    let root = executable.parent().ok_or("客户端安装目录不可用")?;
    let current = std::process::id();
    let roots = main_root_pids(&mut system, &executable, include_all_args);
    let selected = expand_descendants(&system, &roots, root);
    if selected.contains(&current) { return Err("不能关闭主程序自己的进程".into()); }
    verified_processes(&system, &selected, root)
}

fn service_process_match(path: &Path, service_executables: &[String]) -> bool {
    path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
        service_executables.iter().any(|allowed| name.eq_ignore_ascii_case(allowed))
    })
}

fn collect_hot_targets(system: &mut sysinfo::System, executable: &Path, hot_switch: &HotSwitch) -> Result<Option<HotSwitchTargets>, String> {
    let executable = paths::checked(executable, false)?;
    let root_dir = executable.parent().ok_or("客户端安装目录不可用")?;
    let current = std::process::id();
    let root_pids = main_root_pids(system, &executable, false);
    if root_pids.is_empty() { return Ok(None); }
    if root_pids.contains(&current) { return Err("不能关闭主程序自己的进程".into()); }
    let all_pids = expand_descendants(system, &root_pids, root_dir);
    let mut roots = Vec::new();
    let mut services = Vec::new();
    for (pid_u32, path, started) in verified_processes(system, &all_pids, root_dir)? {
        if pid_u32 == current { return Err("不能关闭主程序自己的进程".into()); }
        if root_pids.contains(&pid_u32) {
            roots.push(ServiceProcess { pid: pid_u32, path, started });
        } else if service_process_match(&path, &hot_switch.service_executables) {
            services.push(ServiceProcess { pid: pid_u32, path, started });
        }
    }
    if roots.is_empty() || services.is_empty() { return Ok(None); }
    Ok(Some(HotSwitchTargets { roots, services }))
}

pub fn hot_switch_targets(executable: &Path, hot_switch: Option<&HotSwitch>) -> Result<Option<HotSwitchTargets>, String> {
    let Some(hot_switch) = hot_switch else { return Ok(None); };
    let mut system = system();
    collect_hot_targets(&mut system, executable, hot_switch)
}

pub fn stop_hot_services(executable: &Path, targets: &HotSwitchTargets) -> Result<(), String> {
    let executable = paths::checked(executable, false)?;
    let root_dir = executable.parent().ok_or("客户端安装目录不可用")?;
    for root in &targets.roots {
        let (actual, started) = match process_state(root.pid).map_err(|_| "客户端进程已变化，未重载后台服务".to_string())? {
            HandleState::Active(actual, started) => (actual, started),
            HandleState::Exited | HandleState::Exiting(_) => {
                return Err("客户端进程已退出，请重新启动客户端".into());
            }
        };
        if started != root.started || !paths::same(&actual, &root.path) {
            return Err("客户端进程已变化，未重载后台服务".into());
        }
    }
    for service in &targets.services {
        if !service.path.starts_with(root_dir) { return Err("客户端子进程不属于原安装目录".into()); }
        if let Ok(HandleState::Active(actual, started)) = process_state(service.pid) {
            if started == service.started && paths::same(&actual, &service.path) {
                terminate(service.pid, &service.path, service.started)?;
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let any_alive = targets.services.iter().any(|service| match process_state(service.pid) {
            Ok(HandleState::Active(actual, started)) => started == service.started && paths::same(&actual, &service.path),
            Ok(HandleState::Exiting(_)) | Err(_) => true,
            Ok(HandleState::Exited) => false,
        });
        if !any_alive {
            let roots_alive = targets.roots.iter().all(|root| {
                matches!(
                    process_state(root.pid),
                    Ok(HandleState::Active(actual, started)) if started == root.started && paths::same(&actual, &root.path)
                )
            });
            return if roots_alive { Ok(()) } else { Err("客户端进程已退出，请重新启动客户端".into()) };
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("客户端后台服务未能结束，未完成在线切换".into())
}

pub fn wait_hot_services_respawn(executable: &Path, hot_switch: &HotSwitch, previous: &HotSwitchTargets, cancel: &CancellationToken) -> Result<HotSwitchRespawn, String> {
    let executable = paths::checked(executable, false)?;
    let root_dir = executable.parent().ok_or("客户端安装目录不可用")?;
    let expected_bins: HashSet<String> = previous.services.iter()
        .filter_map(|service| service.path.file_name().and_then(|name| name.to_str()).map(|name| name.to_ascii_lowercase()))
        .collect();
    let deadline = Instant::now() + Duration::from_millis(hot_switch.respawn_timeout_ms);
    while Instant::now() < deadline {
        if cancel.is_cancelled() { return Ok(HotSwitchRespawn::Canceled); }
        let system = system();
        let surviving_roots: HashSet<u32> = previous.roots.iter().filter(|root| {
            matches!(
                process_state(root.pid),
                Ok(HandleState::Active(actual, started)) if started == root.started && paths::same(&actual, &root.path)
            )
        }).map(|root| root.pid).collect();
        if surviving_roots.is_empty() { return Ok(HotSwitchRespawn::ClientClosed); }
        let descendants = expand_descendants(&system, &surviving_roots, root_dir);
        let current_services: Vec<ServiceProcess> = verified_processes(&system, &descendants, root_dir)
            .unwrap_or_default().into_iter()
            .filter(|(pid, path, _)| !surviving_roots.contains(pid) && service_process_match(path, &hot_switch.service_executables))
            .map(|(pid, path, started)| ServiceProcess { pid, path, started }).collect();
        let old_still_alive = previous.services.iter().any(|old| {
            current_services.iter().any(|current| current.pid == old.pid && current.started == old.started)
        });
        if !old_still_alive {
            let replacements: Vec<_> = current_services.iter().filter(|current| {
                !previous.services.iter().any(|old| old.pid == current.pid && old.started == current.started)
            }).collect();
            let all_respawned = expected_bins.iter().all(|bin| {
                replacements.iter().any(|service| service.path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.eq_ignore_ascii_case(bin)))
            });
            if all_respawned { return Ok(HotSwitchRespawn::Ready); }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(HotSwitchRespawn::TimedOut)
}

pub fn running(executable: &Path, include_all_args: bool) -> Result<bool, String> { Ok(!targets(executable, include_all_args)?.is_empty()) }

pub fn running_has_args(executable: &Path, required_args: &[String]) -> Result<bool, String> {
    if required_args.is_empty() { return Ok(true); }
    let executable = paths::checked(executable, false)?;
    let mut system = system();
    let roots = main_root_pids(&mut system, &executable, false);
    if roots.is_empty() { return Ok(false); }
    Ok(roots.into_iter().all(|pid| {
        system.process(sysinfo::Pid::from_u32(pid)).is_some_and(|process| {
            let cmd: Vec<String> = process.cmd().iter().skip(1)
                .map(|arg| arg.to_string_lossy().into_owned()).collect();
            required_args.iter().all(|required| cmd.iter().any(|actual| actual == required))
        })
    }))
}

struct CloseWindowState<'a> {
    selected: &'a HashSet<u32>,
    sent: bool,
}

unsafe extern "system" fn close_window(window: windows::Win32::Foundation::HWND, value: LPARAM) -> windows::core::BOOL {
    let state = &mut *(value.0 as *mut CloseWindowState<'_>);
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    if state.selected.contains(&pid) && PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
        state.sent = true;
    }
    windows::core::BOOL(1)
}

struct Handle(HANDLE);
impl Drop for Handle { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }

enum HandleState {
    Active(PathBuf, u64),
    Exiting(Option<u64>),
    Exited,
}

fn wait_exited(handle: HANDLE, timeout_ms: u32) -> bool {
    unsafe { WaitForSingleObject(handle, timeout_ms) == WAIT_OBJECT_0 }
}

fn process_exited(handle: HANDLE) -> bool {
    wait_exited(handle, 0)
}

fn process_exiting(handle: HANDLE) -> bool {
    if process_exited(handle) { return true; }
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(handle, &mut code).is_ok() && code != STILL_ACTIVE.0 as u32 }
}

fn open_query(pid: u32, extra: PROCESS_ACCESS_RIGHTS, deny_message: &str) -> Result<Option<Handle>, String> {
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | extra, false, pid) } {
        Ok(handle) => Ok(Some(Handle(handle))),
        Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => Ok(None),
        Err(_) => Err(deny_message.into()),
    }
}

fn created(handle: HANDLE) -> Result<u64, String> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) }
        .map_err(|_| "无法重新核对客户端进程，未结束程序")?;
    Ok((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

fn inspect_handle(handle: HANDLE) -> Result<HandleState, String> {
    if process_exited(handle) { return Ok(HandleState::Exited); }
    match (process_path(handle), created(handle)) {
        (Ok(path), Ok(started)) => Ok(HandleState::Active(path, started)),
        (path_res, time_res) => {
            if process_exited(handle) { return Ok(HandleState::Exited); }
            // Windows 进程进入内核退出收尾后，在 WaitForSingleObject 变为 WAIT_OBJECT_0 之前，
            // QueryFullProcessImageNameW 可能先因 STATUS_PROCESS_IS_TERMINATING 返回拒绝访问。
            let exiting = process_exiting(handle);
            let wait_ms = if exiting { 250 } else { 50 };
            if wait_exited(handle, wait_ms) { return Ok(HandleState::Exited); }
            if exiting || process_exiting(handle) {
                return Ok(HandleState::Exiting(time_res.ok()));
            }
            match (path_res, time_res) {
                (Err(error), _) | (_, Err(error)) => Err(error),
                (Ok(_), Ok(_)) => unreachable!(),
            }
        }
    }
}

fn process_state(pid: u32) -> Result<HandleState, String> {
    let Some(handle) = open_query(pid, PROCESS_ACCESS_RIGHTS(0), "无法核对客户端进程路径，未关闭程序")? else {
        return Ok(HandleState::Exited);
    };
    inspect_handle(handle.0)
}

fn process_path(handle: HANDLE) -> Result<PathBuf, String> {
    let mut name = vec![0u16; 32768];
    let mut length = name.len() as u32;
    unsafe { QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut length) }
        .map_err(|_| "无法重新核对客户端进程，未结束程序")?;
    paths::checked(&PathBuf::from(String::from_utf16(&name[..length as usize]).map_err(|_| "客户端进程路径无效")?), false)
}

fn terminate(pid: u32, expected: &Path, started: u64) -> Result<(), String> {
    let handle = match open_query(pid, PROCESS_TERMINATE, "无法结束客户端，请先手动关闭程序") {
        Ok(Some(handle)) => handle,
        Ok(None) => return Ok(()),
        Err(deny) => {
            return match process_state(pid) {
                Ok(HandleState::Exited | HandleState::Exiting(_)) => Ok(()),
                _ => Err(deny),
            };
        }
    };
    let (actual, creation) = match inspect_handle(handle.0)? {
        HandleState::Exited | HandleState::Exiting(_) => return Ok(()),
        HandleState::Active(actual, creation) => (actual, creation),
    };
    if creation != started { return Err("客户端进程已变化，未结束新进程".into()); }
    if !paths::same(&actual, expected) {
        return Err("客户端进程路径已变化，未结束程序".into());
    }
    match unsafe { TerminateProcess(handle.0, 0) } {
        Ok(()) => Ok(()),
        Err(_) if process_exiting(handle.0) => Ok(()),
        Err(_) => Err("客户端未能关闭，请手动关闭后重试".into()),
    }
}

fn remaining(executable: &Path, original: &[(u32, PathBuf, u64)], include_all_args: bool) -> Result<Vec<(u32, PathBuf, u64)>, String> {
    let mut current = targets(executable, include_all_args)?;
    let system = system();
    for (id, path, started) in original {
        if current.iter().any(|(current_id, _, _)| current_id == id) { continue; }
        if let Some(process) = system.process(sysinfo::Pid::from_u32(*id)) {
            match process_state(*id)? {
                HandleState::Exited => continue,
                HandleState::Exiting(creation) => {
                    if creation.is_some_and(|creation| creation != *started) { continue; }
                    current.push((*id, path.clone(), *started));
                }
                HandleState::Active(actual, creation) => {
                    if creation != *started { continue; }
                    if let Some(observed) = observed_exe(process) {
                        if !paths::same(observed, path) { return Err("客户端进程路径已变化，未结束程序".into()); }
                    }
                    if !paths::same(&actual, path) { return Err("客户端进程路径已变化，未结束程序".into()); }
                    current.push((*id, path.clone(), *started));
                }
            }
        }
    }
    Ok(current)
}

fn spawned_from_known(system: &sysinfo::System, pid: u32, known: &HashMap<u32, (PathBuf, u64)>, root_dir: &Path) -> bool {
    let mut current = system.process(sysinfo::Pid::from_u32(pid));
    let mut seen = HashSet::from([pid]);
    while let Some(process) = current {
        let Some(parent_pid) = process.parent().map(|id| id.as_u32()) else { return false; };
        if !seen.insert(parent_pid) { return false; }
        let Some(parent) = system.process(sysinfo::Pid::from_u32(parent_pid)) else { return false; };
        if parent.start_time() > process.start_time() { return false; }
        if known.contains_key(&parent_pid) {
            return observed_exe(process).is_some_and(|exe| paths::checked(exe, false).is_ok_and(|checked| checked.starts_with(root_dir)));
        }
        current = Some(parent);
    }
    false
}

pub fn close(executable: &Path, include_all_args: bool) -> Result<(), String> {
    let original = targets(executable, include_all_args)?;
    if original.is_empty() { return Ok(()); }
    let selected: HashSet<_> = original.iter().map(|(id, _, _)| *id).collect();
    let mut window_state = CloseWindowState { selected: &selected, sent: false };
    unsafe { EnumWindows(Some(close_window), LPARAM(&mut window_state as *mut _ as isize)) }
        .map_err(|_| "无法请求客户端关闭")?;
    if window_state.sent {
        let grace = Instant::now() + Duration::from_secs(8);
        while Instant::now() < grace {
            if remaining(executable, &original, include_all_args)?.is_empty() { return Ok(()); }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let root_dir = executable.parent().ok_or("客户端安装目录不可用")?;
    let known: HashMap<_, _> = original.iter().map(|(id, path, started)| (*id, (path.clone(), *started))).collect();
    let mut active = remaining(executable, &original, include_all_args)?;
    let snapshot = system();
    for (id, path, started) in &active {
        let matches_known = known.get(id).is_some_and(|(before, at)| paths::same(before, path) && *at == *started);
        if !matches_known && !spawned_from_known(&snapshot, *id, &known, root_dir) {
            return Err("客户端在关闭期间产生了新进程，请手动关闭后重试".into());
        }
    }
    let active_ids: HashSet<u32> = active.iter().map(|(id, _, _)| *id).collect();
    active.sort_by_key(|(id, path, _)| {
        let has_active_parent = snapshot.process(sysinfo::Pid::from_u32(*id))
            .and_then(|process| process.parent())
            .is_some_and(|parent| active_ids.contains(&parent.as_u32()));
        (usize::from(has_active_parent), usize::from(!paths::same(path, executable)))
    });
    for (id, path, started) in active {
        terminate(id, &path, started)?;
    }
    drop(known);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if remaining(executable, &original, include_all_args)?.is_empty() { return Ok(()); }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("客户端进程尚未全部退出，未写入凭证".into())
}

pub fn start(executable: &Path, proxy: Option<&super::super::proxy::LaunchProxy>, extra_args: &[String]) -> Result<(), String> {
    paths::checked(executable, false)?;
    if running(executable, false)? { return Err("客户端已经运行，未再次启动".into()); }
    let mut command = std::process::Command::new(executable);
    command
        .current_dir(executable.parent().ok_or("客户端安装目录不可用")?)
        .creation_flags(0x08000000)
        .args(extra_args);
    if let Some(proxy) = proxy {
        for key in ["http_proxy", "https_proxy", "all_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            command.env_remove(key);
        }
        command
            .env("HTTP_PROXY", &proxy.url)
            .env("HTTPS_PROXY", &proxy.url)
            .env("ALL_PROXY", &proxy.url)
            .env("NO_PROXY", "localhost,127.0.0.1,::1")
            .arg(format!("--proxy-server={}", proxy.url));
    }
    let mut child = command.spawn().map_err(|_| "凭证已切换，但客户端未能启动")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if running(executable, false)? { return Ok(()); }
        if child.try_wait().map_err(|_| "客户端启动结果未确认")?.is_some() { break; }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("凭证已切换，但客户端启动结果未确认".into())
}

fn isolated_root_pids(system: &mut sysinfo::System, executable: &Path, user_data_dir: &Path) -> HashSet<u32> {
    let target_key = isolated::normalize_dir_key(user_data_dir);
    let candidates: Vec<_> = system.processes().iter().filter(|(_, process)| {
        observed_exe(process).is_some_and(|path| paths::same(path, executable))
            && !has_isolated_gemini_dir(process.cmd())
            && !is_non_main_cmd(process.cmd())
            && isolated::extract_user_data_dir(process.cmd())
                .is_some_and(|dir| isolated::normalize_dir_key(&dir) == target_key)
    }).map(|(pid, _)| *pid).collect();
    let node_pids = run_as_node_pids(system, &candidates);
    candidates
        .into_iter()
        .map(|pid| pid.as_u32())
        .filter(|pid| !node_pids.contains(pid))
        .collect()
}

fn isolated_targets(executable: &Path, user_data_dir: &Path) -> Result<Vec<(u32, PathBuf, u64)>, String> {
    let executable = paths::checked(executable, false)?;
    let mut system = system();
    let root = executable.parent().ok_or("客户端安装目录不可用")?;
    let current = std::process::id();
    let roots = isolated_root_pids(&mut system, &executable, user_data_dir);
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let selected = expand_descendants(&system, &roots, root);
    if selected.contains(&current) {
        return Err("不能关闭主程序自己的进程".into());
    }
    verified_processes(&system, &selected, root)
}

pub fn running_isolated(executable: &Path, user_data_dir: &Path) -> Result<bool, String> {
    Ok(!isolated_targets(executable, user_data_dir)?.is_empty())
}

pub fn running_isolated_dirs(managed_root: &Path) -> HashSet<String> {
    let root_key = isolated::normalize_dir_key(managed_root);
    if root_key.is_empty() {
        return HashSet::new();
    }
    let system = system();
    let mut active = HashSet::new();
    for (_, process) in system.processes() {
        if has_isolated_gemini_dir(process.cmd()) || is_non_main_cmd(process.cmd()) {
            continue;
        }
        let Some(dir) = isolated::extract_user_data_dir(process.cmd()) else {
            continue;
        };
        let key = isolated::normalize_dir_key(&dir);
        if key.len() > root_key.len()
            && key.starts_with(&root_key)
            && key.as_bytes().get(root_key.len()) == Some(&b'\\')
        {
            active.insert(key);
        }
    }
    active
}

pub fn close_isolated(executable: &Path, user_data_dir: &Path) -> Result<bool, String> {
    let original = isolated_targets(executable, user_data_dir)?;
    if original.is_empty() {
        return Ok(false);
    }
    let selected: HashSet<_> = original.iter().map(|(id, _, _)| *id).collect();
    let mut window_state = CloseWindowState { selected: &selected, sent: false };
    unsafe { EnumWindows(Some(close_window), LPARAM(&mut window_state as *mut _ as isize)) }
        .map_err(|_| "无法请求独立窗口关闭")?;
    if window_state.sent {
        let grace = Instant::now() + Duration::from_secs(8);
        while Instant::now() < grace {
            if isolated_targets(executable, user_data_dir)?.is_empty() {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let mut active = isolated_targets(executable, user_data_dir)?;
    let snapshot = system();
    let active_ids: HashSet<u32> = active.iter().map(|(id, _, _)| *id).collect();
    active.sort_by_key(|(id, path, _)| {
        let has_active_parent = snapshot
            .process(sysinfo::Pid::from_u32(*id))
            .and_then(|process| process.parent())
            .is_some_and(|parent| active_ids.contains(&parent.as_u32()));
        (usize::from(has_active_parent), usize::from(!paths::same(path, executable)))
    });
    for (id, path, started) in active {
        terminate(id, &path, started)?;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if isolated_targets(executable, user_data_dir)?.is_empty() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("独立窗口进程尚未全部退出，请手动关闭后重试".into())
}

struct FocusWindowState<'a> {
    selected: &'a HashSet<u32>,
    focused: bool,
}

unsafe extern "system" fn focus_window(
    window: windows::Win32::Foundation::HWND,
    value: LPARAM,
) -> windows::core::BOOL {
    let state = &mut *(value.0 as *mut FocusWindowState<'_>);
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    if state.selected.contains(&pid) && IsWindowVisible(window).as_bool() {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        let _ = BringWindowToTop(window);
        let _ = SetForegroundWindow(window);
        state.focused = true;
        return windows::core::BOOL(0);
    }
    windows::core::BOOL(1)
}

pub fn focus_isolated(executable: &Path, user_data_dir: &Path) -> Result<bool, String> {
    let executable = paths::checked(executable, false)?;
    let mut sys = system();
    let roots = isolated_root_pids(&mut sys, &executable, user_data_dir);
    if roots.is_empty() {
        return Ok(false);
    }
    let mut state = FocusWindowState { selected: &roots, focused: false };
    let _ = unsafe { EnumWindows(Some(focus_window), LPARAM(&mut state as *mut _ as isize)) };
    Ok(state.focused)
}

pub fn start_isolated(
    executable: &Path,
    user_data_dir: &Path,
    proxy: Option<&super::super::proxy::LaunchProxy>,
    args: &[String],
    env_vars: &[(String, String)],
) -> Result<(), String> {
    paths::checked(executable, false)?;
    if running_isolated(executable, user_data_dir)? {
        return Err("该账号的独立窗口已经在运行，未再次启动".into());
    }
    let mut command = std::process::Command::new(executable);
    command
        .current_dir(executable.parent().ok_or("客户端安装目录不可用")?)
        .creation_flags(0x08000000)
        .args(args);
    for (key, value) in env_vars {
        command.env(key, value);
    }
    if let Some(proxy) = proxy {
        for key in ["http_proxy", "https_proxy", "all_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            command.env_remove(key);
        }
        command
            .env("HTTP_PROXY", &proxy.url)
            .env("HTTPS_PROXY", &proxy.url)
            .env("ALL_PROXY", &proxy.url)
            .env("NO_PROXY", "localhost,127.0.0.1,::1")
            .arg(format!("--proxy-server={}", proxy.url));
    }
    let mut child = command.spawn().map_err(|_| "凭证已准备，但独立窗口未能启动")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if running_isolated(executable, user_data_dir)? {
            return Ok(());
        }
        if child.try_wait().map_err(|_| "独立窗口启动结果未确认")?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("凭证已准备，但独立窗口启动结果未确认".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_and_terminate_tolerate_exiting_process() {
        let comspec = std::env::var_os("ComSpec").map(PathBuf::from).expect("ComSpec missing");
        for force_kill in [false, true] {
            for _ in 0..5 {
                let args: &[&str] = if force_kill {
                    &["/c", "for /L %i in (1,1,1000000) do @rem"]
                } else {
                    &["/c", "exit", "0"]
                };
                let mut child = std::process::Command::new(&comspec)
                    .args(args)
                    .creation_flags(0x08000000)
                    .spawn()
                    .expect("spawn cmd.exe");
                let pid = child.id();
                let handle = open_query(pid, PROCESS_TERMINATE, "open failed").expect("open_query");
                let Some(handle) = handle else {
                    let _ = child.wait();
                    continue;
                };
                let active = match inspect_handle(handle.0).expect("initial inspect") {
                    HandleState::Active(path, started) => Some((path, started)),
                    HandleState::Exited | HandleState::Exiting(_) => None,
                };
                if force_kill {
                    if let Some((path, started)) = &active {
                        terminate(pid, path, *started).expect("terminate should succeed");
                    }
                }
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut saw_exited = false;
                while Instant::now() < deadline {
                    match inspect_handle(handle.0).expect("inspect across exit must not fail") {
                        HandleState::Exited => {
                            saw_exited = true;
                            break;
                        }
                        HandleState::Active(_, _) | HandleState::Exiting(_) => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    }
                }
                assert!(saw_exited, "process handle did not signal exit in time");
                if let Some((path, started)) = active {
                    terminate(pid, &path, started).expect("terminate after exit must be idempotent");
                }
                let _ = child.wait();
            }
        }
    }
}
