//! 桌面「灵动岛」悬浮窗模块。
//!
//! 复用了与主窗口相同的 `bridge::BRIDGE_SCRIPT`，因此在「本机网关模式」与
//! 「远程连接模式」下都能直接通过 `window.workbuddyDesktop` 读取实时报表、
//! 请求日志与账号配额，无需额外维护第二套网络通道。
//!
//! 视觉与层级策略：
//! - **纯桌面层级**（不设 always_on_top）：Windows 下由 `float_island_win` 固定在桌面壁纸/图标之上、
//!   所有普通软件窗口之下，既不会被其他软件遮挡误触发，也绝不遮挡任何打开中的软件，并兼容 `Win+D` 显示桌面；
//! - **左上角原地扩缩 + 零 `SetWindowRgn`**：收起态（254×88 / 328×90）与展开态（500×544）共用完全一致的
//!   左/上透明留白（36px / 24px），扩缩过程窗口左上角零位移（`SWP_NOMOVE`），彻底消除 DWM 非客户区青白条
//!   与收起后的换帧闪跳，同时保持柔和阴影无方框截断。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder,
};

use crate::{bridge, gateway, remote, server, tray};

pub const FLOAT_ISLAND_LABEL: &str = "float-island";

/// 左/上透明阴影留白（所有形态保持绝对一致，确保扩缩前后胶囊像素零位移）。
const PAD_LEFT: f64 = 36.0;
const PAD_TOP: f64 = 24.0;
const PAD_RIGHT: f64 = 36.0;
const PAD_BOTTOM_EXPANDED: f64 = 48.0;

/// 胶囊视觉宽度（用于在默认启动时把胶囊视觉居中在主显示器顶部）。
const COMPACT_PILL_WIDTH: f64 = 182.0;

/// 收起态默认窗口尺寸（182×34 胶囊 + 36/36/24/30 透明阴影留白）。
const COMPACT_WIDTH: f64 = 254.0;
const COMPACT_HEIGHT: f64 = 88.0;

/// 防止快速连点托盘菜单或设置开关时并发创建同名窗口。
static CREATING: AtomicBool = AtomicBool::new(false);

/// 若胶囊被拖到屏幕右边缘或底边缘导致展开面板出屏，记录临时平移信息以便收起时还原。
#[derive(Clone, Copy)]
struct ExpandShift {
    orig_x: i32,
    orig_y: i32,
    clamped_x: i32,
    clamped_y: i32,
}

static EXPAND_SHIFT: Mutex<Option<ExpandShift>> = Mutex::new(None);

struct CreatingGuard;
impl Drop for CreatingGuard {
    fn drop(&mut self) {
        CREATING.store(false, Ordering::Release);
    }
}

fn island_url() -> String {
    let main_page = remote::page();
    if let Some((_, query)) = main_page.split_once('?') {
        format!("float-island.html?{query}")
    } else {
        "float-island.html".into()
    }
}

/// 原子调整窗口尺寸，并在靠边展开时临时微调位置防止面板被屏幕边缘裁切。
/// 绝大多数位置（包含默认顶部居中）展开与收起均使用 `SWP_NOMOVE`，窗口左上角像素零位移、彻底无闪屏。
fn resize_window_anchored(
    window: &tauri::WebviewWindow,
    width: f64,
    height: f64,
    expanded: bool,
) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let target_w = (width * scale).round() as i32;
    let target_h = (height * scale).round() as i32;
    if target_w <= 0 || target_h <= 0 {
        return;
    }

    let pos = window.outer_position().ok();
    let mut target_pos: Option<(i32, i32)> = None;

    if expanded {
        if let (Some(pos), Ok(Some(monitor))) = (
            pos,
            window
                .current_monitor()
                .or_else(|_| window.primary_monitor()),
        ) {
            let panel_left = pos.x + (PAD_LEFT * scale).round() as i32;
            let panel_top = pos.y + (PAD_TOP * scale).round() as i32;
            let panel_right = pos.x + ((width - PAD_RIGHT) * scale).round() as i32;
            let panel_bottom = pos.y + ((height - PAD_BOTTOM_EXPANDED) * scale).round() as i32;

            let margin = (8.0 * scale).round() as i32;
            let mon_left = monitor.position().x + margin;
            let mon_top = monitor.position().y + margin;
            let mon_right = monitor.position().x + monitor.size().width as i32 - margin;
            let mon_bottom = monitor.position().y + monitor.size().height as i32 - margin;

            let mut dx = 0i32;
            let mut dy = 0i32;
            if panel_left < mon_left {
                dx = mon_left - panel_left;
            } else if panel_right > mon_right {
                dx = mon_right - panel_right;
            }
            if panel_top < mon_top {
                dy = mon_top - panel_top;
            } else if panel_bottom > mon_bottom {
                dy = mon_bottom - panel_bottom;
            }

            if let Ok(mut guard) = EXPAND_SHIFT.lock() {
                if dx != 0 || dy != 0 {
                    let clamped_x = pos.x + dx;
                    let clamped_y = pos.y + dy;
                    *guard = Some(ExpandShift {
                        orig_x: pos.x,
                        orig_y: pos.y,
                        clamped_x,
                        clamped_y,
                    });
                    target_pos = Some((clamped_x, clamped_y));
                } else {
                    *guard = None;
                }
            }
        }
    } else if let Ok(mut guard) = EXPAND_SHIFT.lock() {
        if let Some(shift) = guard.take() {
            if let Some(pos) = pos {
                // 若展开期间用户没有手动拖动面板，则收起时静默还原到展开前的原始停靠位置
                if (pos.x - shift.clamped_x).abs() <= 2 && (pos.y - shift.clamped_y).abs() <= 2 {
                    target_pos = Some((shift.orig_x, shift.orig_y));
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING,
            SWP_NOZORDER,
        };
        if let Ok(hwnd) = window.hwnd() {
            let base_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
            unsafe {
                if let Some((nx, ny)) = target_pos {
                    let _ = SetWindowPos(
                        hwnd.0 as _,
                        std::ptr::null_mut(),
                        nx,
                        ny,
                        target_w,
                        target_h,
                        base_flags,
                    );
                } else {
                    let _ = SetWindowPos(
                        hwnd.0 as _,
                        std::ptr::null_mut(),
                        0,
                        0,
                        target_w,
                        target_h,
                        base_flags | SWP_NOMOVE,
                    );
                }
            }
            return;
        }
    }

    let _ = window.set_size(LogicalSize::new(width, height));
    if let Some((nx, ny)) = target_pos {
        let _ = window.set_position(LogicalPosition::new(
            nx as f64 / scale,
            ny as f64 / scale,
        ));
    }
}

fn create_window(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let client_version = app.package_info().version.to_string();
    let builder = WebviewWindowBuilder::new(
        app,
        FLOAT_ISLAND_LABEL,
        WebviewUrl::App(island_url().into()),
    )
    .title("Agent2API")
    .inner_size(COMPACT_WIDTH, COMPACT_HEIGHT)
    .decorations(false)
    .transparent(true)
    .background_color(tauri::window::Color(0, 0, 0, 0))
    .always_on_top(false)
    .skip_taskbar(true)
    .resizable(false)
    .shadow(false)
    .visible(false)
    .initialization_script(&bridge::bridge_js(&client_version));

    // Windows 下主窗口与悬浮窗共享默认 WebView2 数据目录（以便同步 localStorage 主题与单位设置），
    // 必须传入与主窗口完全一致的 additional_browser_args，否则 WebView2 会返回 0x8007139F 拒绝建窗。
    #[cfg(target_os = "windows")]
    let builder = builder.additional_browser_args(&crate::graphics::windows_browser_args(true));

    let window = builder.build()?;

    #[cfg(target_os = "windows")]
    crate::float_island_win::configure_surface(&window);

    // 初始停靠在主显示器顶部居中（以胶囊本体 182px 视觉居中，胶囊顶部距屏顶 24px）
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let origin_x = monitor.position().x as f64 / scale;
        let origin_y = monitor.position().y as f64 / scale;
        let screen_w = monitor.size().width as f64 / scale;
        let x = origin_x + ((screen_w - COMPACT_PILL_WIDTH) / 2.0 - PAD_LEFT).max(0.0);
        let _ = window.set_position(LogicalPosition::new(x, origin_y));
    }

    #[cfg(target_os = "windows")]
    crate::float_island_win::attach_and_show_on_desktop(app, &window);

    #[cfg(not(target_os = "windows"))]
    let _ = window.show();

    Ok(window)
}

fn show_sync(app: &AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        let _ = window.unminimize();
        #[cfg(target_os = "windows")]
        crate::float_island_win::attach_and_show_on_desktop(app, &window);
        #[cfg(not(target_os = "windows"))]
        let _ = window.show();
        tray::sync_float_island_checked(app, true);
        return Ok(());
    }
    if CREATING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok(());
    }
    let _guard = CreatingGuard;
    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        let _ = window.unminimize();
        #[cfg(target_os = "windows")]
        crate::float_island_win::attach_and_show_on_desktop(app, &window);
        #[cfg(not(target_os = "windows"))]
        let _ = window.show();
        tray::sync_float_island_checked(app, true);
        return Ok(());
    }
    match create_window(app) {
        Ok(_) => {
            tray::sync_float_island_checked(app, true);
            Ok(())
        }
        Err(error) => {
            tray::sync_float_island_checked(app, false);
            let msg = format!("创建灵动岛窗口失败: {error}");
            eprintln!("[FloatIsland] ❌ {msg}");
            server::logging::log("[FloatIsland]", &format!("❌ {msg}"));
            Err(msg)
        }
    }
}

/// 异步显示（在工作线程调用建窗，避免 Windows 托盘回调/同步命令在主线程建窗死锁）。
pub async fn show_async(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || show_sync(&app))
        .await
        .map_err(|error| format!("灵动岛创建任务异常: {error}"))?
}

/// 后台触发显示：供应用启动阶段与非异步回调调用。
pub fn spawn_show(app: &AppHandle) {
    let handle = app.clone();
    crate::desktop_runtime().spawn(async move {
        let _ = show_async(handle).await;
    });
}

pub fn hide(app: &AppHandle) {
    if let Ok(mut guard) = EXPAND_SHIFT.lock() {
        *guard = None;
    }
    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        resize_window_anchored(&window, COMPACT_WIDTH, COMPACT_HEIGHT, false);
        let _ = window.hide();
    }
    tray::sync_float_island_checked(app, false);
}

pub async fn toggle_async(app: AppHandle) -> Result<bool, String> {
    if is_visible(&app) {
        hide(&app);
        Ok(false)
    } else {
        show_async(app).await?;
        Ok(true)
    }
}

/// 后台切换显示/隐藏：供系统托盘右键菜单调用，不阻塞主消息循环。
pub fn spawn_toggle(app: &AppHandle) {
    let handle = app.clone();
    crate::desktop_runtime().spawn(async move {
        let _ = toggle_async(handle).await;
    });
}

/// 远端模式在不重启进程的情况下切换服务器时，刷新已存在的悬浮窗使其重新挂载新连接上下文。
pub fn on_remote_server_changed(app: &AppHandle) {
    let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) else {
        return;
    };
    let was_visible = window.is_visible().unwrap_or(false);
    let _ = window.destroy();
    tray::sync_float_island_checked(app, false);
    if was_visible {
        let handle = app.clone();
        crate::desktop_runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            let _ = show_async(handle).await;
        });
    }
}

pub fn is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(FLOAT_ISLAND_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
pub async fn float_island_show(app: AppHandle) -> Result<(), String> {
    show_async(app).await
}

#[tauri::command]
pub fn float_island_hide(app: AppHandle) {
    hide(&app);
}

#[tauri::command]
pub async fn float_island_toggle(app: AppHandle) -> Result<bool, String> {
    toggle_async(app).await
}

#[tauri::command]
pub fn float_island_is_visible(app: AppHandle) -> bool {
    is_visible(&app)
}

#[tauri::command]
pub fn float_island_set_bounds(
    app: AppHandle,
    width: f64,
    height: f64,
    expanded: Option<bool>,
) -> Result<(), String> {
    let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) else {
        return Ok(());
    };
    let w = width.clamp(220.0, 620.0);
    let h = height.clamp(72.0, 700.0);
    resize_window_anchored(&window, w, h, expanded.unwrap_or(false));
    Ok(())
}

/// 保留兼容性占位命令（已废弃 `SetWindowRgn` 区域裁剪，避免 DWM 非客户区青白条瑕疵）。
#[tauri::command]
pub fn float_island_set_hitbox(
    _app: AppHandle,
    _x: f64,
    _y: f64,
    _width: f64,
    _height: f64,
    _ensure_on_screen: Option<bool>,
    _full_stage: Option<bool>,
) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
pub fn float_island_open_main(app: AppHandle, tab: Option<String>) {
    crate::tray::show_main_window(&app);
    if let Some(target_tab) = tab.filter(|t| !t.trim().is_empty()) {
        let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, "float-island-navigate", target_tab);
    }
}

#[tauri::command]
pub fn float_island_open_web(url: Option<String>) -> Result<(), String> {
    let target = url
        .map(|s| s.trim().to_string())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", gateway::proxy_port()));
    crate::login::open_in_browser(&target)
}
