//! 独立置顶「灵动岛」悬浮窗模块。
//!
//! 复用了与主窗口相同的 `bridge::BRIDGE_SCRIPT`，因此在「本机网关模式」与
//! 「远程连接模式」下都能直接通过 `window.workbuddyDesktop` 读取实时报表、
//! 请求日志与御三家账号配额，无需额外维护第二套网络通道。

use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::{bridge, gateway};

pub const FLOAT_ISLAND_LABEL: &str = "float-island";

const DEFAULT_WIDTH: f64 = 200.0;
const DEFAULT_HEIGHT: f64 = 46.0;
const MIN_WIDTH: f64 = 160.0;
const MAX_WIDTH: f64 = 520.0;
const MIN_HEIGHT: f64 = 36.0;
const MAX_HEIGHT: f64 = 600.0;

fn create_window(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let client_version = app.package_info().version.to_string();
    let window = WebviewWindowBuilder::new(
        app,
        FLOAT_ISLAND_LABEL,
        WebviewUrl::App("float-island.html".into()),
    )
    .title("Agent2API")
    .inner_size(DEFAULT_WIDTH, DEFAULT_HEIGHT)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .shadow(false)
    .visible(false)
    .initialization_script(&bridge::bridge_js(&client_version))
    .build()?;

    // 初始停靠在主显示器顶部居中
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let screen_w = monitor.size().width as f64 / scale;
        let x = ((screen_w - DEFAULT_WIDTH) / 2.0).max(0.0);
        let _ = window.set_position(LogicalPosition::new(x, 10.0));
    }

    let _ = window.show();
    Ok(window)
}

pub fn show(app: &AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_always_on_top(true);
        return Ok(());
    }
    create_window(app).map(|_| ()).map_err(|e| format!("创建灵动岛窗口失败: {e}"))
}

pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) {
        let _ = window.hide();
    }
}

pub fn toggle(app: &AppHandle) {
    if is_visible(app) {
        hide(app);
    } else {
        let _ = show(app);
    }
}

pub fn is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(FLOAT_ISLAND_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
pub fn float_island_show(app: AppHandle) -> Result<(), String> {
    show(&app)
}

#[tauri::command]
pub fn float_island_hide(app: AppHandle) {
    hide(&app);
}

#[tauri::command]
pub fn float_island_toggle(app: AppHandle) {
    toggle(&app);
}

#[tauri::command]
pub fn float_island_is_visible(app: AppHandle) -> bool {
    is_visible(&app)
}

/// 按当前状态（静默胶囊 / 实时活动 / 展开面板）动态调整窗口尺寸，同时保持水平中心对齐。
#[tauri::command]
pub fn float_island_set_bounds(app: AppHandle, width: f64, height: f64) -> Result<(), String> {
    let Some(window) = app.get_webview_window(FLOAT_ISLAND_LABEL) else {
        return Ok(());
    };
    let next_w = width.clamp(MIN_WIDTH, MAX_WIDTH);
    let next_h = height.clamp(MIN_HEIGHT, MAX_HEIGHT);
    let scale = window.scale_factor().unwrap_or(1.0);
    if let (Ok(old_pos), Ok(old_size)) = (window.outer_position(), window.outer_size()) {
        let old_w = old_size.width as f64 / scale;
        let old_x = old_pos.x as f64 / scale;
        let old_y = old_pos.y as f64 / scale;
        let next_x = (old_x + (old_w - next_w) / 2.0).max(0.0);
        let _ = window.set_size(LogicalSize::new(next_w, next_h));
        let _ = window.set_position(LogicalPosition::new(next_x, old_y));
    } else {
        let _ = window.set_size(LogicalSize::new(next_w, next_h));
    }
    Ok(())
}

#[tauri::command]
pub fn float_island_open_main(app: AppHandle, tab: Option<String>) {
    crate::tray::show_main_window(&app);
    if let Some(target_tab) = tab.filter(|t| !t.trim().is_empty()) {
        if let Some(main) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
            let _ = main.emit("float-island-navigate", target_tab);
        }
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
