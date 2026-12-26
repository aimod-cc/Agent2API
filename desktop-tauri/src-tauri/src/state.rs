//! 应用共享状态。
//!
//! 只放可变、跨命令共享的部分：进程内服务器句柄、登录会话、窗口显示偏好
//! 与独立的最终退出协调状态。
//! 窗口句柄不在这里 —— 由 Tauri 的 `AppHandle::get_webview_window` 按标签查找，
//! 避免自己维护一份可能失同步的副本。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

use crate::port_conflict::StartupFailure;

/// 本进程服务器句柄及桌面启动/关闭协调状态；关闭结果不能由句柄是否为空推断。
#[derive(Default)]
pub struct BackendHandle {
    /// 即使关闭失败仍保留；只用真实关闭结果决定能否进入最终退出。
    pub server: Option<crate::server::ServerHandle>,
    pub(crate) lifecycle: crate::backend::lifecycle::Lifecycle,
    pub port: u16,
    /// 最近一次启动失败（成功启动后清空）。
    ///
    /// 为什么要存下来：`backend:error` 是一次性事件，而界面可能在事件发出**之后**
    /// 才订阅（窗口还没加载完、用户刷新了 WebView）。只靠事件的话，用户重启界面
    /// 就再也看不到「为什么起不来」——只能看到一个永远灰着的状态灯。
    /// 存一份让界面随时能查，事件只负责「提醒你现在就去查」。
    pub failure: Option<StartupFailure>,
}

/// 一次进行中的登录：state 用于轮询后端，edition/mode 供界面展示与取消时判断。
#[derive(Clone)]
pub struct ActiveLogin {
    pub state: String,
    pub edition: String,
    pub mode: String,
    /// 这次登录属于哪一家（provider id）。
    ///
    /// 壳侧为什么也要记：登录窗口的导航拦截要判断「这个 URL 是不是本家的回调」，
    /// 而各家的回调协议不同（小浣熊是 `office-raccoon://auth/callback`，
    /// workbuddy 没有回调 —— 它的凭证由后端轮询上游拿）。把 provider 记在
    /// 活动登录上，拦截逻辑就不必猜、也不必让前端多传一个参数。
    pub provider: String,
    /// 远端模式下绑定发起登录时的服务器连接标识；本机模式为 None。
    pub connection: Option<String>,
}

#[derive(Default)]
struct RevealState {
    generation: u64,
    pending: bool,
}

/// 与窗口显示有关的开关；用户退出意图和最终放行由 exit 协调器分别持有。
/// 同步窗口回调只读取缓存，不读磁盘。
#[derive(Default)]
pub struct WindowState {
    pub close_to_tray: AtomicBool,
    /// 轻量模式：关窗时销毁窗口（释放 WebView2 内存）而不是隐藏
    pub lightweight: AtomicBool,
    /// macOS 是否隐藏顶部菜单栏托盘图标（内部取反存储以配合 Default = false → 默认显示托盘）
    hide_tray_icon: AtomicBool,
    /// macOS 隐藏到托盘时是否同时隐藏底部程序坞（Dock）图标
    hide_dock_when_minimized: AtomicBool,
    /// 主窗口当前是否处于隐藏或最小化状态（用于去重派发显隐变更事件）。
    hidden: AtomicBool,
    /// 窗口重建期间保留托盘请求，页面就绪后只领取一次。
    pending_update_check: AtomicBool,
    /// 新建主窗口后是否正等待前端首屏绘制完成再展示（开机自启为 false）。
    reveal: Mutex<RevealState>,
    /// 缓存最近一次界面指定的窗口主题（0=跟随系统，1=浅色，2=深色），供轻量模式重建窗口复用底色。
    preferred_theme: AtomicU8,
    /// 主窗口创建代际（每次创建递增），用于在异步回调中丢弃已失效窗口的迟到事件。
    window_generation: AtomicU64,
    /// 是否正处于「销毁并重建主窗口」流程中（用于串行化重建与抑制无托盘模式下的误退出）。
    rebuilding: AtomicBool,
    /// 重建完成后是否需要展示并聚焦主窗口；重建期间收到托盘唤起请求会将其升级为 true。
    rebuild_show_on_ready: AtomicBool,
    /// 主窗口销毁完成通知（由 `WindowEvent::Destroyed` 唤醒等待重建的任务）。
    main_destroyed: Arc<Notify>,
    /// Windows 下当前主窗口绑定的 WebView2 浏览器进程 PID（0 = 未知或非 Windows）。
    webview_browser_pid: AtomicU32,
    /// Windows WebView2 浏览器进程退出通知（由 `BrowserProcessExited` 唤醒）。
    browser_exited: Arc<Notify>,
    /// 是否已收到 WebView2 Evergreen 运行时热更新通知（`NewBrowserVersionAvailable`）。
    webview_update_pending: AtomicBool,
    /// 主窗口是否已进入 WebView2 连续崩溃熔断待恢复态（收起失效黑屏壳、等待用户重置）。
    webview_circuit_broken: AtomicBool,
    /// WebView2 熔断恢复原生提示框当前是否已弹出（同一轮熔断只弹一次，防止重复堆叠）。
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    webview_recovery_dialog_open: AtomicBool,
    /// 建窗后已应用自定义还原位置，待真正展示窗口时再执行最大化（避免 Windows 隐藏态提前弹出）。
    pending_maximize: AtomicBool,
    /// 主窗口几何状态（位置、尺寸、最大化）追踪与持久化。
    pub geometry: crate::window_state::WindowGeometryTracker,
}

impl WindowState {
    pub fn set_close_to_tray(&self, value: bool) {
        self.close_to_tray.store(value, Ordering::SeqCst);
    }

    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::SeqCst)
    }

    pub fn set_pending_maximize(&self, value: bool) {
        self.pending_maximize.store(value, Ordering::SeqCst);
    }

    pub fn is_pending_maximize(&self) -> bool {
        self.pending_maximize.load(Ordering::SeqCst)
    }

    pub fn take_pending_maximize(&self) -> bool {
        self.pending_maximize.swap(false, Ordering::SeqCst)
    }

    pub fn set_lightweight(&self, value: bool) {
        self.lightweight.store(value, Ordering::SeqCst);
    }

    pub fn lightweight(&self) -> bool {
        self.lightweight.load(Ordering::SeqCst)
    }

    pub fn set_show_tray_icon(&self, value: bool) {
        self.hide_tray_icon.store(!value, Ordering::SeqCst);
    }

    pub fn show_tray_icon(&self) -> bool {
        !self.hide_tray_icon.load(Ordering::SeqCst)
    }

    pub fn set_hide_dock_when_minimized(&self, value: bool) {
        self.hide_dock_when_minimized.store(value, Ordering::SeqCst);
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn hide_dock_when_minimized(&self) -> bool {
        self.hide_dock_when_minimized.load(Ordering::SeqCst)
    }

    pub fn set_hidden(&self, value: bool) -> bool {
        self.hidden.swap(value, Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn is_hidden(&self) -> bool {
        self.hidden.load(Ordering::SeqCst)
    }

    pub fn request_update_check(&self) {
        self.pending_update_check.store(true, Ordering::SeqCst);
    }

    pub fn take_update_check_request(&self) -> bool {
        self.pending_update_check.swap(false, Ordering::SeqCst)
    }

    pub fn prepare_reveal(&self, pending: bool) -> u64 {
        let mut guard = self.reveal.lock().unwrap_or_else(|e| e.into_inner());
        guard.generation = guard.generation.wrapping_add(1);
        guard.pending = pending;
        guard.generation
    }

    pub fn take_reveal_pending(&self) -> bool {
        let mut guard = self.reveal.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut guard.pending, false)
    }

    pub fn take_reveal_if_generation(&self, generation: u64) -> bool {
        let mut guard = self.reveal.lock().unwrap_or_else(|e| e.into_inner());
        if guard.generation == generation && guard.pending {
            guard.pending = false;
            true
        } else {
            false
        }
    }

    pub fn set_preferred_theme(&self, theme: Option<tauri::Theme>) {
        let code = match theme {
            Some(tauri::Theme::Light) => 1,
            Some(tauri::Theme::Dark) => 2,
            _ => 0,
        };
        self.preferred_theme.store(code, Ordering::Relaxed);
    }

    pub fn preferred_theme(&self) -> Option<tauri::Theme> {
        match self.preferred_theme.load(Ordering::Relaxed) {
            1 => Some(tauri::Theme::Light),
            2 => Some(tauri::Theme::Dark),
            _ => None,
        }
    }

    pub fn next_window_generation(&self) -> u64 {
        self.window_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn window_generation(&self) -> u64 {
        self.window_generation.load(Ordering::SeqCst)
    }

    pub fn is_rebuilding(&self) -> bool {
        self.rebuilding.load(Ordering::SeqCst)
    }

    /// 尝试进入主窗口重建状态；若已有重建在途，仅在需要时升级为「完成后显示窗口」。
    pub fn begin_rebuild(&self, show_on_ready: bool) -> bool {
        if self.rebuilding.swap(true, Ordering::SeqCst) {
            if show_on_ready {
                self.rebuild_show_on_ready.store(true, Ordering::SeqCst);
            }
            return false;
        }
        self.rebuild_show_on_ready
            .store(show_on_ready, Ordering::SeqCst);
        true
    }

    pub fn request_rebuild_show(&self) {
        self.rebuild_show_on_ready.store(true, Ordering::SeqCst);
    }

    pub fn rebuild_show_on_ready(&self) -> bool {
        self.rebuild_show_on_ready.load(Ordering::SeqCst)
    }

    pub fn finish_rebuild(&self) {
        self.rebuilding.store(false, Ordering::SeqCst);
    }

    pub fn main_destroyed_notifier(&self) -> Arc<Notify> {
        self.main_destroyed.clone()
    }

    pub fn notify_main_destroyed(&self) {
        self.main_destroyed.notify_waiters();
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn set_webview_browser_pid(&self, pid: u32) {
        self.webview_browser_pid.store(pid, Ordering::SeqCst);
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn webview_browser_pid(&self) -> u32 {
        self.webview_browser_pid.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn clear_webview_browser_pid_if(&self, pid: u32) {
        let _ = self.webview_browser_pid.compare_exchange(
            pid,
            0,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn browser_exited_notifier(&self) -> Arc<Notify> {
        self.browser_exited.clone()
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn notify_browser_exited(&self) {
        self.browser_exited.notify_waiters();
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn mark_webview_update_pending(&self) -> bool {
        !self.webview_update_pending.swap(true, Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn webview_update_pending(&self) -> bool {
        self.webview_update_pending.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn clear_webview_update_pending(&self) {
        self.webview_update_pending.store(false, Ordering::SeqCst);
    }

    pub fn set_webview_circuit_broken(&self, value: bool) -> bool {
        self.webview_circuit_broken.swap(value, Ordering::SeqCst)
    }

    pub fn is_webview_circuit_broken(&self) -> bool {
        self.webview_circuit_broken.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn begin_webview_recovery_dialog(&self) -> bool {
        !self.webview_recovery_dialog_open.swap(true, Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn finish_webview_recovery_dialog(&self) {
        self.webview_recovery_dialog_open
            .store(false, Ordering::SeqCst);
    }
}

/// 一次进行中的登录的可取消信号与前端请求追踪标识。
#[derive(Clone)]
pub struct LoginCancel(Arc<tokio::sync::watch::Sender<bool>>);

impl Default for LoginCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginCancel {
    pub fn new() -> Self {
        Self(Arc::new(tokio::sync::watch::channel(false).0))
    }

    pub fn cancel(&self) {
        let _ = self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn wait(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|cancelled| *cancelled).await;
    }
}

#[derive(Clone)]
pub struct PendingLoginControl {
    pub state: String,
    pub request_id: String,
    pub cancel: LoginCancel,
}

#[derive(Default)]
pub struct AppState {
    pub backend: Arc<Mutex<BackendHandle>>,
    pub login: Mutex<Option<ActiveLogin>>,
    pub login_cancel: Mutex<Option<PendingLoginControl>>,
    pub window: WindowState,
    pub deep_links: crate::deep_link::DeepLinkQueue,
    pub(crate) exit: Arc<crate::exit::Coordinator>,
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::WindowState;

    #[test]
    fn rebuild_flag_serializes_and_coalesces_show_requests() {
        let state = WindowState::default();
        assert!(!state.is_rebuilding());

        // 首次后台重建成功进入，不展示窗口
        assert!(state.begin_rebuild(false));
        assert!(state.is_rebuilding());
        assert!(!state.rebuild_show_on_ready());

        // 重建期间并发触发要求展示的重建会被合并，同时把完成后展示标志升级为 true
        assert!(!state.begin_rebuild(true));
        assert!(state.is_rebuilding());
        assert!(state.rebuild_show_on_ready());

        // 结束后重新允许下一次重建
        state.finish_rebuild();
        assert!(!state.is_rebuilding());
        assert!(state.begin_rebuild(false));
        assert!(!state.rebuild_show_on_ready());
        state.finish_rebuild();
    }

    #[test]
    fn browser_pid_and_update_pending_transitions_are_atomic() {
        let state = WindowState::default();
        state.set_webview_browser_pid(12345);
        assert_eq!(state.webview_browser_pid(), 12345);

        // PID 不匹配时不误清
        state.clear_webview_browser_pid_if(99999);
        assert_eq!(state.webview_browser_pid(), 12345);
        state.clear_webview_browser_pid_if(12345);
        assert_eq!(state.webview_browser_pid(), 0);

        // 首次标记返回 true，重复标记返回 false
        assert!(state.mark_webview_update_pending());
        assert!(!state.mark_webview_update_pending());
        assert!(state.webview_update_pending());
        state.clear_webview_update_pending();
        assert!(!state.webview_update_pending());

        // 熔断与恢复弹窗防重入状态原子切换
        assert!(!state.is_webview_circuit_broken());
        assert!(!state.set_webview_circuit_broken(true));
        assert!(state.is_webview_circuit_broken());
        assert!(state.begin_webview_recovery_dialog());
        assert!(!state.begin_webview_recovery_dialog());
        state.finish_webview_recovery_dialog();
        assert!(state.begin_webview_recovery_dialog());
        state.finish_webview_recovery_dialog();
        assert!(state.set_webview_circuit_broken(false));
        assert!(!state.is_webview_circuit_broken());
    }
}
