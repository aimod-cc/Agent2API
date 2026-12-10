use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_service::service::{Service, ServiceAccess, ServiceExitCode, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use super::security::{self, error, Handle};
use crate::server::core::update::UpdateError;

pub(super) const NAME: &str = "Agent2API";
const KEY: &str = "SYSTEM\\CurrentControlSet\\Services\\Agent2API\\Parameters";
/// 等待新服务进入运行状态的上限（大于服务端 180 秒启动宽限，大库迁移期间不误报超时）。
const START_WAIT_TIMEOUT: Duration = Duration::from_secs(210);
/// 检测到服务退回已停止状态后的确认窗口：既允许 SCM 5 秒自动重启生效，又避免空等数分钟。
pub(super) const STOPPED_CONFIRM_WINDOW: Duration = Duration::from_secs(8);

#[derive(Clone)]
pub(super) struct Installation {
    pub root: PathBuf,
    pub ui: PathBuf,
    pub updates: PathBuf,
}

pub(super) fn installation() -> Result<Installation, UpdateError> {
    let root = PathBuf::from(reg_string("UpdateInstallDir")?);
    let updates = PathBuf::from(reg_string("UpdateWorkDir")?);
    let ui = root.join("ui");
    if !security::same_path(&updates, &root.join(".service-update")) {
        return Err(error("升级工作目录与已登记安装不匹配"));
    }
    security::protected(&root)?;
    security::protected(&updates)?;
    security::protected(&root.join("agent2api-server.exe"))?;
    security::protected(&ui)?;
    let data = crate::paths::config_dir();
    if security::within(&data, &ui) || security::within(&data, &updates) {
        return Err(error("账号数据目录不能位于待替换的界面或升级工作目录内"));
    }
    Ok(Installation { root, ui, updates })
}

pub(super) fn registered_root() -> Option<PathBuf> {
    reg_string("UpdateInstallDir").ok().map(PathBuf::from)
}

fn reg_string(name: &str) -> Result<String, UpdateError> {
    let key = security::wide(std::ffi::OsStr::new(KEY));
    let name = security::wide(std::ffi::OsStr::new(name));
    let mut buffer = vec![0u16; 32768];
    let mut bytes = (buffer.len() * 2) as u32;
    unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes)).ok()
    }.map_err(error)?;
    let units = bytes as usize / 2;
    let end = buffer[..units].iter().position(|value| *value == 0).unwrap_or(units);
    String::from_utf16(&buffer[..end]).map_err(error)
}

pub(super) fn open(control: bool) -> Result<Service, UpdateError> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).map_err(error)?;
    let mut access = ServiceAccess::QUERY_CONFIG | ServiceAccess::QUERY_STATUS;
    if control { access |= ServiceAccess::START | ServiceAccess::STOP; }
    manager.open_service(NAME, access).map_err(error)
}

pub(super) fn check_service(service: &Service, install: &Installation, expected_pid: Option<u32>) -> Result<(), UpdateError> {
    let config = service.query_config().map_err(error)?;
    let account = config.account_name.unwrap_or_default().to_string_lossy().to_lowercase();
    if account != "localsystem" && account != "local system" && account != "nt authority\\system" {
        return Err(error("当前服务使用自定义账号，一键更新不会修改其权限"));
    }
    let command = config.executable_path.to_string_lossy();
    let command = command.trim();
    let (path, arguments) = if let Some(rest) = command.strip_prefix('"') {
        rest.split_once('"').ok_or_else(|| error("服务启动路径格式错误"))?
    } else {
        command.split_once(char::is_whitespace).ok_or_else(|| error("服务启动参数缺少 --service"))?
    };
    if arguments.trim() != "--service"
        || !security::same_path(Path::new(path), &install.root.join("agent2api-server.exe"))
    {
        return Err(error("服务启动路径或参数与登记不匹配，请使用服务安装脚本修复"));
    }
    if let Some(pid) = expected_pid {
        let status = service.query_status().map_err(error)?;
        if status.process_id != Some(pid) || status.current_state != ServiceState::Running {
            return Err(error("运行进程与已登记 Windows 服务不匹配"));
        }
    }
    Ok(())
}

pub(super) fn process(pid: u32) -> Result<Handle, UpdateError> {
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) }
        .map(Handle).map_err(error)
}

pub(super) fn process_is(pid: u32, path: &Path) -> bool {
    let Ok(process) = process(pid) else { return false; };
    process_matches(&process, path)
}

fn process_matches(process: &Handle, path: &Path) -> bool {
    if unsafe { WaitForSingleObject(process.0, 0) } != WAIT_TIMEOUT { return false; }
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut size) }.is_err() {
        return false;
    }
    let path_found = String::from_utf16_lossy(&buffer[..size as usize]);
    security::same_path(Path::new(&path_found), path)
}

pub(super) fn process_started_at(process: &Handle) -> Result<u64, UpdateError> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) }.map_err(error)?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

pub(super) fn worker_running(pid: u32, created: u64, path: &Path) -> bool {
    let Ok(process) = process(pid) else { return false; };
    process_started_at(&process).ok() == Some(created) && process_matches(&process, path)
}

pub(super) fn stop(service: &Service, pid: u32) -> Result<(), UpdateError> {
    let process = process(pid)?;
    service.stop().map_err(error)?;
    wait_state(service, ServiceState::Stopped, Duration::from_secs(60))?;
    match unsafe { WaitForSingleObject(process.0, 30_000) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => Err(error("主服务尚未退出，未替换程序")),
        _ => Err(error("无法确认主服务已退出")),
    }
}

pub(super) fn start(service: &Service) -> Result<(), UpdateError> {
    if service.query_status().map_err(error)?.current_state == ServiceState::StopPending {
        wait_state(service, ServiceState::Stopped, Duration::from_secs(60))?;
    }
    if service.query_status().map_err(error)?.current_state == ServiceState::Stopped {
        service.start::<&str>(&[]).map_err(error)?;
    }
    wait_running(service, START_WAIT_TIMEOUT)
}

pub(super) fn state_label(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Stopped => "已停止",
        ServiceState::StartPending => "正在启动",
        ServiceState::StopPending => "正在停止",
        ServiceState::Running => "运行中",
        ServiceState::ContinuePending => "正在继续",
        ServiceState::PausePending => "正在暂停",
        ServiceState::Paused => "已暂停",
    }
}

pub(super) fn format_stopped_error(exit_code: ServiceExitCode) -> String {
    match exit_code {
        ServiceExitCode::NO_ERROR => "新服务启动后已提前退出，请查看服务日志 server.log".to_string(),
        ServiceExitCode::Win32(code) => {
            format!("新服务启动后已退出（系统退出码 {code}），请查看服务日志 server.log")
        }
        ServiceExitCode::ServiceSpecific(code) => {
            format!("新服务启动后已退出（服务退出码 {code}），请查看服务日志 server.log")
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WaitRunningStep {
    Ready,
    Continue,
    Failed(String),
}

fn evaluate_running_wait(
    state: ServiceState,
    exit_code: ServiceExitCode,
    now: Instant,
    deadline: Instant,
    stopped_since: &mut Option<Instant>,
) -> WaitRunningStep {
    match state {
        ServiceState::Running => return WaitRunningStep::Ready,
        ServiceState::Stopped => {
            let since = *stopped_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= STOPPED_CONFIRM_WINDOW {
                return WaitRunningStep::Failed(format_stopped_error(exit_code));
            }
        }
        _ => {
            *stopped_since = None;
        }
    }
    if now >= deadline {
        return WaitRunningStep::Failed(format!(
            "等待 Windows 服务进入运行状态超时（当前状态：{}）",
            state_label(state)
        ));
    }
    WaitRunningStep::Continue
}

fn wait_running(service: &Service, timeout: Duration) -> Result<(), UpdateError> {
    let deadline = Instant::now() + timeout;
    let mut stopped_since = None;
    loop {
        let status = service.query_status().map_err(error)?;
        match evaluate_running_wait(
            status.current_state,
            status.exit_code,
            Instant::now(),
            deadline,
            &mut stopped_since,
        ) {
            WaitRunningStep::Ready => return Ok(()),
            WaitRunningStep::Failed(message) => return Err(error(message)),
            WaitRunningStep::Continue => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn wait_state(service: &Service, state: ServiceState, timeout: Duration) -> Result<(), UpdateError> {
    let deadline = Instant::now() + timeout;
    loop {
        let current = service.query_status().map_err(error)?.current_state;
        if current == state { return Ok(()); }
        if Instant::now() >= deadline {
            return Err(error(format!(
                "等待 Windows 服务切换为「{}」超时（当前状态：{}）",
                state_label(state),
                state_label(current)
            )));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_wait_fails_early_when_service_stays_stopped() {
        let base = Instant::now();
        let deadline = base + Duration::from_secs(210);
        let mut stopped_since = None;

        // 初次看到 Stopped 还不直接判死，给 SCM 故障重启留出观察窗口。
        assert_eq!(
            evaluate_running_wait(
                ServiceState::Stopped,
                ServiceExitCode::ServiceSpecific(1),
                base,
                deadline,
                &mut stopped_since,
            ),
            WaitRunningStep::Continue
        );
        // 持续超过确认窗口后立刻报出具体退出码，无需等到 210 秒超时。
        let step = evaluate_running_wait(
            ServiceState::Stopped,
            ServiceExitCode::ServiceSpecific(1),
            base + STOPPED_CONFIRM_WINDOW,
            deadline,
            &mut stopped_since,
        );
        assert!(matches!(step, WaitRunningStep::Failed(msg) if msg.contains("服务退出码 1")));
    }

    #[test]
    fn running_wait_resets_stop_timer_if_service_restarts() {
        let base = Instant::now();
        let deadline = base + Duration::from_secs(210);
        let mut stopped_since = None;

        assert_eq!(
            evaluate_running_wait(
                ServiceState::Stopped,
                ServiceExitCode::NO_ERROR,
                base,
                deadline,
                &mut stopped_since,
            ),
            WaitRunningStep::Continue
        );
        // 5 秒后 SCM 自动重启进入 StartPending，停止计时被重置。
        assert_eq!(
            evaluate_running_wait(
                ServiceState::StartPending,
                ServiceExitCode::NO_ERROR,
                base + Duration::from_secs(5),
                deadline,
                &mut stopped_since,
            ),
            WaitRunningStep::Continue
        );
        assert!(stopped_since.is_none());
        assert_eq!(
            evaluate_running_wait(
                ServiceState::Running,
                ServiceExitCode::NO_ERROR,
                base + Duration::from_secs(7),
                deadline,
                &mut stopped_since,
            ),
            WaitRunningStep::Ready
        );
    }
}
