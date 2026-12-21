//! Windows 桌面端实现：MSIX 注册表发现、按路径精准关闭进程树，以及三级代理注入启动。

#![cfg(windows)]

use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, LPARAM, RPC_E_CHANGED_MODE,
    STILL_ACTIVE, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, IApplicationActivationManager, AO_NONE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};

use super::desktop::{
    build_chromium_args, build_env_overrides, DesktopTarget, LaunchOutcome, LaunchPlan,
    ProxyInjectMode, PROXY_ENV_KEYS,
};
use super::manifest::{
    build_desktop_package_inner_script, encode_utf16le_base64, escape_ps_single_quoted,
    is_safe_msix_token, join_windows_args, parse_appx_manifest, parse_msix_package_full_name,
    summarize_powershell_stderr,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PACKAGES_SUBKEY: &str =
    "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";

struct RegKey(HKEY);
impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

struct ProcHandle(HANDLE);
impl Drop for ProcHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Clone)]
pub(super) struct MatchedProc {
    pub pid: u32,
    pub path: PathBuf,
    pub started: u64,
    pub is_root: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn reg_text(key: &RegKey, name: &str) -> Option<String> {
    let name = wide(name);
    let mut kind = REG_VALUE_TYPE::default();
    let mut bytes = 0u32;
    unsafe {
        if RegQueryValueExW(
            key.0,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut bytes),
        )
        .0 != 0
            || !matches!(kind, REG_SZ | REG_EXPAND_SZ)
            || bytes > 65536
            || bytes % 2 != 0
        {
            return None;
        }
        let mut data = vec![0u16; bytes as usize / 2 + 1];
        if RegQueryValueExW(
            key.0,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(data.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .0 != 0
        {
            return None;
        }
        let end = data.iter().position(|v| *v == 0).unwrap_or(data.len());
        String::from_utf16(&data[..end]).ok()
    }
}

fn normalize_win_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.trim_end_matches('\\').to_ascii_lowercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalize_win_path(a) == normalize_win_path(b)
}

fn is_codex_windowsapps_path(path: &Path) -> bool {
    let norm = normalize_win_path(path);
    norm.contains(r"\windowsapps\openai.codex_")
        || norm.contains(r"\windowsapps\openai.codexbeta_")
}

fn is_excluded_service_exe(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("codex-windows-sandbox-service.exe")
                || name.eq_ignore_ascii_case("elevation_service.exe")
        })
}

fn is_codex_gui_exe_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("chatgpt.exe") || name.eq_ignore_ascii_case("codex.exe")
        })
}

fn is_in_resources_dir(path: &Path) -> bool {
    normalize_win_path(path).contains(r"\resources\")
}

fn resolve_execution_alias(package_family_name: &str, alias_name: &str) -> Option<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let apps_dir = local_app_data.join("Microsoft").join("WindowsApps");
    let per_pkg = apps_dir.join(package_family_name).join(alias_name);
    if std::fs::symlink_metadata(&per_pkg).is_ok() {
        return Some(per_pkg);
    }
    let global_alias = apps_dir.join(alias_name);
    if std::fs::symlink_metadata(&global_alias).is_ok() {
        return Some(global_alias);
    }
    None
}

pub(super) fn discover_msix() -> Option<DesktopTarget> {
    let subkey = wide(PACKAGES_SUBKEY);
    let mut parent_handle = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut parent_handle,
        )
    };
    if opened.0 != 0 {
        return None;
    }
    let parent = RegKey(parent_handle);

    let mut candidates: Vec<(bool, [u64; 4], DesktopTarget)> = Vec::new();
    for index in 0..8192u32 {
        let mut name_buf = [0u16; 512];
        let mut name_len = name_buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                parent.0,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if status.0 == 259 {
            break;
        }
        if status.0 != 0 {
            continue;
        }
        let Ok(full_name) = String::from_utf16(&name_buf[..name_len as usize]) else {
            continue;
        };
        let Some((pkg_name, ver_num, family_name)) = parse_msix_package_full_name(&full_name)
        else {
            continue;
        };

        let mut item_handle = HKEY::default();
        let opened_item = unsafe {
            RegOpenKeyExW(
                parent.0,
                PCWSTR(name_buf.as_ptr()),
                None,
                KEY_READ,
                &mut item_handle,
            )
        };
        if opened_item.0 != 0 {
            continue;
        }
        let item = RegKey(item_handle);
        let Some(root_str) = reg_text(&item, "PackageRootFolder") else {
            continue;
        };
        let install_root = PathBuf::from(root_str.trim());
        let manifest_path = install_root.join("AppxManifest.xml");
        let Ok(xml) = std::fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Some(entry) = parse_appx_manifest(&xml) else {
            continue;
        };
        let rel_exe = entry.executable.replace('/', "\\");
        let executable = install_root.join(&rel_exe);
        if std::fs::symlink_metadata(&executable).is_err() {
            continue;
        }
        let execution_alias = entry
            .execution_alias
            .as_deref()
            .and_then(|alias| resolve_execution_alias(&family_name, alias));
        let version = format!(
            "{}.{}.{}.{}",
            ver_num[0], ver_num[1], ver_num[2], ver_num[3]
        );
        let is_stable = pkg_name.eq_ignore_ascii_case("OpenAI.Codex");
        candidates.push((
            is_stable,
            ver_num,
            DesktopTarget::WindowsMsix {
                executable,
                install_root,
                package_family_name: family_name,
                app_id: entry.app_id,
                execution_alias,
                version,
            },
        ));
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, _, target)| target)
}

fn snapshot_system() -> sysinfo::System {
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::OnlyIfNotSet),
    );
    system
}

fn open_proc(pid: u32, extra: PROCESS_ACCESS_RIGHTS) -> Option<ProcHandle> {
    let flags = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | extra;
    unsafe { OpenProcess(flags, false, pid) }
        .ok()
        .map(ProcHandle)
}

fn proc_exited(handle: HANDLE) -> bool {
    unsafe { WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 }
}

fn proc_exiting(handle: HANDLE) -> bool {
    if proc_exited(handle) {
        return true;
    }
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(handle, &mut code).is_ok() && code != STILL_ACTIVE.0 as u32 }
}

fn proc_path(handle: HANDLE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    String::from_utf16(&buf[..len as usize])
        .ok()
        .map(PathBuf::from)
}

fn proc_started(handle: HANDLE) -> Option<u64> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user).ok()?;
    }
    Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

fn query_active_proc(pid: u32) -> Option<(PathBuf, u64)> {
    let handle = open_proc(pid, PROCESS_ACCESS_RIGHTS(0))?;
    if proc_exited(handle.0) {
        return None;
    }
    let path = proc_path(handle.0)?;
    let started = proc_started(handle.0)?;
    Some((path, started))
}

fn matches_root(target: &DesktopTarget, exe: &Path) -> bool {
    if is_excluded_service_exe(exe) {
        return false;
    }
    match target {
        DesktopTarget::WindowsMsix { executable, .. } => {
            same_path(exe, executable)
                || (is_codex_windowsapps_path(exe)
                    && is_codex_gui_exe_name(exe)
                    && !is_in_resources_dir(exe))
        }
        DesktopTarget::CustomExecutable { executable } => same_path(exe, executable),
        DesktopTarget::MacOsApp { .. } => false,
    }
}

fn matches_scope(target: &DesktopTarget, exe: &Path) -> bool {
    if is_excluded_service_exe(exe) {
        return false;
    }
    match target {
        DesktopTarget::WindowsMsix { install_root, .. } => {
            let norm = normalize_win_path(exe);
            let root_norm = normalize_win_path(install_root);
            norm.starts_with(&root_norm) || is_codex_windowsapps_path(exe)
        }
        DesktopTarget::CustomExecutable { executable } => {
            if let Some(parent) = executable.parent() {
                normalize_win_path(exe).starts_with(&normalize_win_path(parent))
            } else {
                same_path(exe, executable)
            }
        }
        DesktopTarget::MacOsApp { .. } => false,
    }
}

pub(super) fn collect_target_processes(target: &DesktopTarget) -> Vec<MatchedProc> {
    let system = snapshot_system();
    let self_pid = std::process::id();

    let mut roots: HashSet<u32> = HashSet::new();
    let mut stray_helpers: HashSet<u32> = HashSet::new();

    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == self_pid {
            continue;
        }
        let Some(exe) = process.exe().filter(|p| !p.as_os_str().is_empty()) else {
            continue;
        };
        if matches_root(target, exe) {
            roots.insert(pid_u32);
        } else if matches!(target, DesktopTarget::WindowsMsix { .. })
            && is_codex_windowsapps_path(exe)
            && !is_excluded_service_exe(exe)
            && exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.eq_ignore_ascii_case("codex.exe")
                    || n.eq_ignore_ascii_case("codex-computer-use-swift.exe")
            })
        {
            stray_helpers.insert(pid_u32);
        }
    }

    let mut selected: HashSet<u32> = roots.union(&stray_helpers).copied().collect();
    for _ in 0..32 {
        let mut changed = false;
        for (pid, process) in system.processes() {
            let pid_u32 = pid.as_u32();
            if pid_u32 == self_pid || selected.contains(&pid_u32) {
                continue;
            }
            let Some(parent_pid) = process.parent().map(|p| p.as_u32()) else {
                continue;
            };
            if !selected.contains(&parent_pid) {
                continue;
            }
            if system
                .process(sysinfo::Pid::from_u32(parent_pid))
                .is_some_and(|parent| parent.start_time() > process.start_time())
            {
                continue;
            }
            if process
                .exe()
                .filter(|p| !p.as_os_str().is_empty())
                .is_some_and(|exe| matches_scope(target, exe))
            {
                changed |= selected.insert(pid_u32);
            }
        }
        if !changed {
            break;
        }
    }

    let mut result = Vec::new();
    for pid_u32 in selected {
        let Some((actual_path, started)) = query_active_proc(pid_u32) else {
            continue;
        };
        if !matches_scope(target, &actual_path) {
            continue;
        }
        result.push(MatchedProc {
            pid: pid_u32,
            path: actual_path,
            started,
            is_root: roots.contains(&pid_u32),
        });
    }
    result
}

fn collect_root_identities(target: &DesktopTarget) -> HashSet<(u32, u64)> {
    collect_target_processes(target)
        .into_iter()
        .filter(|p| p.is_root)
        .map(|p| (p.pid, p.started))
        .collect()
}

struct CloseWindowState<'a> {
    pids: &'a HashSet<u32>,
    sent: bool,
}

unsafe extern "system" fn enum_close_window(
    window: windows::Win32::Foundation::HWND,
    lparam: LPARAM,
) -> windows::core::BOOL {
    let state = &mut *(lparam.0 as *mut CloseWindowState<'_>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(window, Some(&mut pid));
    if state.pids.contains(&pid)
        && PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
    {
        state.sent = true;
    }
    windows::core::BOOL(1)
}

fn terminate_proc(proc_info: &MatchedProc) -> Result<(), String> {
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
            false,
            proc_info.pid,
        )
    } {
        Ok(h) => ProcHandle(h),
        Err(err) if err.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(()),
        Err(_) => {
            if query_active_proc(proc_info.pid).is_none() {
                return Ok(());
            }
            return Err("无法结束 Codex 桌面端进程，请手动关闭后重试".to_string());
        }
    };
    if proc_exited(handle.0) || proc_exiting(handle.0) {
        return Ok(());
    }
    let Some(actual) = proc_path(handle.0) else {
        return if proc_exiting(handle.0) {
            Ok(())
        } else {
            Err("无法核对 Codex 桌面端进程路径，请手动关闭后重试".to_string())
        };
    };
    let Some(started) = proc_started(handle.0) else {
        return if proc_exiting(handle.0) {
            Ok(())
        } else {
            Err("无法核对 Codex 桌面端进程时间，请手动关闭后重试".to_string())
        };
    };
    if started != proc_info.started || !same_path(&actual, &proc_info.path) {
        return Ok(());
    }
    match unsafe { TerminateProcess(handle.0, 0) } {
        Ok(()) => Ok(()),
        Err(_) if proc_exiting(handle.0) => Ok(()),
        Err(_) => Err("Codex 桌面端未能关闭，请手动关闭后重试".to_string()),
    }
}

pub(super) fn close_target(target: &DesktopTarget) -> Result<(), String> {
    let initial = collect_target_processes(target);
    if initial.is_empty() {
        return Ok(());
    }
    let pids: HashSet<u32> = initial.iter().map(|p| p.pid).collect();
    let mut window_state = CloseWindowState {
        pids: &pids,
        sent: false,
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_close_window),
            LPARAM(&mut window_state as *mut _ as isize),
        )
    };
    if window_state.sent {
        let grace = Instant::now() + Duration::from_secs(8);
        while Instant::now() < grace {
            if collect_target_processes(target).is_empty() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    let mut remaining = collect_target_processes(target);
    if remaining.is_empty() {
        return Ok(());
    }
    // 先结束父/主界面进程，再清扫子进程，避免主进程在收尾时重新拉起辅助进程。
    let snap = snapshot_system();
    let active_pids: HashSet<u32> = remaining.iter().map(|p| p.pid).collect();
    let parent_map: HashMap<u32, bool> = remaining
        .iter()
        .map(|p| {
            let has_active_parent = snap
                .process(sysinfo::Pid::from_u32(p.pid))
                .and_then(|proc_entry| proc_entry.parent())
                .is_some_and(|parent| active_pids.contains(&parent.as_u32()));
            (p.pid, has_active_parent)
        })
        .collect();
    remaining.sort_by_key(|p| {
        (
            usize::from(*parent_map.get(&p.pid).unwrap_or(&false)),
            usize::from(!p.is_root),
        )
    });
    for proc_info in &remaining {
        terminate_proc(proc_info)?;
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if collect_target_processes(target).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err("Codex 桌面端进程尚未全部退出，未写入新凭证，请先手动关闭客户端后重试".to_string())
}

fn wait_for_new_root(
    target: &DesktopTarget,
    before: &HashSet<(u32, u64)>,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let now = collect_root_identities(target);
        if now.iter().any(|entry| !before.contains(entry)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    false
}

fn apply_command_env(command: &mut std::process::Command, plan: &LaunchPlan) {
    if !matches!(plan.proxy, ProxyInjectMode::Inherit) {
        for key in PROXY_ENV_KEYS {
            command.env_remove(key);
        }
    }
    if plan.codex_home_override.is_some() {
        command.env_remove("CODEX_HOME");
    }
    for (key, value) in build_env_overrides(&plan.proxy, plan.codex_home_override.as_deref()) {
        command.env(key, value);
    }
}

fn launch_via_desktop_package(
    target: &DesktopTarget,
    executable: &Path,
    package_family_name: &str,
    app_id: &str,
    plan: &LaunchPlan,
    before: &HashSet<(u32, u64)>,
) -> Result<bool, String> {
    if !is_safe_msix_token(package_family_name) || !is_safe_msix_token(app_id) {
        return Err("MSIX 包标识格式无效，已跳过容器启动".to_string());
    }
    let working_dir = executable
        .parent()
        .ok_or_else(|| "无法确定桌面端工作目录".to_string())?;
    let args = build_chromium_args(&plan.extra_args, &plan.proxy);
    let clear_proxy = !matches!(plan.proxy, ProxyInjectMode::Inherit);
    let envs = build_env_overrides(&plan.proxy, plan.codex_home_override.as_deref());
    let inner = build_desktop_package_inner_script(
        executable,
        working_dir,
        &args,
        clear_proxy,
        &envs,
    );
    let inner_encoded = encode_utf16le_base64(&inner);
    let pfn_lit = escape_ps_single_quoted(package_family_name);
    let app_lit = escape_ps_single_quoted(app_id);
    let outer = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $psExe = Join-Path $env:SystemRoot 'System32\\WindowsPowerShell\\v1.0\\powershell.exe'\n\
         Invoke-CommandInDesktopPackage -PackageFamilyName '{pfn_lit}' -AppId '{app_lit}' \
         -Command $psExe -Args '-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {inner_encoded}' \
         -PreventBreakaway\n"
    );
    let outer_encoded = encode_utf16le_base64(&outer);

    let ps_exe = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    let output = std::process::Command::new(ps_exe)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &outer_encoded,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("调用容器启动命令失败：{e}"))?;

    if !output.status.success() {
        let raw_stderr = String::from_utf8_lossy(&output.stderr);
        let detail = summarize_powershell_stderr(&raw_stderr).unwrap_or_else(|| {
            "容器启动返回失败（请确认 Windows 应用执行别名已开启，或开启开发者模式后重试）"
                .to_string()
        });
        return Err(detail);
    }

    Ok(wait_for_new_root(target, before, Duration::from_secs(10)))
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("初始化 Windows COM 失败：{hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn activation_manager_note(plan: &LaunchPlan) -> Option<String> {
    match &plan.proxy {
        ProxyInjectMode::Proxy { .. } => Some(
            "已通过 Windows 原生应用激活启动：已传入 Chromium 代理参数，但原生激活无法注入代理环境变量，后台子进程代理未必生效"
                .to_string(),
        ),
        ProxyInjectMode::Direct => Some(
            "已通过 Windows 原生应用激活启动：已传入 Chromium 直连参数，但原生激活无法覆盖代理环境变量，后台子进程仍可能沿用系统环境代理"
                .to_string(),
        ),
        ProxyInjectMode::Inherit => None,
    }
}

fn launch_via_activation_manager(
    target: &DesktopTarget,
    package_family_name: &str,
    app_id: &str,
    plan: &LaunchPlan,
    before: &HashSet<(u32, u64)>,
) -> Result<bool, String> {
    if !is_safe_msix_token(package_family_name) || !is_safe_msix_token(app_id) {
        return Err("MSIX 包标识格式无效，无法执行原生应用激活".to_string());
    }
    let _com = ComGuard::init_sta()?;
    let manager: IApplicationActivationManager = unsafe {
        CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
    }
    .map_err(|e| format!("创建 Windows 应用激活管理器失败：{e}"))?;

    let aumid = wide(&format!("{package_family_name}!{app_id}"));
    let args = build_chromium_args(&plan.extra_args, &plan.proxy);
    let joined_args = join_windows_args(&args);
    let args_wide = (!joined_args.is_empty()).then(|| wide(&joined_args));
    let args_pcwstr = args_wide
        .as_ref()
        .map_or(PCWSTR::null(), |buf| PCWSTR(buf.as_ptr()));

    unsafe { manager.ActivateApplication(PCWSTR(aumid.as_ptr()), args_pcwstr, AO_NONE) }
        .map_err(|e| format!("Windows 原生应用激活失败：{e}"))?;

    Ok(wait_for_new_root(target, before, Duration::from_secs(10)))
}

pub(super) fn launch_target(
    target: &DesktopTarget,
    plan: &LaunchPlan,
) -> Result<LaunchOutcome, String> {
    let before = collect_root_identities(target);
    match target {
        DesktopTarget::CustomExecutable { executable } => {
            let mut command = std::process::Command::new(executable);
            if let Some(parent) = executable.parent() {
                command.current_dir(parent);
            }
            command.creation_flags(CREATE_NO_WINDOW);
            apply_command_env(&mut command, plan);
            command.args(build_chromium_args(&plan.extra_args, &plan.proxy));
            command
                .spawn()
                .map_err(|e| format!("启动自定义 Codex 客户端失败：{e}"))?;
            if wait_for_new_root(target, &before, Duration::from_secs(8)) {
                Ok(LaunchOutcome {
                    method: "custom_exe",
                    note: None,
                })
            } else {
                Err("已尝试启动自定义客户端，但未检测到新进程，请确认路径是否正确".to_string())
            }
        }
        DesktopTarget::WindowsMsix {
            executable,
            package_family_name,
            app_id,
            execution_alias,
            ..
        } => {
            let mut alias_err: Option<String> = None;
            if let Some(alias) = execution_alias {
                let mut command = std::process::Command::new(alias);
                command.creation_flags(CREATE_NO_WINDOW);
                if plan.needs_injection() {
                    apply_command_env(&mut command, plan);
                    command.args(build_chromium_args(&plan.extra_args, &plan.proxy));
                }
                match command.spawn() {
                    Ok(_) => {
                        if wait_for_new_root(target, &before, Duration::from_secs(8)) {
                            return Ok(LaunchOutcome {
                                method: "app_execution_alias",
                                note: None,
                            });
                        }
                        alias_err = Some("通过官方应用别名启动后未检测到主界面进程".to_string());
                    }
                    Err(err) => {
                        alias_err = Some(format!("通过官方应用别名启动失败：{err}"));
                    }
                }
            }

            if plan.needs_injection() {
                let pkg_err = match launch_via_desktop_package(
                    target,
                    executable,
                    package_family_name,
                    app_id,
                    plan,
                    &before,
                ) {
                    Ok(true) => {
                        return Ok(LaunchOutcome {
                            method: "desktop_package",
                            note: None,
                        });
                    }
                    Ok(false) => {
                        "已通过 MSIX 容器尝试拉起客户端，但超时未检测到主界面进程".to_string()
                    }
                    Err(err) => format!("MSIX 容器注入启动失败：{err}"),
                };

                // 自定义 CODEX_HOME 依赖环境变量注入，不能在原生激活中静默丢弃。
                if plan.codex_home_override.is_some() {
                    let prefix = alias_err.map(|e| format!("{e}；")).unwrap_or_default();
                    return Err(format!(
                        "{prefix}{pkg_err}；已配置自定义 CODEX_HOME，无法回退到无环境变量注入的原生激活，请手动带 CODEX_HOME 启动客户端"
                    ));
                }

                match launch_via_activation_manager(
                    target,
                    package_family_name,
                    app_id,
                    plan,
                    &before,
                ) {
                    Ok(true) => {
                        return Ok(LaunchOutcome {
                            method: "app_activation_manager",
                            note: activation_manager_note(plan),
                        });
                    }
                    Ok(false) => {
                        let prefix = alias_err.map(|e| format!("{e}；")).unwrap_or_default();
                        return Err(format!(
                            "{prefix}{pkg_err}；已尝试 Windows 原生应用激活，但超时未检测到主界面进程，请手动打开客户端"
                        ));
                    }
                    Err(act_err) => {
                        let prefix = alias_err.map(|e| format!("{e}；")).unwrap_or_default();
                        return Err(format!("{prefix}{pkg_err}；{act_err}"));
                    }
                }
            }

            if let Ok(true) = launch_via_activation_manager(
                target,
                package_family_name,
                app_id,
                plan,
                &before,
            ) {
                return Ok(LaunchOutcome {
                    method: "app_activation_manager",
                    note: None,
                });
            }

            let shell_target = format!("shell:AppsFolder\\{package_family_name}!{app_id}");
            let _ = std::process::Command::new("explorer.exe")
                .arg(&shell_target)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("通过系统应用目录拉起客户端失败：{e}"))?;
            if wait_for_new_root(target, &before, Duration::from_secs(10)) {
                Ok(LaunchOutcome {
                    method: "shell_apps_folder",
                    note: None,
                })
            } else {
                Err("未能确认 Codex 桌面端启动成功，请手动打开客户端".to_string())
            }
        }
        DesktopTarget::MacOsApp { .. } => Err("当前系统不支持 macOS 应用包目标".to_string()),
    }
}
