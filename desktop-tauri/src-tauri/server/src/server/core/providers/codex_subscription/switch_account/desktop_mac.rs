//! macOS 桌面端实现：`.app` 发现、先退后写进程清理，以及支持双路代理注入的重启。

#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::desktop::{
    build_chromium_args, build_env_overrides, DesktopTarget, LaunchOutcome, LaunchPlan,
    ProxyInjectMode, PROXY_ENV_KEYS,
};

pub(super) fn resolve_bundle_executable(app_path: &Path) -> Option<PathBuf> {
    let macos_dir = app_path.join("Contents").join("MacOS");
    if !macos_dir.is_dir() {
        return None;
    }
    if let Ok(plist) = std::fs::read_to_string(app_path.join("Contents").join("Info.plist")) {
        if let Some(key_pos) = plist.find("<key>CFBundleExecutable</key>") {
            let tail = &plist[key_pos + "<key>CFBundleExecutable</key>".len()..];
            if let Some(s) = tail.find("<string>") {
                let after = &tail[s + "<string>".len()..];
                if let Some(e) = after.find("</string>") {
                    let name = after[..e].trim();
                    if !name.is_empty() && !name.contains(['/', '\\']) {
                        let candidate = macos_dir.join(name);
                        if candidate.is_file() {
                            return Some(candidate);
                        }
                    }
                }
            }
        }
    }
    for fallback in ["Codex", "ChatGPT"] {
        let candidate = macos_dir.join(fallback);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn discover_app() -> Option<DesktopTarget> {
    let home = crate::server::core::system_info::home_dir();
    let candidates = [
        (PathBuf::from("/Applications/Codex.app"), "Codex"),
        (home.join("Applications/Codex.app"), "Codex"),
        (PathBuf::from("/Applications/ChatGPT.app"), "ChatGPT"),
        (home.join("Applications/ChatGPT.app"), "ChatGPT"),
    ];
    for (app_path, name) in candidates {
        if app_path.is_dir() {
            let executable = resolve_bundle_executable(&app_path);
            return Some(DesktopTarget::MacOsApp {
                app_path,
                executable,
                app_name: name.to_string(),
            });
        }
    }
    None
}

pub(super) fn collect_target_pids(target: &DesktopTarget) -> Vec<u32> {
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::OnlyIfNotSet),
    );
    let self_pid = std::process::id();
    let mut pids = Vec::new();
    for (pid, proc_entry) in system.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == self_pid {
            continue;
        }
        let Some(exe) = proc_entry.exe().filter(|p| !p.as_os_str().is_empty()) else {
            continue;
        };
        let matched = match target {
            DesktopTarget::MacOsApp { app_path, .. } => exe.starts_with(app_path),
            DesktopTarget::CustomExecutable { executable } => exe == executable,
            DesktopTarget::WindowsMsix { .. } => false,
        };
        if matched {
            pids.push(pid_u32);
        }
    }
    pids
}

pub(super) fn close_target(target: &DesktopTarget) -> Result<(), String> {
    if collect_target_pids(target).is_empty() {
        return Ok(());
    }
    if let DesktopTarget::MacOsApp { app_name, .. } = target {
        let script = format!("tell application \"{app_name}\" to quit");
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .output();
        let grace = Instant::now() + Duration::from_secs(8);
        while Instant::now() < grace {
            if collect_target_pids(target).is_empty() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    for pid in collect_target_pids(target) {
        unsafe {
            let _ = libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if collect_target_pids(target).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    for pid in collect_target_pids(target) {
        unsafe {
            let _ = libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    let hard_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < hard_deadline {
        if collect_target_pids(target).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("Codex 桌面端进程尚未全部退出，未写入新凭证，请先手动关闭后重试".to_string())
}

pub(super) fn launch_target(
    target: &DesktopTarget,
    plan: &LaunchPlan,
) -> Result<LaunchOutcome, String> {
    let before: HashSet<u32> = collect_target_pids(target).into_iter().collect();
    let wait_started = |timeout: Duration| -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if collect_target_pids(target)
                .into_iter()
                .any(|pid| !before.contains(&pid))
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        false
    };

    let spawn_direct = |executable: &Path| -> Result<LaunchOutcome, String> {
        let mut command = std::process::Command::new(executable);
        if !matches!(plan.proxy, ProxyInjectMode::Inherit) {
            for key in PROXY_ENV_KEYS {
                command.env_remove(key);
            }
        }
        if plan.codex_home_override.is_some() {
            command.env_remove("CODEX_HOME");
        }
        for (k, v) in build_env_overrides(&plan.proxy, plan.codex_home_override.as_deref()) {
            command.env(k, v);
        }
        command.args(build_chromium_args(&plan.extra_args, &plan.proxy));
        command
            .spawn()
            .map_err(|e| format!("启动 Codex 桌面端失败：{e}"))?;
        if wait_started(Duration::from_secs(8)) {
            Ok(LaunchOutcome {
                method: "macos_exec",
                note: None,
            })
        } else {
            Err("未能确认 Codex App 启动成功，请手动打开".to_string())
        }
    };

    match target {
        DesktopTarget::CustomExecutable { executable } => spawn_direct(executable),
        DesktopTarget::MacOsApp {
            app_path,
            executable,
            ..
        } => {
            if plan.needs_injection() {
                if let Some(bin) = executable {
                    return spawn_direct(bin);
                }
            }
            let mut command = std::process::Command::new("open");
            command.arg("-a").arg(app_path);
            let args = build_chromium_args(&plan.extra_args, &plan.proxy);
            if !args.is_empty() {
                command.arg("--args").args(&args);
            }
            let ok = command.status().is_ok_and(|s| s.success());
            if ok && wait_started(Duration::from_secs(8)) {
                let note = if plan.needs_injection() {
                    Some("未能定位应用内主程序文件，已通过系统启动并透传参数（环境变量可能未生效）".to_string())
                } else {
                    None
                };
                Ok(LaunchOutcome {
                    method: "macos_open",
                    note,
                })
            } else {
                Err("未能自动重新拉起 Codex App，请手动打开".to_string())
            }
        }
        DesktopTarget::WindowsMsix { .. } => Err("当前系统不支持 Windows MSIX 目标".to_string()),
    }
}
