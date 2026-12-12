//! Windows 桌面悬浮窗层级管理模块（纯桌面层级，永不遮挡其他软件，并兼容 Windows 10 / Windows 11 24H2 的 Win+D 显示桌面）。
//!
//! 实现思路对齐 Rainmeter 4.5.22+（含 PR #413 对 Windows 11 24H2 的适配）：
//! 1. 悬浮窗本身绝不设 `WS_EX_TOPMOST`，始终附加 `WS_EX_TOOLWINDOW`（不进任务栏、不进 Alt+Tab、忽略 Win+M）；
//! 2. 通过 `SetWindowSubclass` 拦截 `WM_WINDOWPOSCHANGING` 注入 `SWP_NOZORDER`，点击/拖拽悬浮窗时绝不会把它提到其他软件上方；
//!    同时拦截 `WM_SYSCOMMAND (SC_MINIMIZE / SC_MAXIMIZE)` 与 `(-32000, -32000)` 离屏坐标；
//! 3. 在主消息循环上维护两枚极简不可见辅助窗口（`Sentinel` 贴底哨兵 + `Helper` 层级锚点）以及 `EVENT_SYSTEM_FOREGROUND` 钩子与定时巡检：
//!    - 普通状态：悬浮窗固定在 `HWND_BOTTOM`，位于所有普通软件窗口下方、桌面壁纸/图标上方；
//!    - 按下 `Win+D` / 点击「显示桌面」：系统把桌面宿主窗口（Win11 24H2+ 为 `Progman`，旧系统为持有 `SHELLDLL_DefView` 的 `WorkerW`）
//!      提到所有普通窗口之上，哨兵立即落到桌面宿主下方，从而在数毫秒内感知状态切换；随后把 `Helper` 贴到最底层置顶窗口之后，
//!      再将悬浮窗插到 `Helper` 之后——悬浮窗本身**仍保持非置顶**，既稳稳停留在桌面上方不被 `Win+D` 隐藏，又会在用户随后打开任何新软件时自动被新软件盖住。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::OnceLock;

use tauri::AppHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, FindWindowExW, FindWindowW, GetClassNameW, GetShellWindow,
    GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CW_USEDEFAULT,
    EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HWND_BOTTOM, HWND_TOPMOST,
    SC_MAXIMIZE, SC_MINIMIZE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING,
    SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNOACTIVATE, WINDOWPOS, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_NCDESTROY, WM_SYSCOMMAND, WM_TIMER, WM_WINDOWPOSCHANGING,
    WNDCLASSW, WS_DISABLED, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_POPUP,
};

const SUBCLASS_ID: usize = 0x4132_4946; // "A2IF"
const TIMER_SHOWDESKTOP: usize = 1;
const INTERVAL_SHOWDESKTOP_MS: u32 = 250;
const INTERVAL_RESTORE_MS: u32 = 100;

const ZPOS_FLAGS: u32 =
    SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING;

static WATCHDOG_READY: AtomicBool = AtomicBool::new(false);
static SHOW_DESKTOP: AtomicBool = AtomicBool::new(false);
static SENTINEL_HWND: AtomicIsize = AtomicIsize::new(0);
static HELPER_HWND: AtomicIsize = AtomicIsize::new(0);
static ISLAND_HWND: AtomicIsize = AtomicIsize::new(0);
static CACHED_SHELL_W: AtomicIsize = AtomicIsize::new(0);

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn sentinel_class_w() -> &'static [u16] {
    static CLASS: OnceLock<Vec<u16>> = OnceLock::new();
    CLASS.get_or_init(|| to_wide("Agent2ApiDesktopSentinel"))
}

fn sentinel_title_w() -> &'static [u16] {
    static TITLE: OnceLock<Vec<u16>> = OnceLock::new();
    TITLE.get_or_init(|| to_wide("Agent2ApiSentinel"))
}

fn helper_title_w() -> &'static [u16] {
    static TITLE: OnceLock<Vec<u16>> = OnceLock::new();
    TITLE.get_or_init(|| to_wide("Agent2ApiHelper"))
}

fn progman_w() -> &'static [u16] {
    static W: OnceLock<Vec<u16>> = OnceLock::new();
    W.get_or_init(|| to_wide("Progman"))
}

fn workerw_w() -> &'static [u16] {
    static W: OnceLock<Vec<u16>> = OnceLock::new();
    W.get_or_init(|| to_wide("WorkerW"))
}

fn defview_w() -> &'static [u16] {
    static W: OnceLock<Vec<u16>> = OnceLock::new();
    W.get_or_init(|| to_wide("SHELLDLL_DefView"))
}

fn empty_w() -> &'static [u16] {
    static W: OnceLock<Vec<u16>> = OnceLock::new();
    W.get_or_init(|| vec![0])
}

/// 判断是否属于 Windows 11 24H2 (26100.2454+) 新桌面架构（`SHELLDLL_DefView` 常驻 `Progman` 下）。
fn should_use_shell_window_as_desktop_host() -> bool {
    static RESULT: OnceLock<bool> = OnceLock::new();
    *RESULT.get_or_init(|| unsafe {
        let user32 = to_wide("user32.dll");
        let module = GetModuleHandleW(user32.as_ptr());
        if module.is_null() {
            return false;
        }
        GetProcAddress(module, b"GetCurrentMonitorTopologyId\0".as_ptr()).is_some()
    })
}

unsafe fn class_matches(hwnd: HWND, expected: &str) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len <= 0 {
        return false;
    }
    String::from_utf16_lossy(&buf[..len as usize]) == expected
}

unsafe fn belong_to_same_process(a: HWND, b: HWND) -> bool {
    let mut pid_a = 0u32;
    let mut pid_b = 0u32;
    GetWindowThreadProcessId(a, &mut pid_a);
    GetWindowThreadProcessId(b, &mut pid_b);
    pid_a != 0 && pid_a == pid_b
}

unsafe fn get_default_shell_window() -> HWND {
    let mut shell_w = GetShellWindow();
    if shell_w.is_null() {
        shell_w = FindWindowW(progman_w().as_ptr(), std::ptr::null());
    }
    if !shell_w.is_null() {
        let cached = CACHED_SHELL_W.load(Ordering::Relaxed) as HWND;
        if shell_w == cached && IsWindow(shell_w) != 0 {
            return shell_w;
        }
        if !class_matches(shell_w, "Progman") {
            shell_w = std::ptr::null_mut();
        }
    }
    CACHED_SHELL_W.store(shell_w as isize, Ordering::Relaxed);
    shell_w
}

unsafe fn find_workerw_hosting_defview(shell_w: HWND) -> HWND {
    let mut worker_w: HWND = std::ptr::null_mut();
    loop {
        worker_w = FindWindowExW(
            std::ptr::null_mut(),
            worker_w,
            workerw_w().as_ptr(),
            empty_w().as_ptr(),
        );
        if worker_w.is_null() {
            return std::ptr::null_mut();
        }
        if IsWindowVisible(worker_w) != 0
            && belong_to_same_process(shell_w, worker_w)
            && !FindWindowExW(
                worker_w,
                std::ptr::null_mut(),
                defview_w().as_ptr(),
                empty_w().as_ptr(),
            )
            .is_null()
        {
            return worker_w;
        }
    }
}

/// 获取当前承载桌面图标（`SHELLDLL_DefView`）的顶层窗口：
/// - Win11 24H2+：`Progman`（若被第三方壁纸工具拆出到 `WorkerW` 则自动回落）；
/// - Win10 / Win11 23H2 及更早：仅当 `SHELLDLL_DefView` 挂在可见 `WorkerW` 下时返回该 `WorkerW`。
unsafe fn get_desktop_icons_host_window() -> HWND {
    let shell_w = get_default_shell_window();
    if shell_w.is_null() {
        return std::ptr::null_mut();
    }
    if should_use_shell_window_as_desktop_host() {
        if !FindWindowExW(
            shell_w,
            std::ptr::null_mut(),
            defview_w().as_ptr(),
            empty_w().as_ptr(),
        )
        .is_null()
        {
            return shell_w;
        }
        return find_workerw_hosting_defview(shell_w);
    }

    if !FindWindowExW(
        shell_w,
        std::ptr::null_mut(),
        defview_w().as_ptr(),
        empty_w().as_ptr(),
    )
    .is_null()
    {
        return std::ptr::null_mut();
    }
    find_workerw_hosting_defview(shell_w)
}

/// 将隐藏锚点 `helper_hwnd` 放到正确的 Z-order 参考位：
/// - 普通模式：沉底（`HWND_BOTTOM`）；
/// - 显示桌面模式（Win+D）：放到最底层置顶窗口的后面（紧贴桌面之上、任务栏之下）。
unsafe fn prepare_helper_window(desktop_host: HWND, show_desktop: bool) {
    let sentinel = SENTINEL_HWND.load(Ordering::Acquire) as HWND;
    let helper = HELPER_HWND.load(Ordering::Acquire) as HWND;
    if sentinel.is_null() || helper.is_null() {
        return;
    }

    let _ = SetWindowPos(sentinel, HWND_BOTTOM, 0, 0, 0, 0, ZPOS_FLAGS);

    if show_desktop && !desktop_host.is_null() {
        let _ = SetWindowPos(helper, HWND_TOPMOST, 0, 0, 0, 0, ZPOS_FLAGS);

        let mut hwnd = desktop_host;
        loop {
            hwnd = GetWindow(hwnd, GW_HWNDPREV);
            if hwnd.is_null() {
                break;
            }
            if hwnd == helper {
                continue;
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOPMOST) != 0
                && SetWindowPos(helper, hwnd, 0, 0, 0, 0, ZPOS_FLAGS) != 0
            {
                return;
            }
        }
    } else {
        let _ = SetWindowPos(helper, HWND_BOTTOM, 0, 0, 0, 0, ZPOS_FLAGS);
    }
}

/// 同步悬浮窗本体到目标桌面层级（使用 `SWP_NOSENDCHANGING` 绕过自身的 `SWP_NOZORDER` 拦截）。
unsafe fn sync_island_zorder_now(show_desktop: bool) {
    let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
    if island.is_null() || IsWindow(island) == 0 {
        return;
    }
    if show_desktop {
        let helper = HELPER_HWND.load(Ordering::Acquire) as HWND;
        if !helper.is_null() && IsWindow(helper) != 0 {
            let _ = SetWindowPos(island, helper, 0, 0, 0, 0, ZPOS_FLAGS);
            return;
        }
    }
    let _ = SetWindowPos(island, HWND_BOTTOM, 0, 0, 0, 0, ZPOS_FLAGS);
}

unsafe fn check_desktop_state(desktop_host: HWND) -> bool {
    let sentinel = SENTINEL_HWND.load(Ordering::Acquire) as HWND;
    if sentinel.is_null() || IsWindow(sentinel) == 0 {
        return false;
    }

    let desktop_above_sentinel = if !desktop_host.is_null() && IsWindowVisible(desktop_host) != 0 {
        !FindWindowExW(
            std::ptr::null_mut(),
            desktop_host,
            sentinel_class_w().as_ptr(),
            sentinel_title_w().as_ptr(),
        )
        .is_null()
    } else {
        false
    };

    let prev = SHOW_DESKTOP.load(Ordering::Acquire);
    if desktop_above_sentinel != prev {
        SHOW_DESKTOP.store(desktop_above_sentinel, Ordering::Release);
        prepare_helper_window(desktop_host, desktop_above_sentinel);
        sync_island_zorder_now(desktop_above_sentinel);
        let interval = if desktop_above_sentinel {
            INTERVAL_RESTORE_MS
        } else {
            INTERVAL_SHOWDESKTOP_MS
        };
        let _ = SetTimer(sentinel, TIMER_SHOWDESKTOP, interval, None);
        return true;
    }
    false
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND || hwnd.is_null() {
        return;
    }

    if !SHOW_DESKTOP.load(Ordering::Acquire) {
        if should_use_shell_window_as_desktop_host() {
            if hwnd == get_default_shell_window() {
                for _ in 0..5 {
                    if check_desktop_state(hwnd) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                return;
            }
        }

        let shell_w = get_default_shell_window();
        if !shell_w.is_null()
            && class_matches(hwnd, "WorkerW")
            && belong_to_same_process(shell_w, hwnd)
        {
            let mut has_defview = false;
            for _ in 0..5 {
                if !FindWindowExW(
                    hwnd,
                    std::ptr::null_mut(),
                    defview_w().as_ptr(),
                    empty_w().as_ptr(),
                )
                .is_null()
                {
                    has_defview = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            if has_defview {
                for _ in 0..5 {
                    if check_desktop_state(hwnd) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
        }
    } else {
        // 已处于显示桌面态，当外部普通软件被切到前台时立即复核，避免等满 100ms 才退回底层
        let desktop_host = get_desktop_icons_host_window();
        if hwnd != desktop_host {
            for _ in 0..3 {
                if check_desktop_state(desktop_host) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
}

unsafe extern "system" fn sentinel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            if lparam != 0 {
                let wp = &mut *(lparam as *mut WINDOWPOS);
                wp.flags |= SWP_NOZORDER;
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_SHOWDESKTOP {
                let host = get_desktop_icons_host_window();
                let _ = check_desktop_state(host);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn island_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _ref_data: usize,
) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            if lparam != 0 {
                let wp = &mut *(lparam as *mut WINDOWPOS);
                // 阻止系统在显示桌面/最小化全部窗口时把悬浮窗推到离屏坐标 (-32000, -32000)
                if (wp.flags & SWP_NOMOVE) == 0 && (wp.x <= -30000 || wp.y <= -30000) {
                    wp.flags |= SWP_NOMOVE | SWP_NOSIZE;
                }
                // 锁定桌面 Z-order：点击、聚焦、拖动均不抬升到其他普通应用之上
                wp.flags |= SWP_NOZORDER;
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_SYSCOMMAND => {
            let cmd = (wparam & 0xFFF0) as u32;
            if cmd == SC_MINIMIZE || cmd == SC_MAXIMIZE {
                return 0;
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(island_subclass_proc), uid_subclass);
            let _ = ISLAND_HWND.compare_exchange(
                hwnd as isize,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// 必须在 Tauri 主 UI 线程（带消息循环）调用，一次性初始化桌面层哨兵与前台事件钩子。
unsafe fn ensure_watchdog_initialized_on_main_thread() {
    if WATCHDOG_READY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let hinstance = GetModuleHandleW(std::ptr::null());
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(sentinel_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: sentinel_class_w().as_ptr(),
    };
    let _ = RegisterClassW(&wc);

    let sentinel = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        sentinel_class_w().as_ptr(),
        sentinel_title_w().as_ptr(),
        WS_POPUP | WS_DISABLED,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        0,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinstance,
        std::ptr::null(),
    );

    let helper = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        sentinel_class_w().as_ptr(),
        helper_title_w().as_ptr(),
        WS_POPUP | WS_DISABLED,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        0,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinstance,
        std::ptr::null(),
    );

    if sentinel.is_null() || helper.is_null() {
        WATCHDOG_READY.store(false, Ordering::Release);
        return;
    }

    SENTINEL_HWND.store(sentinel as isize, Ordering::Release);
    HELPER_HWND.store(helper as isize, Ordering::Release);

    let _ = SetWindowPos(sentinel, HWND_BOTTOM, 0, 0, 0, 0, ZPOS_FLAGS);
    let _ = SetWindowPos(helper, HWND_BOTTOM, 0, 0, 0, 0, ZPOS_FLAGS);

    let _ = SetWinEventHook(
        EVENT_SYSTEM_FOREGROUND,
        EVENT_SYSTEM_FOREGROUND,
        std::ptr::null_mut(),
        Some(win_event_proc),
        0,
        0,
        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
    );

    let _ = SetTimer(sentinel, TIMER_SHOWDESKTOP, INTERVAL_SHOWDESKTOP_MS, None);
}

/// 关闭系统圆角与默认描边，并把窗口设为不进任务栏/Alt+Tab 的桌面工具窗口（绝不置顶、绝不用 SetWindowRgn）。
pub fn configure_surface(window: &tauri::WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let raw = hwnd.0 as HWND;
    let corner_pref: u32 = DWMWCP_DONOTROUND as u32;
    let border_none: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE
    unsafe {
        let _ = DwmSetWindowAttribute(
            raw,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corner_pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            raw,
            DWMWA_BORDER_COLOR as u32,
            (&border_none as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );

        let ex = GetWindowLongPtrW(raw, GWL_EXSTYLE) as u32;
        let next_ex = (ex | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW & !WS_EX_TOPMOST;
        if next_ex != ex {
            let _ = SetWindowLongPtrW(raw, GWL_EXSTYLE, next_ex as isize);
        }

        let style = GetWindowLongPtrW(raw, GWL_STYLE) as u32;
        let next_style = style & !WS_MINIMIZEBOX & !WS_MAXIMIZEBOX;
        if next_style != style {
            let _ = SetWindowLongPtrW(raw, GWL_STYLE, next_style as isize);
        }
    }
}

/// 将悬浮窗挂载到纯桌面层级并静默显示（不抢占当前软件焦点、绝不盖住任何打开的应用）。
pub fn attach_and_show_on_desktop(app: &AppHandle, window: &tauri::WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        let _ = window.show();
        return;
    };
    let raw_isize = hwnd.0 as isize;
    let _ = app.run_on_main_thread(move || unsafe {
        ensure_watchdog_initialized_on_main_thread();

        let raw = raw_isize as HWND;
        if raw.is_null() || IsWindow(raw) == 0 {
            return;
        }
        ISLAND_HWND.store(raw_isize, Ordering::Release);
        let _ = SetWindowSubclass(raw, Some(island_subclass_proc), SUBCLASS_ID, 0);

        let host = get_desktop_icons_host_window();
        let _ = check_desktop_state(host);
        let show_desktop = SHOW_DESKTOP.load(Ordering::Acquire);
        prepare_helper_window(host, show_desktop);
        sync_island_zorder_now(show_desktop);

        let _ = ShowWindow(raw, SW_SHOWNOACTIVATE);
        sync_island_zorder_now(SHOW_DESKTOP.load(Ordering::Acquire));
    });
}
