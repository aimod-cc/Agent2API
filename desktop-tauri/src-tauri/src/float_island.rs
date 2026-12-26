//! 桌面「灵动岛」悬浮窗模块。
//!
//! 复用了与主窗口相同的 `bridge::BRIDGE_SCRIPT`，因此在「本机网关模式」与
//! 「远程连接模式」下都能直接通过 `window.workbuddyDesktop` 读取实时报表、
//! 请求日志与账号配额，无需额外维护第二套网络通道。
//!
//! 视觉与层级策略：
//! - **纯桌面层级**（不设 always_on_top）：Windows 下由 `float_island_win` 固定在桌面壁纸/图标之上、
//!   所有普通软件窗口之下，绝不遮挡任何打开中的软件，兼容 `Win+D` 显示桌面与点击空白桌面不消失；
//! - **固定居中透明舞台（504×544）+ 精确点击穿透**：窗口尺寸恒定不变（零 `SetWindowPos` 改尺寸、
//!   零 `SetWindowRgn` 区域裁剪），收起胶囊与展开面板在舞台水平中心对称形变，彻底消除换帧闪跳与
//!   DWM 非客户区青白条；同时透明区域由 `float_island_win` 实时透传鼠标事件至桌面，收起后无任何右键死区。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, LogicalPosition, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::{bridge, gateway, remote, server, tray};

pub const FLOAT_ISLAND_LABEL: &str = "float-island";

/// 固定居中透明舞台尺寸（与 `float_island_win.rs` / `styles.css` 严格一致）。
const STAGE_WIDTH: f64 = 504.0;
const STAGE_HEIGHT: f64 = 544.0;

/// 展开面板（428×472）在 504×544 居中舞台内的四边留白（用于屏幕边缘防裁切测算）。
const PANEL_PAD_LEFT: f64 = 38.0;
const PANEL_PAD_TOP: f64 = 24.0;
const PANEL_PAD_RIGHT: f64 = 38.0;
const PANEL_PAD_BOTTOM: f64 = 48.0;

/// 防止快速连点托盘菜单或设置开关时并发创建同名窗口。
static CREATING: AtomicBool = AtomicBool::new(false);

/// 若胶囊被拖到屏幕边缘导致展开面板可能出屏，记录临时平移信息以便收起后静默还原。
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

/// 仅在靠边展开可能裁切 428×472 面板时做纯平移（绝不改窗口尺寸），并在收起时静默还原。
/// 默认顶部居中位置 `dx == 0 && dy == 0`，全程零 `SetWindowPos` 调用。
fn adjust_edge_shift(window: &tauri::WebviewWindow, expanded: bool) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(pos) = window.outer_position() else {
        return;
    };
    let mut target_pos: Option<(i32, i32)> = None;

    if expanded {
        if let Ok(Some(monitor)) = window
            .current_monitor()
            .or_else(|_| window.primary_monitor())
        {
            let panel_left = pos.x + (PANEL_PAD_LEFT * scale).round() as i32;
            let panel_top = pos.y + (PANEL_PAD_TOP * scale).round() as i32;
            let panel_right = pos.x + ((STAGE_WIDTH - PANEL_PAD_RIGHT) * scale).round() as i32;
            let panel_bottom = pos.y + ((STAGE_HEIGHT - PANEL_PAD_BOTTOM) * scale).round() as i32;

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
            // 若展开期间用户没有手动拖动面板，则收起动画完成后静默还原到展开前的位置
            if (pos.x - shift.clamped_x).abs() <= 2 && (pos.y - shift.clamped_y).abs() <= 2 {
                target_pos = Some((shift.orig_x, shift.orig_y));
            }
        }
    }

    let Some((nx, ny)) = target_pos else {
        return;
    };

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE,
            SWP_NOZORDER,
        };
        if let Ok(hwnd) = window.hwnd() {
            let flags =
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
            unsafe {
                let _ = SetWindowPos(hwnd.0 as _, std::ptr::null_mut(), nx, ny, 0, 0, flags);
            }
            return;
        }
    }

    let _ = window.set_position(LogicalPosition::new(nx as f64 / scale, ny as f64 / scale));
}

fn create_window(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let client_version = app.package_info().version.to_string();
    let builder = WebviewWindowBuilder::new(
        app,
        FLOAT_ISLAND_LABEL,
        WebviewUrl::App(island_url().into()),
    )
    .title("Agent2API")
    .inner_size(STAGE_WIDTH, STAGE_HEIGHT)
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
    {
        crate::float_island_win::configure_surface(&window);
        crate::float_island_win::reset_compact_hitbox();
    }

    // 固定 504×544 居中舞台默认停靠在主显示器顶部正中（胶囊顶部距屏顶 24px）
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let origin_x = monitor.position().x as f64 / scale;
        let origin_y = monitor.position().y as f64 / scale;
        let screen_w = monitor.size().width as f64 / scale;
        let x = origin_x + ((screen_w - STAGE_WIDTH) / 2.0).max(0.0);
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
    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        // 若在靠边展开状态下直接隐藏，先静默还原临时平移位，下次再显示时仍回到用户停靠处
        adjust_edge_shift(&window, false);
        if let Ok(mut guard) = EXPAND_SHIFT.lock() {
            *guard = None;
        }
        #[cfg(target_os = "windows")]
        crate::float_island_win::hide_on_desktop(app, &window);
        #[cfg(not(target_os = "windows"))]
        let _ = window.hide();
    } else {
        if let Ok(mut guard) = EXPAND_SHIFT.lock() {
            *guard = None;
        }
        #[cfg(target_os = "windows")]
        crate::float_island_win::reset_compact_hitbox();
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

/// 保留兼容性占位命令（已改用固定居中 504×544 舞台，不再动态调整窗口尺寸）。
#[tauri::command]
pub fn float_island_set_bounds(
    _app: AppHandle,
    _width: f64,
    _height: f64,
    _expanded: Option<bool>,
) -> Result<(), String> {
    Ok(())
}

/// 更新固定舞台上的交互热区（其余透明区域完全点击穿透至桌面），并按需处理靠边展开的临时平移/还原。
#[tauri::command]
pub fn float_island_set_hitbox(
    app: AppHandle,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    ensure_on_screen: Option<bool>,
    restore_shift: Option<bool>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        crate::float_island_win::set_hitbox(x, y, width, height);
        crate::float_island_win::refresh_click_through_async(&app);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (x, y, width, height);

    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        if ensure_on_screen == Some(true) {
            adjust_edge_shift(&window, true);
        } else if restore_shift == Some(true) {
            adjust_edge_shift(&window, false);
        }
    }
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
