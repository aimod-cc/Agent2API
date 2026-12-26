//! Windows WebView2 健康监控与无损恢复。
//!
//! wry 0.57 默认未订阅 WebView2 的 `ProcessFailed`、`NewBrowserVersionAvailable` 与
//! `BrowserProcessExited` 事件：一旦渲染进程、浏览器进程或 GPU 进程崩溃/失联
//! （例如多 RDP 会话切换显示栈、Evergreen 运行时后台热更新后旧环境失配），
//! 宿主窗口会保留一个已失效的黑色合成表面且没有任何日志，用户只能重启整个进程并
//! 打断正在转发的本地网关。
//!
//! 本模块在创建主窗口后通过 `window.with_webview` 挂载三类原生事件：
//!   1. `ProcessFailed`：记录 `Kind` / `Reason` / `ExitCode` / 进程描述到运行日志，
//!      按故障类型与滑动窗口限流策略自动 `Reload()` 或重建主窗口；
//!   2. `NewBrowserVersionAvailable`：记录 Evergreen 更新，并在窗口隐藏态或下一次
//!      收起到托盘/手动重置时干净切换到新版运行时；
//!   3. `BrowserProcessExited`：配合 Win32 同步句柄等待旧 `msedgewebview2.exe`
//!      完全退出后再重建主窗口，避免抢占 `EBWebView` 用户数据目录锁。

#[cfg(any(target_os = "windows", test))]
use std::collections::VecDeque;
#[cfg(target_os = "windows")]
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
#[cfg(any(target_os = "windows", test))]
use std::time::Instant;

use tauri::AppHandle;

/// 自动恢复滑动统计窗口长度。
#[cfg(any(target_os = "windows", test))]
const RECOVERY_WINDOW: Duration = Duration::from_secs(60);
/// 渲染进程连续 `Reload()` 之间的最小冷却间隔，避免并发事件重复重载。
#[cfg(any(target_os = "windows", test))]
const RELOAD_COOLDOWN: Duration = Duration::from_secs(3);
/// 自动重建主窗口之间的最小间隔。
#[cfg(any(target_os = "windows", test))]
const REBUILD_COOLDOWN: Duration = Duration::from_secs(2);
/// GPU 崩溃触发自动重建的最小间隔（单次偶发交由 Chromium 自恢复）。
#[cfg(any(target_os = "windows", test))]
const GPU_REBUILD_COOLDOWN: Duration = Duration::from_secs(20);
/// 同一统计窗口内最多自动执行多少次原地 `Reload()`，超出后升级为重建主窗口。
#[cfg(any(target_os = "windows", test))]
const MAX_RELOADS_BEFORE_REBUILD: usize = 2;
/// 同一统计窗口内最多自动重建主窗口多少次，防止坏环境导致无限重启窗口死循环。
#[cfg(any(target_os = "windows", test))]
const MAX_AUTO_REBUILDS_PER_WINDOW: usize = 3;
/// 同一统计窗口内触发多少次 GPU 崩溃后尝试重建窗口并提示兼容模式。
#[cfg(any(target_os = "windows", test))]
const GPU_FAILURES_FOR_REBUILD: usize = 2;

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FailureKind {
    BrowserProcessExited,
    RenderProcessExited,
    RenderProcessUnresponsive,
    FrameRenderProcessExited,
    GpuProcessExited,
    Other,
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RecoveryAction {
    /// 仅记录日志（如子 frame 崩溃或偶发单次 GPU 进程重启）。
    LogOnly,
    /// 原地调用 `ICoreWebView2::Reload()` 恢复。
    Reload,
    /// 销毁并重建主窗口；`suggest_compatibility` 为 true 时一并提示可关闭硬件加速；
    /// `clear_gpu_cache` 为 true 时在旧进程退出后顺手清理 WebView2 GPU 着色器缓存。
    Rebuild {
        suggest_compatibility: bool,
        clear_gpu_cache: bool,
    },
    /// 窗口期内已达到自动恢复上限，停止自动循环，等待用户手动重置或切换兼容模式。
    RateLimited { suggest_compatibility: bool },
}

#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
struct RecoveryTracker {
    reloads: VecDeque<Instant>,
    rebuilds: VecDeque<Instant>,
    gpu_failures: VecDeque<Instant>,
    last_reload: Option<Instant>,
    last_rebuild: Option<Instant>,
    last_gpu_rebuild: Option<Instant>,
}

#[cfg(any(target_os = "windows", test))]
impl RecoveryTracker {
    fn prune(queue: &mut VecDeque<Instant>, now: Instant) {
        while let Some(&front) = queue.front() {
            if now.saturating_duration_since(front) >= RECOVERY_WINDOW {
                queue.pop_front();
            } else {
                break;
            }
        }
    }

    fn decide(&mut self, kind: FailureKind, now: Instant) -> RecoveryAction {
        Self::prune(&mut self.reloads, now);
        Self::prune(&mut self.rebuilds, now);
        Self::prune(&mut self.gpu_failures, now);

        match kind {
            FailureKind::FrameRenderProcessExited | FailureKind::Other => RecoveryAction::LogOnly,
            FailureKind::BrowserProcessExited => self.try_rebuild(now, false),
            FailureKind::RenderProcessExited | FailureKind::RenderProcessUnresponsive => {
                if self
                    .last_reload
                    .is_some_and(|prev| now.saturating_duration_since(prev) < RELOAD_COOLDOWN)
                {
                    return RecoveryAction::LogOnly;
                }
                if self.reloads.len() < MAX_RELOADS_BEFORE_REBUILD {
                    self.reloads.push_back(now);
                    self.last_reload = Some(now);
                    RecoveryAction::Reload
                } else {
                    self.try_rebuild(now, false)
                }
            }
            FailureKind::GpuProcessExited => {
                self.gpu_failures.push_back(now);
                if self.gpu_failures.len() < GPU_FAILURES_FOR_REBUILD {
                    return RecoveryAction::LogOnly;
                }
                if self
                    .last_gpu_rebuild
                    .is_some_and(|prev| now.saturating_duration_since(prev) < GPU_REBUILD_COOLDOWN)
                {
                    return RecoveryAction::LogOnly;
                }
                let action = self.try_rebuild(now, true);
                if matches!(action, RecoveryAction::Rebuild { .. }) {
                    self.last_gpu_rebuild = Some(now);
                }
                action
            }
        }
    }

    fn try_rebuild(&mut self, now: Instant, suggest_compatibility: bool) -> RecoveryAction {
        if self
            .last_rebuild
            .is_some_and(|prev| now.saturating_duration_since(prev) < REBUILD_COOLDOWN)
        {
            return RecoveryAction::LogOnly;
        }
        if self.rebuilds.len() >= MAX_AUTO_REBUILDS_PER_WINDOW {
            return RecoveryAction::RateLimited {
                suggest_compatibility,
            };
        }
        // GPU 崩溃或当前滑动窗口内的最后一次自动重建配额，顺手清理 GPU 着色器缓存以破除坏缓存死循环。
        let clear_gpu_cache =
            suggest_compatibility || self.rebuilds.len() + 1 >= MAX_AUTO_REBUILDS_PER_WINDOW;
        self.rebuilds.push_back(now);
        self.last_rebuild = Some(now);
        RecoveryAction::Rebuild {
            suggest_compatibility,
            clear_gpu_cache,
        }
    }

    #[cfg(target_os = "windows")]
    fn try_escalate_rebuild(&mut self, now: Instant) -> RecoveryAction {
        Self::prune(&mut self.rebuilds, now);
        self.try_rebuild(now, false)
    }

    fn reset(&mut self) {
        self.reloads.clear();
        self.rebuilds.clear();
        self.gpu_failures.clear();
        self.last_reload = None;
        self.last_rebuild = None;
        self.last_gpu_rebuild = None;
    }
}

#[cfg(target_os = "windows")]
fn tracker() -> &'static Mutex<RecoveryTracker> {
    static TRACKER: OnceLock<Mutex<RecoveryTracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(RecoveryTracker::default()))
}

/// 为新建的主窗口挂载 WebView2 故障检测与 Evergreen 更新监听。
pub(crate) fn attach(app: &AppHandle, window: &tauri::WebviewWindow, generation: u64) {
    #[cfg(target_os = "windows")]
    win::attach(app, window, generation);
    #[cfg(not(target_os = "windows"))]
    let _ = (app, window, generation);
}

/// 等待旧主窗口关联的 WebView2 浏览器进程退出，避免重建时抢占 `EBWebView` 目录锁。
pub(crate) async fn wait_browser_process_exit(app: &AppHandle, pid: u32, timeout: Duration) {
    #[cfg(target_os = "windows")]
    win::wait_browser_process_exit(app, pid, timeout).await;
    #[cfg(not(target_os = "windows"))]
    let _ = (app, pid, timeout);
}

/// 手动重置界面或从熔断恢复成功后，清空自动恢复计数窗口，重新进入正常监控。
pub(crate) fn reset_tracker() {
    #[cfg(target_os = "windows")]
    {
        let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
        guard.reset();
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::time::{Duration, Instant};

    use tauri::{AppHandle, Manager};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment5, ICoreWebView2ProcessFailedEventArgs,
        ICoreWebView2ProcessFailedEventArgs2, COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND,
        COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_FAILED, COREWEBVIEW2_PROCESS_FAILED_KIND,
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
        COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_REASON, COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY,
        COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_UNEXPECTED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE,
    };
    use webview2_com::{
        take_pwstr, BrowserProcessExitedEventHandler, NewBrowserVersionAvailableEventHandler,
        ProcessFailedEventHandler,
    };
    use windows_core::{Interface, PWSTR};

    use super::{tracker, FailureKind, RecoveryAction};
    use crate::state::AppState;

    /// Evergreen 通知到达时若窗口已处于后台隐藏态，延迟一小段时间再静默重建，
    /// 避开 Edge Update 落盘尾声的瞬时文件锁。
    const EVERGREEN_BACKGROUND_REBUILD_DELAY: Duration = Duration::from_secs(2);

    pub(super) fn attach(app: &AppHandle, window: &tauri::WebviewWindow, generation: u64) {
        let app_handle = app.clone();
        if let Err(error) = window.with_webview(move |webview| {
            let controller = webview.controller();
            let environment = webview.environment();
            let core = match unsafe { controller.CoreWebView2() } {
                Ok(core) => core,
                Err(error) => {
                    crate::server::logging::log(
                        "[WebView]",
                        &format!("⚠️ 读取 CoreWebView2 失败，无法挂载故障恢复监听: {error}"),
                    );
                    return;
                }
            };

            let mut browser_pid: u32 = 0;
            if unsafe { core.BrowserProcessId(&mut browser_pid) }.is_ok() && browser_pid != 0 {
                app_handle
                    .state::<AppState>()
                    .window
                    .set_webview_browser_pid(browser_pid);
            }

            // 1. 监听 WebView2 子进程崩溃 / 无响应（渲染、浏览器、GPU 等）
            let app_failed = app_handle.clone();
            let process_failed_handler = ProcessFailedEventHandler::create(Box::new(
                move |sender, args| {
                    handle_process_failed(&app_failed, generation, sender, args);
                    Ok(())
                },
            ));
            let mut failed_token = 0i64;
            if let Err(error) =
                unsafe { core.add_ProcessFailed(&process_failed_handler, &mut failed_token) }
            {
                crate::server::logging::log(
                    "[WebView]",
                    &format!("⚠️ 注册 WebView2 ProcessFailed 监听失败: {error}"),
                );
            }

            // 2. 监听 WebView2 Evergreen 运行时后台热更新
            let app_version = app_handle.clone();
            let version_handler =
                NewBrowserVersionAvailableEventHandler::create(Box::new(move |_env, _args| {
                    handle_new_browser_version(&app_version, generation);
                    Ok(())
                }));
            let mut version_token = 0i64;
            if let Err(error) = unsafe {
                environment.add_NewBrowserVersionAvailable(&version_handler, &mut version_token)
            } {
                crate::server::logging::log(
                    "[WebView]",
                    &format!("⚠️ 注册 WebView2 NewBrowserVersionAvailable 监听失败: {error}"),
                );
            }

            // 3. 监听 WebView2 浏览器进程彻底退出，配合重建流程精准等待目录锁释放
            if let Ok(env5) = environment.cast::<ICoreWebView2Environment5>() {
                let app_exited = app_handle.clone();
                let exited_handler =
                    BrowserProcessExitedEventHandler::create(Box::new(move |_env, args| {
                        let mut exited_pid = 0u32;
                        let mut exit_kind = COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND::default();
                        if let Some(args) = args {
                            let _ = unsafe { args.BrowserProcessId(&mut exited_pid) };
                            let _ = unsafe { args.BrowserProcessExitKind(&mut exit_kind) };
                        }
                        let state = app_exited.state::<AppState>();
                        if exited_pid != 0 {
                            state.window.clear_webview_browser_pid_if(exited_pid);
                        }
                        state.window.notify_browser_exited();
                        if exit_kind == COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_FAILED {
                            crate::server::logging::log(
                                "[WebView]",
                                &format!(
                                    "⚠️ WebView2 浏览器进程异常退出（PID {exited_pid}，BrowserProcessExited=FAILED）"
                                ),
                            );
                        }
                        Ok(())
                    }));
                let mut exited_token = 0i64;
                let _ =
                    unsafe { env5.add_BrowserProcessExited(&exited_handler, &mut exited_token) };
            }
        }) {
            crate::server::logging::log(
                "[WebView]",
                &format!("⚠️ 访问 WebView2 原生句柄失败，无法挂载故障恢复监听: {error}"),
            );
        }
    }

    fn handle_process_failed(
        app: &AppHandle,
        generation: u64,
        sender: Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2>,
        args: Option<ICoreWebView2ProcessFailedEventArgs>,
    ) {
        let state = app.state::<AppState>();
        if crate::exit::requested(&state) {
            return;
        }
        if state.window.window_generation() != generation {
            return;
        }

        let mut raw_kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(ref args) = args {
            let _ = unsafe { args.ProcessFailedKind(&mut raw_kind) };
        }
        let detail = describe_failure_args(raw_kind, args.as_ref());
        let failure_kind = classify_kind(raw_kind);

        // 注意：此处不提前清空 `webview_browser_pid` 或唤醒 `browser_exited`。
        // `ProcessFailed(BrowserProcessExited)` 往往早于真正的进程退出释放文件锁几百毫秒到达；
        // 统一交由 `ICoreWebView2Environment5::BrowserProcessExited` 与 Win32 句柄等待确认旧进程彻底退出。

        if state.window.is_rebuilding() {
            crate::server::logging::log(
                "[WebView]",
                &format!("⚠️ 重建期间收到 WebView2 进程异常（已忽略）: {detail}"),
            );
            return;
        }

        let action = {
            let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
            guard.decide(failure_kind, Instant::now())
        };
        let should_show = !state.window.is_hidden();

        match action {
            RecoveryAction::LogOnly => {
                crate::server::logging::log(
                    "[WebView]",
                    &format!("⚠️ 检测到 WebView2 子进程异常: {detail}"),
                );
            }
            RecoveryAction::Reload => {
                crate::server::logging::log(
                    "[WebView]",
                    &format!("⚠️ 检测到 WebView2 渲染异常，正在自动重载页面: {detail}"),
                );
                let reload_ok = sender
                    .as_ref()
                    .map(|core| unsafe { core.Reload() })
                    .transpose();
                if let Err(error) = reload_ok {
                    crate::server::logging::log(
                        "[WebView]",
                        &format!("❌ 自动重载 WebView2 失败（{error}），尝试重建主窗口"),
                    );
                    let escalated = {
                        let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
                        guard.try_escalate_rebuild(Instant::now())
                    };
                    match escalated {
                        RecoveryAction::Rebuild {
                            clear_gpu_cache, ..
                        } => {
                            crate::rebuild_main_window(
                                app,
                                crate::RebuildOptions {
                                    show_on_ready: should_show,
                                    reason: "WebView2 渲染异常且重载失败",
                                    wait_browser_exit: true,
                                    notify_on_failure: false,
                                    clear_gpu_cache,
                                    reset_recovery_state: false,
                                },
                            );
                        }
                        RecoveryAction::RateLimited {
                            suggest_compatibility,
                        } => {
                            crate::webview_circuit_breaker::on_circuit_broken(
                                app,
                                &detail,
                                suggest_compatibility,
                            );
                        }
                        RecoveryAction::LogOnly | RecoveryAction::Reload => {}
                    }
                }
            }
            RecoveryAction::Rebuild {
                suggest_compatibility,
                clear_gpu_cache,
            } => {
                let hint = if suggest_compatibility {
                    "（若在远程桌面或多显示环境下反复出现，建议从托盘选择「以兼容模式重启」或在设置中关闭硬件加速）"
                } else {
                    ""
                };
                crate::server::logging::log(
                    "[WebView]",
                    &format!("⚠️ 检测到 WebView2 进程失联，正在自动重建主窗口{hint}: {detail}"),
                );
                crate::rebuild_main_window(
                    app,
                    crate::RebuildOptions {
                        show_on_ready: should_show,
                        reason: &format!("WebView2 自动恢复（{}）", kind_label(raw_kind)),
                        wait_browser_exit: true,
                        notify_on_failure: false,
                        clear_gpu_cache,
                        reset_recovery_state: false,
                    },
                );
            }
            RecoveryAction::RateLimited {
                suggest_compatibility,
            } => {
                crate::webview_circuit_breaker::on_circuit_broken(
                    app,
                    &detail,
                    suggest_compatibility,
                );
            }
        }
    }

    fn handle_new_browser_version(app: &AppHandle, generation: u64) {
        let state = app.state::<AppState>();
        if crate::exit::requested(&state) || state.window.window_generation() != generation {
            return;
        }
        let first_notice = state.window.mark_webview_update_pending();
        if !first_notice {
            return;
        }
        crate::server::logging::log(
            "[WebView]",
            "检测到 WebView2 Evergreen 运行时已更新，将在窗口隐藏或重置界面时切换至新版本",
        );

        // 若窗口此刻已隐藏在后台（用户未在操作界面），短暂防抖后静默重建以尽早脱离旧运行时。
        if state.window.is_hidden() && !state.window.is_rebuilding() {
            let app_bg = app.clone();
            crate::desktop_runtime().spawn(async move {
                tokio::time::sleep(EVERGREEN_BACKGROUND_REBUILD_DELAY).await;
                let state = app_bg.state::<AppState>();
                if crate::exit::requested(&state)
                    || state.window.window_generation() != generation
                    || !state.window.webview_update_pending()
                    || !state.window.is_hidden()
                    || state.window.is_rebuilding()
                {
                    return;
                }
                if app_bg.get_webview_window(crate::MAIN_WINDOW_LABEL).is_some() {
                    crate::rebuild_main_window(
                        &app_bg,
                        crate::RebuildOptions {
                            show_on_ready: false,
                            reason: "WebView2 Evergreen 运行时已更新（后台无感切换）",
                            wait_browser_exit: true,
                            notify_on_failure: false,
                            clear_gpu_cache: false,
                            reset_recovery_state: false,
                        },
                    );
                }
            });
        }
    }

    pub(super) async fn wait_browser_process_exit(app: &AppHandle, pid: u32, timeout: Duration) {
        if pid == 0 {
            return;
        }
        let state = app.state::<AppState>();
        let exited_notify = state.window.browser_exited_notifier();
        let notified = exited_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        if state.window.webview_browser_pid() != pid {
            tokio::time::sleep(Duration::from_millis(80)).await;
            return;
        }

        let wait_handle = tokio::task::spawn_blocking(move || wait_pid_sync(pid, timeout));
        tokio::select! {
            _ = &mut notified => {
                // BrowserProcessExited 到达后留出短暂缓冲，让系统彻底释放 EBWebView 目录句柄。
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            _ = wait_handle => {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            _ = tokio::time::sleep(timeout) => {}
        }
    }

    fn wait_pid_sync(pid: u32, timeout: Duration) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };

        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        // SAFETY: 仅申请只读同步权限等待进程退出并立即关闭句柄，不干预目标进程。
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return;
            }
            let _ = WaitForSingleObject(handle, ms);
            let _ = CloseHandle(handle);
        }
    }

    fn classify_kind(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> FailureKind {
        match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                FailureKind::BrowserProcessExited
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                FailureKind::RenderProcessExited
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                FailureKind::RenderProcessUnresponsive
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => {
                FailureKind::FrameRenderProcessExited
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => FailureKind::GpuProcessExited,
            _ => FailureKind::Other,
        }
    }

    fn kind_label(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> &'static str {
        match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => "BrowserProcessExited",
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "RenderProcessExited",
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                "RenderProcessUnresponsive"
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => {
                "FrameRenderProcessExited"
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED => "UtilityProcessExited",
            COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED => {
                "SandboxHelperProcessExited"
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => "GpuProcessExited",
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED => {
                "PpapiPluginProcessExited"
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED => {
                "PpapiBrokerProcessExited"
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED => "UnknownProcessExited",
            _ => "Other",
        }
    }

    fn reason_label(reason: COREWEBVIEW2_PROCESS_FAILED_REASON) -> &'static str {
        match reason {
            COREWEBVIEW2_PROCESS_FAILED_REASON_UNEXPECTED => "Unexpected",
            COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE => "Unresponsive",
            COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED => "Terminated",
            COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED => "Crashed",
            COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED => "LaunchFailed",
            COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY => "OutOfMemory",
            COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED => "ProfileDeleted",
            _ => "Unknown",
        }
    }

    fn describe_failure_args(
        kind: COREWEBVIEW2_PROCESS_FAILED_KIND,
        args: Option<&ICoreWebView2ProcessFailedEventArgs>,
    ) -> String {
        let mut parts = vec![format!("kind={}({})", kind_label(kind), kind.0)];
        if let Some(args2) = args.and_then(|a| a.cast::<ICoreWebView2ProcessFailedEventArgs2>().ok())
        {
            let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
            if unsafe { args2.Reason(&mut reason) }.is_ok() {
                parts.push(format!("reason={}({})", reason_label(reason), reason.0));
            }
            let mut exit_code = 0i32;
            if unsafe { args2.ExitCode(&mut exit_code) }.is_ok() {
                parts.push(format!("exitCode={exit_code} (0x{:08X})", exit_code as u32));
            }
            let mut raw_desc = PWSTR::null();
            if unsafe { args2.ProcessDescription(&mut raw_desc) }.is_ok() && !raw_desc.is_null() {
                let desc = take_pwstr(raw_desc);
                let trimmed = desc.trim();
                if !trimmed.is_empty() {
                    parts.push(format!("process={trimmed}"));
                }
            }
        }
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_failures_reload_first_then_escalate_to_rebuild_then_rate_limit() {
        let mut tracker = RecoveryTracker::default();
        let start = Instant::now();

        assert_eq!(
            tracker.decide(FailureKind::RenderProcessExited, start),
            RecoveryAction::Reload
        );
        // 冷却期内重复触发忽略
        assert_eq!(
            tracker.decide(
                FailureKind::RenderProcessUnresponsive,
                start + Duration::from_secs(1)
            ),
            RecoveryAction::LogOnly
        );
        // 第二次重载
        assert_eq!(
            tracker.decide(
                FailureKind::RenderProcessExited,
                start + Duration::from_secs(4)
            ),
            RecoveryAction::Reload
        );
        // 第三次升级为重建窗口（窗口期内第 1 次自动重建，暂不清 GPU 缓存）
        assert_eq!(
            tracker.decide(
                FailureKind::RenderProcessExited,
                start + Duration::from_secs(8)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: false,
                clear_gpu_cache: false,
            }
        );
        // 第 2 次自动重建仍快速恢复；第 3 次（熔断前最后一次兜底）自动清理 GPU 缓存
        assert_eq!(
            tracker.decide(
                FailureKind::BrowserProcessExited,
                start + Duration::from_secs(11)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: false,
                clear_gpu_cache: false,
            }
        );
        assert_eq!(
            tracker.decide(
                FailureKind::BrowserProcessExited,
                start + Duration::from_secs(14)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: false,
                clear_gpu_cache: true,
            }
        );
        assert_eq!(
            tracker.decide(
                FailureKind::BrowserProcessExited,
                start + Duration::from_secs(17)
            ),
            RecoveryAction::RateLimited {
                suggest_compatibility: false
            }
        );
        // 手动重置恢复后立刻清空计数窗口
        tracker.reset();
        assert_eq!(
            tracker.decide(
                FailureKind::BrowserProcessExited,
                start + Duration::from_secs(18)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: false,
                clear_gpu_cache: false,
            }
        );
        // 超过滑动窗口后自动恢复配额
        assert_eq!(
            tracker.decide(
                FailureKind::BrowserProcessExited,
                start + RECOVERY_WINDOW + Duration::from_secs(20)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: false,
                clear_gpu_cache: false,
            }
        );
    }

    #[test]
    fn gpu_failures_log_first_then_rebuild_with_compatibility_hint() {
        let mut tracker = RecoveryTracker::default();
        let start = Instant::now();

        assert_eq!(
            tracker.decide(FailureKind::GpuProcessExited, start),
            RecoveryAction::LogOnly
        );
        assert_eq!(
            tracker.decide(
                FailureKind::GpuProcessExited,
                start + Duration::from_secs(5)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: true,
                clear_gpu_cache: true,
            }
        );
        // GPU 重建冷却期内不反复折腾窗口
        assert_eq!(
            tracker.decide(
                FailureKind::GpuProcessExited,
                start + Duration::from_secs(10)
            ),
            RecoveryAction::LogOnly
        );
        // 冷却期后再次 GPU 崩溃允许再重建一次
        assert_eq!(
            tracker.decide(
                FailureKind::GpuProcessExited,
                start + Duration::from_secs(26)
            ),
            RecoveryAction::Rebuild {
                suggest_compatibility: true,
                clear_gpu_cache: true,
            }
        );
    }

    #[test]
    fn subframe_and_other_failures_only_log() {
        let mut tracker = RecoveryTracker::default();
        let start = Instant::now();

        assert_eq!(
            tracker.decide(FailureKind::FrameRenderProcessExited, start),
            RecoveryAction::LogOnly
        );
        assert_eq!(
            tracker.decide(FailureKind::Other, start + Duration::from_secs(1)),
            RecoveryAction::LogOnly
        );
    }
}
