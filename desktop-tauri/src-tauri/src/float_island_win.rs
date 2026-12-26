//! Windows 桌面悬浮窗层级与精确点击穿透管理模块。
//!
//! 职责：
//! 1. **纯桌面层级（永不遮挡其他软件，且点桌面永不消失）**：
//!    - 悬浮窗绝不设 `WS_EX_TOPMOST`，始终附加 `WS_EX_TOOLWINDOW`（不进任务栏、不进 Alt+Tab、忽略 Win+M）；
//!    - 通过 `SetWindowSubclass` 拦截 `WM_WINDOWPOSCHANGING` 注入 `SWP_NOZORDER`，点击/拖拽悬浮窗绝不抬升到其他软件上方；
//!      同时拦截 `WM_SYSCOMMAND (SC_MINIMIZE / SC_MAXIMIZE)` 与 `(-32000, -32000)` 离屏坐标；
//!    - 结合 Rainmeter 4.5.22+（含 PR #413 对 Win11 24H2 的适配）哨兵机制与「桌面宿主压盖自愈」：
//!      无论按下 `Win+D` 还是在桌面上点击空白处（导致 `Progman` 瞬时跃升到悬浮窗之上），都会通过
//!      `WM_ACTIVATE(WA_INACTIVE)`、`EVENT_SYSTEM_FOREGROUND` 与定时巡检将悬浮窗立刻插回桌面宿主紧上方、
//!      所有已打开软件紧下方，且始终保持非置顶，因此既不会被桌面壁纸盖住，又绝不遮挡任何打开中的软件。
//! 2. **固定居中舞台 + 零闪烁精确点击穿透**：
//!    - 悬浮窗始终维持固定居中透明画布（504×544），扩缩过程零 `SetWindowPos` 改尺寸、零 `SetWindowRgn`；
//!    - 窗口显示后一次性常驻 `WS_EX_LAYERED`，后续轮询鼠标位置与逻辑交互区（胶囊或展开面板）并**仅切换单个
//!      `WS_EX_TRANSPARENT` 位**（绝不反复开关 `WS_EX_LAYERED`、绝不触发 `SWP_FRAMECHANGED` 或 `ShowWindow`），
//!      从而做到展开/收起零闪烁、收起后透明区 100% 透传桌面左右键与框选，且鼠标按下期间双向锁定拖拽不丢手、不劫持。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::OnceLock;

use tauri::AppHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, FindWindowExW, FindWindowW, GetClassNameW, GetCursorPos,
    GetShellWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, KillTimer, RegisterClassW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, CW_USEDEFAULT, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GWL_STYLE,
    GW_HWNDNEXT, GW_HWNDPREV, HWND_BOTTOM, HWND_TOP, HWND_TOPMOST, SC_MAXIMIZE, SC_MINIMIZE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_SHOWNOACTIVATE, WA_INACTIVE, WINDOWPOS, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS,
    WM_ACTIVATE, WM_NCDESTROY, WM_SYSCOMMAND, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSW,
    WS_DISABLED, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
};

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vkey: i32) -> i16;
}

const VK_LBUTTON: i32 = 0x01;
const VK_RBUTTON: i32 = 0x02;

/// 固定透明舞台逻辑尺寸（与 `float_island.rs` / `styles.css` 保持一致）。
pub const STAGE_WIDTH: f64 = 504.0;
pub const STAGE_HEIGHT: f64 = 544.0;

/// 默认收起态静默胶囊交互区（182×34 水平居中于 504×544，外扩 4px 方便点击悬停）。
const DEFAULT_HITBOX_X: i32 = 157;
const DEFAULT_HITBOX_Y: i32 = 20;
const DEFAULT_HITBOX_W: i32 = 190;
const DEFAULT_HITBOX_H: i32 = 42;

const SUBCLASS_ID: usize = 0x4132_4946; // "A2IF"
const TIMER_SHOWDESKTOP: usize = 1;
const TIMER_HITTEST: usize = 2;
const TIMER_ZORDER_RECHECK: usize = 3;

const INTERVAL_SHOWDESKTOP_MS: u32 = 200;
const INTERVAL_RESTORE_MS: u32 = 100;
const INTERVAL_HITTEST_MS: u32 = 20;
const INTERVAL_ZORDER_RECHECK_MS: u32 = 30;

const ZPOS_FLAGS: u32 =
    SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING;

static WATCHDOG_READY: AtomicBool = AtomicBool::new(false);
static SHOW_DESKTOP: AtomicBool = AtomicBool::new(false);
static CLICK_THROUGH: AtomicBool = AtomicBool::new(true);

static SENTINEL_HWND: AtomicIsize = AtomicIsize::new(0);
static HELPER_HWND: AtomicIsize = AtomicIsize::new(0);
static ISLAND_HWND: AtomicIsize = AtomicIsize::new(0);
static CACHED_SHELL_W: AtomicIsize = AtomicIsize::new(0);

static HITBOX_X: AtomicI32 = AtomicI32::new(DEFAULT_HITBOX_X);
static HITBOX_Y: AtomicI32 = AtomicI32::new(DEFAULT_HITBOX_Y);
static HITBOX_W: AtomicI32 = AtomicI32::new(DEFAULT_HITBOX_W);
static HITBOX_H: AtomicI32 = AtomicI32::new(DEFAULT_HITBOX_H);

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

/// 获取用于判定「显示桌面（Win+D）」状态的桌面宿主窗口（对齐 Rainmeter PR #413）：
/// - Win11 24H2+：`Progman`（若被壁纸工具拆出到 `WorkerW` 则自动回落）；
/// - Win10 / Win11 23H2 及更早：仅当 `SHELLDLL_DefView` 挂在可见 `WorkerW` 下时返回该 `WorkerW`。
unsafe fn get_show_desktop_host_window() -> HWND {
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

/// 获取当前实际绘制桌面壁纸/图标的顶层窗口（用于防止点击桌面把悬浮窗压到壁纸背后）。
unsafe fn get_actual_desktop_window() -> HWND {
    let host = get_show_desktop_host_window();
    if !host.is_null() {
        return host;
    }
    get_default_shell_window()
}

/// 判断 `target` 在系统 Z-order 中是否位于 `anchor` 下方（即被 `anchor` 盖住）。
unsafe fn is_window_below(target: HWND, anchor: HWND) -> bool {
    if target.is_null() || anchor.is_null() || target == anchor {
        return false;
    }
    let mut cur = anchor;
    for _ in 0..4096 {
        cur = GetWindow(cur, GW_HWNDNEXT);
        if cur.is_null() {
            return false;
        }
        if cur == target {
            return true;
        }
    }
    false
}

/// 将 `island` 精确插入到 `anchor`（桌面宿主）紧上方、且严格低于 `anchor` 上方的所有窗口。
///
/// - 当有普通软件开在桌面上方时：`prev` 是最底层的普通软件，插入其后使悬浮窗位于所有软件之下、桌面之上；
/// - 当处于 `Win+D` 或点击桌面使 `Progman` 处于非置顶层最顶端时：`prev` 是最底层的置顶窗口（或空），
///   Windows 会把非置顶窗口 `island` 放到非置顶层顶端、桌面宿主紧上方且**继续保持非置顶**，
///   因此既稳稳显示在桌面上，又会在打开任何软件时自动被新软件盖住。
unsafe fn place_immediately_above(island: HWND, anchor: HWND) {
    if island.is_null() || anchor.is_null() || island == anchor {
        return;
    }
    let sentinel = SENTINEL_HWND.load(Ordering::Acquire) as HWND;
    let helper = HELPER_HWND.load(Ordering::Acquire) as HWND;

    let mut cur = anchor;
    for _ in 0..64 {
        let prev = GetWindow(cur, GW_HWNDPREV);
        if prev.is_null() {
            let _ = SetWindowPos(island, HWND_TOP, 0, 0, 0, 0, ZPOS_FLAGS);
            return;
        }
        if prev == island {
            return;
        }
        if prev == sentinel || prev == helper {
            cur = prev;
            continue;
        }
        if SetWindowPos(island, prev, 0, 0, 0, 0, ZPOS_FLAGS) != 0
            && !is_window_below(island, anchor)
        {
            return;
        }
        cur = prev;
    }

    let _ = SetWindowPos(island, HWND_TOP, 0, 0, 0, 0, ZPOS_FLAGS);
}

/// 若悬浮窗因点击桌面或系统重排而被压到了桌面宿主（`Progman`/`WorkerW`）下方，立即插回其紧上方。
unsafe fn ensure_island_above_desktop_if_buried() {
    let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
    if island.is_null() || IsWindow(island) == 0 || IsWindowVisible(island) == 0 {
        return;
    }
    let desktop = get_actual_desktop_window();
    if !desktop.is_null() && IsWindowVisible(desktop) != 0 && is_window_below(island, desktop) {
        place_immediately_above(island, desktop);
    }
}

/// 将隐藏锚点 `helper_hwnd` 与贴底哨兵 `sentinel_hwnd` 放到正确的参考位。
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
unsafe fn sync_island_zorder_now(show_desktop: bool, desktop_host: HWND) {
    let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
    if island.is_null() || IsWindow(island) == 0 {
        return;
    }
    if show_desktop {
        let anchor = if !desktop_host.is_null() {
            desktop_host
        } else {
            get_actual_desktop_window()
        };
        if !anchor.is_null() {
            place_immediately_above(island, anchor);
            return;
        }
        let helper = HELPER_HWND.load(Ordering::Acquire) as HWND;
        if !helper.is_null() && IsWindow(helper) != 0 {
            let _ = SetWindowPos(island, helper, 0, 0, 0, 0, ZPOS_FLAGS);
            return;
        }
    }
    let _ = SetWindowPos(island, HWND_BOTTOM, 0, 0, 0, 0, ZPOS_FLAGS);
    ensure_island_above_desktop_if_buried();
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
        let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
        if !island.is_null() && IsWindow(island) != 0 && IsWindowVisible(island) != 0 {
            sync_island_zorder_now(desktop_above_sentinel, desktop_host);
        }
        let interval = if desktop_above_sentinel {
            INTERVAL_RESTORE_MS
        } else {
            INTERVAL_SHOWDESKTOP_MS
        };
        let _ = SetTimer(sentinel, TIMER_SHOWDESKTOP, interval, None);
        return true;
    }

    // 即使显示桌面状态未翻转，若用户点击桌面导致 Progman 跃升到悬浮窗上方，也要立刻插回其紧上方
    ensure_island_above_desktop_if_buried();
    false
}

/// 仅修改 `WS_EX_TRANSPARENT` 单个位，始终保持 `WS_EX_LAYERED` 常驻且绝不调用 `SWP_FRAMECHANGED`/`ShowWindow`。
unsafe fn apply_click_through_bit(hwnd: HWND, enable: bool) {
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let mut next_ex = ex | WS_EX_LAYERED;
    if enable {
        next_ex |= WS_EX_TRANSPARENT;
    } else {
        next_ex &= !WS_EX_TRANSPARENT;
    }
    if next_ex != ex {
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex as isize);
    }
    CLICK_THROUGH.store(enable, Ordering::Release);
}

/// 按当前鼠标屏幕坐标与逻辑交互区（胶囊 / 展开面板）刷新点击穿透状态。
unsafe fn update_click_through_now() {
    let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
    if island.is_null() || IsWindow(island) == 0 || IsWindowVisible(island) == 0 {
        return;
    }

    // 左右键按住期间双向锁定当前穿透态：
    // - 拖动胶囊/面板时绝不因鼠标甩出交互区而中途脱手；
    // - 桌面框选或拖拽桌面图标路过胶囊时绝不中途劫持桌面事件。
    let lbtn_down = (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0;
    let rbtn_down = (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000) != 0;
    if lbtn_down || rbtn_down {
        return;
    }

    let mut pt = POINT { x: 0, y: 0 };
    if GetCursorPos(&mut pt) == 0 {
        return;
    }
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetWindowRect(island, &mut rc) == 0 {
        return;
    }
    let phys_w = rc.right - rc.left;
    let phys_h = rc.bottom - rc.top;
    if phys_w <= 0 || phys_h <= 0 {
        return;
    }

    // 按真实物理宽高与固定逻辑舞台比值换算 DPI，跨屏/任意缩放比例下均逐像素精确对齐
    let scale_x = phys_w as f64 / STAGE_WIDTH;
    let scale_y = phys_h as f64 / STAGE_HEIGHT;
    let lx = (pt.x - rc.left) as f64 / scale_x;
    let ly = (pt.y - rc.top) as f64 / scale_y;

    let hx = HITBOX_X.load(Ordering::Acquire) as f64;
    let hy = HITBOX_Y.load(Ordering::Acquire) as f64;
    let hw = HITBOX_W.load(Ordering::Acquire) as f64;
    let hh = HITBOX_H.load(Ordering::Acquire) as f64;

    let inside = lx >= hx && lx <= hx + hw && ly >= hy && ly <= hy + hh;
    let want_through = !inside;
    let prev_through = CLICK_THROUGH.load(Ordering::Acquire);
    if want_through != prev_through {
        apply_click_through_bit(island, want_through);
    } else {
        let ex = GetWindowLongPtrW(island, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_LAYERED) == 0 || ((ex & WS_EX_TRANSPARENT) != 0) != want_through {
            apply_click_through_bit(island, want_through);
        }
    }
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
                    let changed = check_desktop_state(hwnd);
                    let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
                    if changed && (island.is_null() || !is_window_below(island, hwnd)) {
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
                return;
            }
        }

        if hwnd == shell_w {
            ensure_island_above_desktop_if_buried();
        }
    } else {
        let desktop_host = get_show_desktop_host_window();
        if hwnd == desktop_host || hwnd == get_default_shell_window() {
            // 用户在显示桌面态下再次点击桌面（例如展开面板后点空白桌面）：
            // 系统会把 Progman 提到悬浮窗上方，立即插回其紧上方避免悬浮窗消失在壁纸后。
            for _ in 0..5 {
                ensure_island_above_desktop_if_buried();
                let island = ISLAND_HWND.load(Ordering::Acquire) as HWND;
                let actual = get_actual_desktop_window();
                if island.is_null() || actual.is_null() || !is_window_below(island, actual) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        } else {
            // 外部普通软件切到前台时立即复核，避免等满 100ms 才退回底层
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
                let host = get_show_desktop_host_window();
                let _ = check_desktop_state(host);
            } else if wparam == TIMER_HITTEST {
                update_click_through_now();
            } else if wparam == TIMER_ZORDER_RECHECK {
                let _ = KillTimer(hwnd, TIMER_ZORDER_RECHECK);
                let host = get_show_desktop_host_window();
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
        WM_ACTIVATE => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            if (wparam & 0xFFFF) == WA_INACTIVE as usize {
                // 悬浮窗失焦（如点击桌面收起面板）时立即检查并安排一次短延迟复核，防 Progman 压盖
                ensure_island_above_desktop_if_buried();
                let sentinel = SENTINEL_HWND.load(Ordering::Acquire) as HWND;
                if !sentinel.is_null() && IsWindow(sentinel) != 0 {
                    let _ = SetTimer(sentinel, TIMER_ZORDER_RECHECK, INTERVAL_ZORDER_RECHECK_MS, None);
                }
            }
            res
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

/// 必须在 Tauri 主 UI 线程（带消息循环）调用，一次性初始化桌面层哨兵、点击穿透轮询与前台事件钩子。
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
    let _ = SetTimer(sentinel, TIMER_HITTEST, INTERVAL_HITTEST_MS, None);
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

/// 更新当前允许交互的逻辑矩形区域（其余透明区域完全点击穿透至桌面）。
pub fn set_hitbox(x: f64, y: f64, width: f64, height: f64) {
    let hx = x.clamp(0.0, STAGE_WIDTH).round() as i32;
    let hy = y.clamp(0.0, STAGE_HEIGHT).round() as i32;
    let hw = width.clamp(1.0, STAGE_WIDTH).round() as i32;
    let hh = height.clamp(1.0, STAGE_HEIGHT).round() as i32;
    HITBOX_X.store(hx, Ordering::Release);
    HITBOX_Y.store(hy, Ordering::Release);
    HITBOX_W.store(hw, Ordering::Release);
    HITBOX_H.store(hh, Ordering::Release);
}

/// 重置为默认收起态胶囊交互区。
pub fn reset_compact_hitbox() {
    HITBOX_X.store(DEFAULT_HITBOX_X, Ordering::Release);
    HITBOX_Y.store(DEFAULT_HITBOX_Y, Ordering::Release);
    HITBOX_W.store(DEFAULT_HITBOX_W, Ordering::Release);
    HITBOX_H.store(DEFAULT_HITBOX_H, Ordering::Release);
}

/// 立即在主线程按最新交互区刷新点击穿透位（不必等下一个 20ms 轮询周期）。
pub fn refresh_click_through_async(app: &AppHandle) {
    let _ = app.run_on_main_thread(|| unsafe {
        update_click_through_now();
    });
}

unsafe fn hide_hwnd_on_desktop(raw: HWND) {
    if raw.is_null() || IsWindow(raw) == 0 {
        return;
    }
    apply_click_through_bit(raw, true);
    let _ = ShowWindow(raw, SW_HIDE);
}

/// 在 Windows 桌面层安全隐藏悬浮窗（与 `attach_and_show_on_desktop` 对称）。
///
/// 悬浮窗建窗时 `visible(false)` 且显示时绕过 `tao::Window::set_visible(true)` 直接调用
/// `ShowWindow(SW_SHOWNOACTIVATE)`，tao 内部缓存的 `WindowFlags::VISIBLE` 始终为 `false`，
/// 直接调用 `window.hide()` 会因 `diff == empty` 空返回而不触发 `SW_HIDE`。
/// 因此在主线程通过原生 `ShowWindow(SW_HIDE)` 隐藏，并恢复透明穿透与默认收起热区。
pub fn hide_on_desktop(app: &AppHandle, window: &tauri::WebviewWindow) {
    reset_compact_hitbox();
    let Ok(hwnd) = window.hwnd() else {
        let _ = window.hide();
        return;
    };
    let raw_isize = hwnd.0 as isize;
    let _ = app.run_on_main_thread(move || unsafe {
        hide_hwnd_on_desktop(raw_isize as HWND);
    });
}

/// 将悬浮窗挂载到纯桌面层级、启用常驻透明穿透并静默显示（不抢焦点、绝不盖住任何打开的应用）。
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

        let host = get_show_desktop_host_window();
        let _ = check_desktop_state(host);
        let show_desktop = SHOW_DESKTOP.load(Ordering::Acquire);
        prepare_helper_window(host, show_desktop);
        sync_island_zorder_now(show_desktop, host);

        let _ = ShowWindow(raw, SW_SHOWNOACTIVATE);
        sync_island_zorder_now(SHOW_DESKTOP.load(Ordering::Acquire), host);

        // 在 ShowWindow 之后常驻 WS_EX_LAYERED，默认先置为透明穿透，再按当前鼠标位置立即校对一次
        apply_click_through_bit(raw, true);
        update_click_through_now();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;

    #[test]
    fn hide_hwnd_on_desktop_hides_subclassed_tool_window() {
        unsafe {
            let class_name = to_wide("Agent2ApiFloatIslandHideTest");
            let hinstance = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                empty_w().as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );
            assert!(!hwnd.is_null(), "创建测试窗口失败");

            let subclass_ok = SetWindowSubclass(hwnd, Some(island_subclass_proc), SUBCLASS_ID, 0);
            assert_ne!(subclass_ok, 0, "挂载子类化过程失败");

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            assert_ne!(IsWindowVisible(hwnd), 0, "测试窗口应先处于可见状态");

            hide_hwnd_on_desktop(hwnd);
            assert_eq!(IsWindowVisible(hwnd), 0, "原生隐藏后窗口应不可见");
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            assert_ne!(ex & WS_EX_LAYERED, 0, "隐藏后应保留 WS_EX_LAYERED");
            assert_ne!(ex & WS_EX_TRANSPARENT, 0, "隐藏后应恢复 WS_EX_TRANSPARENT");

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            assert_ne!(IsWindowVisible(hwnd), 0, "隐藏后应可正常重新显示");

            let _ = DestroyWindow(hwnd);
        }
    }
}
