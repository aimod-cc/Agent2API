//! 系统托盘：图标、右键菜单、左键唤起主窗口。
//!
//! 托盘是本应用唯一的「后台入口」：关窗后进程仍在跑（见 lib.rs 的关闭到托盘逻辑），
//! 用户只能靠托盘图标把界面叫回来或彻底退出，所以菜单项与左键点击都复用了
//! 同一套 `show_main_window` / 退出实现，避免出现「图标恢复不了窗口」这类死角。
//! 轻量模式下窗口会被整个销毁（见 lib.rs 的 `ensure_main_window`），唤起时按
//! 同一份建窗参数重建 —— 本文件只负责「叫回来」，不关心窗口此刻是隐藏、
//! 最小化还是不存在。
//!
//! 图标直接复用 `app.default_window_icon()`（即 tauri.conf.json 里配置的 bundle 图标），
//! 不额外引入托盘专用图片资源。

use std::sync::Mutex;

use tauri::{
    AppHandle, Emitter, Manager,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, MenuItemKind, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

use crate::native_ui::{self, Locale, TextKey};
use crate::state::AppState;

pub const TRAY_ID: &str = "main-tray";
const MENU_SHOW: &str = "tray-show";
const MENU_FLOAT_ISLAND: &str = "tray-float-island";
const MENU_RESET_UI: &str = "tray-reset-ui";
const MENU_CHECK_UPDATE: &str = "tray-check-update";
const MENU_QUIT: &str = "tray-quit";
const MACOS_MENU_QUIT: &str = "macos-app-quit";
#[cfg(any(target_os = "linux", target_os = "windows"))]
const MENU_COMPATIBILITY: &str = "tray-compatibility";

/// 保存当前托盘菜单中的悬浮窗勾选菜单项，便于显示/隐藏时即时同步打勾状态。
static FLOAT_ISLAND_MENU_ITEM: Mutex<Option<CheckMenuItem<tauri::Wry>>> = Mutex::new(None);

/// 同步托盘右键菜单中「显示灵动岛悬浮窗」的打勾状态。
pub(crate) fn sync_float_island_checked(app: &AppHandle, checked: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(guard) = FLOAT_ISLAND_MENU_ITEM.lock() {
            if let Some(item) = guard.as_ref() {
                let _ = item.set_checked(checked);
                return;
            }
        }
        let _ = refresh_menu(&handle);
    });
}

/// 同一份结构用于首次创建和语言切换；locale 快照保证一次重建内文案一致。
fn build_menu(app: &AppHandle, locale: Locale) -> tauri::Result<Menu<tauri::Wry>> {
    let show_item = MenuItem::with_id(
        app,
        MENU_SHOW,
        native_ui::text_for(locale, TextKey::TrayShowMain),
        true,
        None::<&str>,
    )?;
    let float_island_label = match locale {
        Locale::ZhHans => "显示灵动岛悬浮窗",
        Locale::ZhHant => "顯示靈動島懸浮窗",
        Locale::Ja => "フローティングアイランドを表示",
        Locale::Ko => "플로팅 아일랜드 표시",
        Locale::PtBr => "Mostrar Ilha Flutuante",
        Locale::En => "Show Float Island",
    };
    let float_island_item = CheckMenuItem::with_id(
        app,
        MENU_FLOAT_ISLAND,
        float_island_label,
        true,
        crate::float_island::is_visible(app),
        None::<&str>,
    )?;
    if let Ok(mut guard) = FLOAT_ISLAND_MENU_ITEM.lock() {
        *guard = Some(float_island_item.clone());
    }
    let reset_ui_item = MenuItem::with_id(
        app,
        MENU_RESET_UI,
        native_ui::text_for(locale, TextKey::TrayResetUi),
        true,
        None::<&str>,
    )?;
    let check_update_item = MenuItem::with_id(
        app,
        MENU_CHECK_UPDATE,
        native_ui::text_for(locale, TextKey::TrayCheckUpdate),
        true,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(
        app,
        MENU_QUIT,
        native_ui::text_for(locale, TextKey::TrayQuit),
        true,
        None::<&str>,
    )?;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let compatibility_item = MenuItem::with_id(
        app,
        MENU_COMPATIBILITY,
        native_ui::text_for(locale, TextKey::CompatibilityRestart),
        true,
        None::<&str>,
    )?;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    return Menu::with_items(
        app,
        &[
            &show_item,
            &float_island_item,
            &reset_ui_item,
            &check_update_item,
            &compatibility_item,
            &separator,
            &quit_item,
        ],
    );
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    Menu::with_items(
        app,
        &[
            &show_item,
            &float_island_item,
            &reset_ui_item,
            &check_update_item,
            &separator,
            &quit_item,
        ],
    )
}

/// 前端每次词典初始化和语言切换都会调用。托盘尚未创建时无副作用。
pub(crate) fn refresh_menu(app: &AppHandle) -> tauri::Result<()> {
    refresh_macos_app_menu(app);
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    tray.set_menu(Some(build_menu(app, native_ui::current())?))?;
    sync_tooltip(app);
    Ok(())
}

/// 根据当前是否处于 WebView2 熔断待恢复态更新托盘悬停提示文字。
pub(crate) fn sync_tooltip(app: &AppHandle) {
    let tooltip = if app.state::<AppState>().window.is_webview_circuit_broken() {
        native_ui::tray_tooltip_circuit_broken(crate::app_title())
    } else {
        crate::app_title().to_string()
    };
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = handle.tray_by_id(TRAY_ID) {
            let _ = tray.set_tooltip(Some(tooltip));
        }
    });
}

/// 在 macOS 上基于默认应用菜单替换末尾的原生 Quit（Cmd+Q）为自定义菜单项：
/// 保留所有原生菜单与复制/粘贴等系统快捷键，同时让 Cmd+Q 走协调退出以优雅停机并清运行标记（issue #893）。
pub(crate) fn install_macos_app_menu(app: &AppHandle) -> tauri::Result<()> {
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(app_submenu)) = menu.items()?.into_iter().next() {
        let items = app_submenu.items()?;
        if matches!(items.last(), Some(MenuItemKind::Predefined(_))) {
            let _ = app_submenu.remove_at(items.len() - 1)?;
            let quit = MenuItem::with_id(
                app,
                MACOS_MENU_QUIT,
                native_ui::text(TextKey::TrayQuit),
                true,
                Some("CmdOrCtrl+Q"),
            )?;
            app_submenu.append(&quit)?;
        }
    }
    app.set_menu(menu)?;
    Ok(())
}

fn refresh_macos_app_menu(app: &AppHandle) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(menu) = app.menu() else {
        return;
    };
    let Ok(items) = menu.items() else {
        return;
    };
    if let Some(MenuItemKind::Submenu(app_submenu)) = items.into_iter().next() {
        if let Some(MenuItemKind::MenuItem(quit)) = app_submenu.get(MACOS_MENU_QUIT) {
            let _ = quit.set_text(native_ui::text(TextKey::TrayQuit));
        }
    }
}

pub(crate) fn handle_app_menu_event(app: &AppHandle, event: &MenuEvent) {
    if event.id().as_ref() != MACOS_MENU_QUIT {
        return;
    }
    let state = app.state::<AppState>();
    if crate::exit::early_failure(&state) {
        crate::exit::early_exit(app);
    } else if !crate::exit::exit_in_flight(&state) {
        let _ = crate::exit::request_quit(app, 0);
    } else {
        crate::exit::show_failure(app);
    }
}

/// 创建托盘图标。应用启动时调用一次即可。
pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_menu(app, native_ui::current())?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        // 提示文字与窗口标题同一份（开发版带 "Dev" 标记，见 lib.rs 的 app_title）：
        // 两个实例同时跑时，托盘图标是唯一能一眼分清谁是谁的地方
        .tooltip(crate::app_title())
        .menu(&menu)
        // 左键单击留给「唤起窗口」，因此不让它弹菜单；右键照常弹
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_SHOW => show_main_window(app),
            MENU_FLOAT_ISLAND => crate::float_island::spawn_toggle(app),
            MENU_RESET_UI => crate::reset_main_window(app),
            MENU_CHECK_UPDATE => request_update_check(app),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            MENU_COMPATIBILITY => crate::graphics::confirm_compatibility_restart(app),
            MENU_QUIT => request_exit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 只认左键「抬起」：Windows 下按下与抬起各发一次事件，
            // 不过滤会让单击时恢复两次窗口
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    // 即使拿不到默认图标也照样把托盘建起来：宁可是个无图标的占位，
    // 也不能让关窗后的用户失去唯一入口
    builder.build(app)?;
    Ok(())
}

/// 按设置切换系统托盘图标的显示/隐藏（仅 macOS 支持动态隐藏顶部菜单栏图标）。
#[cfg(target_os = "macos")]
pub fn set_visible(app: &AppHandle, visible: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if visible {
            if handle.tray_by_id(TRAY_ID).is_none() {
                if let Err(error) = create(&handle) {
                    eprintln!("[tray] 重新创建托盘图标失败: {error}");
                }
            }
        } else if handle.tray_by_id(TRAY_ID).is_some() {
            let _ = handle.remove_tray_by_id(TRAY_ID);
            if let Ok(mut guard) = FLOAT_ISLAND_MENU_ITEM.lock() {
                *guard = None;
            }
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn set_visible(_app: &AppHandle, _visible: bool) {}

/// 同步 macOS 底部程序坞（Dock）图标显隐：
/// 仅在同时开启「显示顶部菜单栏托盘图标」与「隐藏到托盘时隐藏程序坞图标」，
/// 且主窗口当前不可见时切换为 Accessory 隐藏程序坞图标；其余情况保持 Regular。
#[cfg(target_os = "macos")]
pub fn sync_macos_dock_visibility(app: &AppHandle, main_window_visible: bool) {
    let state = app.state::<AppState>();
    let hide_dock = !main_window_visible
        && state.window.show_tray_icon()
        && state.window.hide_dock_when_minimized();
    let policy = if hide_dock {
        tauri::ActivationPolicy::Accessory
    } else {
        tauri::ActivationPolicy::Regular
    };
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = handle.set_activation_policy(policy);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn sync_macos_dock_visibility(_app: &AppHandle, _main_window_visible: bool) {}

/// 显示并聚焦主窗口。窗口可能处于「隐藏」「最小化」两种状态，
/// 也可能在轻量模式下已被销毁 —— 三种都要能恢复：
/// 前两种按 unminimize → show → set_focus 走一遍；
/// 销毁的由 `ensure_main_window` 按建窗参数重建后再展示。
pub fn show_main_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.window.is_rebuilding() {
        state.window.request_rebuild_show();
        return;
    }
    if state.window.is_webview_circuit_broken() {
        crate::recover_main_window_from_circuit_breaker(app, "用户从托盘唤起以恢复熔断窗口");
        return;
    }
    if let Some(window) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
        let _ = state.window.take_reveal_pending();
        crate::show_and_focus_main_window(app, &window);
        return;
    }
    // 轻量模式下重建窗口时走 `create_main_window(app, true)`，等首屏渲染就绪后再展示，避免闪白窗。
    let _ = crate::ensure_main_window(app);
}

fn request_update_check(app: &AppHandle) {
    app.state::<AppState>().window.request_update_check();
    show_main_window(app);
    let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, "tray:check-update", ());
}

#[tauri::command]
pub fn take_update_check_request(app: AppHandle, window: tauri::WebviewWindow) -> bool {
    window.label() == crate::MAIN_WINDOW_LABEL
        && app.state::<AppState>().window.take_update_check_request()
}

/// 托盘退出只提交意图；后台清理成功后才由统一协调器请求真正退出。
pub fn request_exit(app: &AppHandle) {
    let _ = crate::exit::request_quit(app, 0);
}
