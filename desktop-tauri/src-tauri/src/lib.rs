/**
 * 应用入口 — 组装状态、注册插件与命令、创建主窗口。
 *
 * 前端源码在 desktop-tauri/ui/，通过 tauri.conf.json 的 frontendDist 引入。
 * 界面代码只依赖 window.workbuddyDesktop 这个接口，不感知具体壳，
 * 因此从 Electron 迁到 Tauri 时前端一行未改。职责拆成几块：
 *   server/      进程内 HTTP 服务器（网关本体；原为外部 node 后端进程）
 *                `server/config_migration.rs` 是 1.x 配置目录迁移的唯一实现，
 *                由本文件 setup 第一步调用（必须早于任何配置目录写盘）
 *   backend.rs   服务生命周期（启动/健康检查/退出停机信号）
 *   gateway.rs   管理 API 的 HTTP 客户端（含 API Key 读取与统一解包）
 *   login.rs     登录窗口与轮询
 *   commands.rs  暴露给前端的 invoke 命令（对齐原 preload 的 API 面）
 *   settings.rs  应用设置（关闭到托盘、开机自启）的持久化
 *   tray.rs      系统托盘图标、菜单与窗口唤起
 *
 * 窗口生命周期（关闭到托盘 / 托盘退出 / 单实例）集中在本文件：
 * 这些都是「应用级」行为，散落到各模块反而看不清谁拦了退出。
 *
 * 前端桥接：主窗口在创建时注入 bridge.js，在页面脚本执行前把
 * window.workbuddyDesktop 装好，因此渲染层代码无需感知 Tauri。
 */

mod account_export;
mod assistant_image;
mod backend;
mod bridge;
mod client_update;
mod commands;
mod crash_marker;
mod deep_link;
mod desktop_client;
mod deepseek_login;
mod doubaowork_login;
mod exit;
mod float_island;
#[cfg(target_os = "windows")]
mod float_island_win;
mod gateway;
mod graphics;
mod legacy_install;
mod login;
mod login_profile;
mod script_login;
mod monkeycode_login;
mod native_ui;
mod panel_session;
mod remote;
mod settings;
mod startup;
mod state;
mod tray;
mod update;
mod webview_circuit_breaker;
mod webview_recovery;
mod window_state;

// 网关本体与端口冲突分类已拆到独立 crate（`server/`，桌面与 headless 二进制
// 共用）。在这里以原名引入：crate 内所有 `crate::server::…` /
// `crate::port_conflict::…` 路径与拆分前完全一致，两侧代码零改动。
use agent2api_server::port_conflict;
use agent2api_server::server;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use server::config_migration::MigrationOutcome;
use state::AppState;

/** 主窗口默认尺寸与最小尺寸（与原 Electron 端保持一致） */
const WIN_WIDTH: f64 = 1060.0;
const WIN_HEIGHT: f64 = 800.0;
pub(crate) const WIN_MIN_WIDTH: f64 = 820.0;
pub(crate) const WIN_MIN_HEIGHT: f64 = 600.0;

/// 主窗口标签：托盘唤起、关闭拦截、单实例激活都按它查找
pub const MAIN_WINDOW_LABEL: &str = "main";

/// 应用标题：窗口标题、托盘提示、界面自绘标题栏共用同一份文案。
///
/// debug 构建（`tauri dev`）带 `[Dev]` 前缀 —— 开发版与正式版能同时运行
/// （端口与 identifier 各自独立，见 `gateway::DEV_PORT` 与 `tauri.dev.conf.json`），
/// 而两个实例的窗口与托盘图标长得一模一样，标题不带标记就分不清谁是谁。
/// 前缀放在最前面，任务栏那种宽度受限的地方也能一眼看到。
///
/// 判据取 `debug_assertions`，与下面「开发态不做安装迁移 / 自启刷新」同一个口径。
pub fn app_title() -> &'static str {
    if cfg!(debug_assertions) {
        "[Dev]Agent2API·多提供商本地网关"
    } else {
        "Agent2API · 多提供商本地网关"
    }
}

/// 开机自启时附加的命令行参数。启动时见到它就不显示窗口，
/// 只把托盘留在后台，避免开机弹窗打扰用户。
const AUTOSTART_FLAG: &str = "--autostart";

/// 本次启动是否由开机自启触发
fn launched_by_autostart() -> bool {
    std::env::args().any(|arg| arg == AUTOSTART_FLAG)
}

/// 启动期提示长时间未确认时强制结束的上限（理由见 `startup_notice`）。
const FORCE_EXIT_AFTER: std::time::Duration = std::time::Duration::from_secs(300);

/// 启动期致命错误的用户提示与收尾：显示可读原因 → 结束进程。
///
/// ── 为什么不是 `return Err(...)` ─────────────────────────────
/// 当前 Tauri（2.11）在 `setup` 返回 `Err` 时是 `panic!("Failed to setup app")`，
/// 而本项目 release 是 `panic = "abort"` —— 用户只会看到一个闪退，拿不到
/// 「旧数据在哪、为什么失败、怎么恢复」这些关键信息。这里改为显式路径：
/// 错误原样（含路径与系统错误，不含文件内容）走控制台 + 原生错误对话框，
/// 用户确认后以非零码结束进程，全程不写任何配置文件。
///
/// 对话框的显示方式与看门狗见 [`startup_notice`]，本函数与「另一份实例已在
/// 运行」的提示（`refuse_duplicate_instance`）共用它。
///
/// 两条分支都在任何后端启动前登记专用退出状态，不为了退出再初始化库或插件。
fn report_startup_failure(app: &tauri::AppHandle, error: &str) {
    // 控制台诊断保持原有语言和内容；只有面向用户的原生对话框参与本地化。
    let log_message = format!(
        "Agent2API 启动已中止：{error}\n\n\
         本次未改动、未删除任何旧数据，也未创建新配置目录。\
         排除原因（磁盘空间、文件占用、权限）后重新打开本程序即可自动重试迁移。"
    );
    eprintln!("[Startup] ❌ {log_message}");
    startup_notice(
        app,
        native_ui::text(native_ui::TextKey::StartupFailureTitle),
        native_ui::startup_failure_message(error),
        MessageDialogKind::Error,
    );
}

/// 本程序的另一份实例已在别的登录会话里运行：结束本次启动（issue #737）。
///
/// 开机自启触发的那一份静默退出 —— 用户没有主动打开，没有可提示的对象，
/// 退出码取 0，与单实例插件拦下同会话的重复启动时一致。用户手动打开的弹
/// 一次提示：必须说清「网关已经在跑、只是不在这个会话里」，否则用户看到的
/// 是「点了图标没反应」。
///
/// 调用点只排在配置目录迁移与首次读设置之后（端口取自设置），早于其余
/// 一切初始化：此时没有窗口、托盘和后端。
fn refuse_duplicate_instance(app: &tauri::AppHandle, sibling_pid: u32) {
    if launched_by_autostart() {
        eprintln!("[Startup] 本程序的另一份实例已在运行（PID {sibling_pid}），本次自启不重复启动");
        std::process::exit(0);
    }
    eprintln!("[Startup] 本程序的另一份实例已在运行（PID {sibling_pid}），本次启动已取消");
    startup_notice(
        app,
        native_ui::text(native_ui::TextKey::DuplicateInstanceTitle),
        native_ui::text(native_ui::TextKey::DuplicateInstanceMessage).to_string(),
        MessageDialogKind::Info,
    );
}

/// 启动期的「一次提示 → 退出」：只给后端、窗口与托盘都还不存在的分支用。
///
/// ── 对话框为什么用非阻塞 `show` ─────────────────────────────
/// setup 钩子跑在主线程上，`blocking_show` 的文档明确要求不能在主线程调用
/// （会冻住事件循环）；插件文档给的 setup 用法就是 `show(callback)`。
/// 回调在用户点掉对话框后触发，那里再请求退出 —— 期间事件循环照常运行，
/// 但 setup 已提前返回、窗口与托盘都没建，不会有任何初始化或写盘动作。
///
/// ── 看门狗 ─────────────────────────────────────────────────
/// 对话框万一没能显示（例如主线程任务投递失败），进程会变成「没有窗口、
/// 没有托盘、却仍占着单实例锁」的僵尸：用户再点图标只会把消息发给这个
/// 隐形进程，永远启动不起来。看门狗保证失败路径一定有终点；超时足够长
/// （5 分钟），正常用户读提示的时间远小于它。
fn startup_notice(app: &tauri::AppHandle, title: &str, message: String, kind: MessageDialogKind) {
    exit::mark_startup_failure(app);
    let handle = app.clone();
    app.dialog()
        .message(message)
        .title(title)
        .kind(kind)
        .buttons(MessageDialogButtons::OkCustom(
            native_ui::text(native_ui::TextKey::Ok).to_string(),
        ))
        .show(move |_| exit::early_exit(&handle));

    std::thread::spawn(|| {
        std::thread::sleep(FORCE_EXIT_AFTER);
        eprintln!("[Startup] ⚠️  提示长时间未确认，强制结束本次启动");
        std::process::exit(1);
    });
}

/// 启动时等待前端首屏绘制完成再显窗的兜底超时，防止脚本异常导致窗口一直停在隐藏态。
const REVEAL_FALLBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(3000);

/// 与前端 `ui-kit/styles/theme.css` 的 `--ui-background` 保持一致，避免 WebView 就绪前或缩放重绘露出纯白底色。
pub(crate) fn background_color_for_theme(theme: tauri::Theme) -> tauri::window::Color {
    match theme {
        tauri::Theme::Dark => tauri::window::Color(0, 0, 0, 255),
        tauri::Theme::Light | _ => tauri::window::Color(247, 247, 249, 255),
    }
}

/// 将已存在的主窗口展示并聚焦，同步清理隐身暂停动画标记。
///
/// Windows 上从隐藏态首次呼出且带最大化标记时，短暂禁用 DWM 过渡动画，
/// 避免看到窗口从默认居中尺寸缩放跳变到全屏工作区；显窗后立即排期恢复，
/// 不影响后续用户手动最小化/还原的原生动效。
pub(crate) fn show_and_focus_main_window(app: &AppHandle, window: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    let suppressed_hwnd = {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
        };
        let was_hidden = !window.is_visible().unwrap_or(true);
        let hwnd = was_hidden
            .then(|| window.hwnd().ok().map(|h| h.0 as isize))
            .flatten();
        if let Some(raw) = hwnd {
            let disabled: i32 = 1;
            unsafe {
                let _ = DwmSetWindowAttribute(
                    raw as _,
                    DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                    (&disabled as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
        }
        hwnd
    };

    tray::sync_macos_dock_visibility(app, true);
    let _ = window.unminimize();
    if app.state::<state::AppState>().window.take_pending_maximize() {
        let _ = window.maximize();
    }
    let _ = window.show();
    let _ = window.set_focus();
    sync_window_visibility(app, false);

    #[cfg(target_os = "windows")]
    if let Some(raw) = suppressed_hwnd {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
        };
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            let lookup = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                let Some(current) = lookup.get_webview_window(MAIN_WINDOW_LABEL) else {
                    return;
                };
                if current.hwnd().ok().map(|h| h.0 as isize) == Some(raw) {
                    let enabled: i32 = 0;
                    unsafe {
                        let _ = DwmSetWindowAttribute(
                            raw as _,
                            DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                            (&enabled as *const i32).cast(),
                            std::mem::size_of::<i32>() as u32,
                        );
                    }
                }
            });
        });
    }
}

/// 展示已创建的隐藏主窗口（供前端首屏就绪命令与超时兜底共用）。
pub(crate) fn reveal_existing_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    show_and_focus_main_window(app, &window);
}

/// 创建主窗口 —— 启动建一次；轻量模式下窗口被销毁后，托盘按需重建也走这里。
///
/// 建窗参数（标题 / 装饰与标题栏策略 / 尺寸 / 默认最大化 / 桥注入 /
/// WebView2 后台保活参数）**只在这一处声明**：重建的窗口是用户「重新打开」
/// 的界面，任何参数漂移都会表现为「托盘叫回来的窗口和原来长得不一样」，
/// 所以启动与重建必须共用同一份。
///
/// 为避免先闪出未最大化且未着色的默认尺寸小窗再跳到最大化，建窗一律以
/// `visible(false)` 起步；`show_on_ready` 为 `true` 时等待前端首屏绘制完成后
/// 再展示（并带兜底超时），为 `false`（开机自启）则维持后台隐藏。
fn create_main_window(app: &AppHandle, show_on_ready: bool) -> tauri::Result<tauri::WebviewWindow> {
    // ── 窗口装饰：两个平台各走一条，差别只在这一处 ────────────────
    // 共同点是**都保留 32px 自绘标题条**（titlebar.js 动态创建，与界面同一套
    // 配色），平台差异只在「这三键谁来画、标题栏归谁管」：
    //
    //   · Windows / Linux —— `decorations(false)` 去掉系统标题栏，三键由界面
    //     自绘（右上角矩形键，Windows 11 惯例）。
    //   · macOS —— 保留系统装饰，但标题栏设为透明叠加（`TitleBarStyle: Overlay`
    //     + `hidden_title`）：红/黄/绿三颗圆点由 AppKit 画在左上角、盖在网页
    //     内容之上（Overlay 会一并打开 fullSizeContentView），我们那条 32px
    //     标题条就是它的背景板，界面只让出红绿灯占的那段左内边距
    //     （见 ui/css/layout.css 的 .titlebar.is-macos）。
    //
    // 为什么 macOS 不用 decorations(false) 自己画三键：自绘的圆点只能是**样子**，
    // 换不来系统那套行为 —— 长按绿灯进分屏、全屏 Space、窗口圆角与投影、
    // 失焦自动变灰、按住 Option 的绿灯缩放、以及「双击标题栏」跟随系统偏好
    // （系统偏好里那一项能设成最小化 / 缩放 / 什么都不做，自绘接不住）。
    // 代价是 macOS 的建窗参数与 Windows 不再逐字相同（这一处分支的由来）。
    //
    // 两个平台共同的脚本侧依赖：
    //   · 拖动 / 双击最大化：前端给标题栏元素声明 `data-tauri-drag-region`
    //     属性 —— Tauri 的 core 脚本监听 mousedown，目标元素带该属性
    //     才拖动（子元素不带不拖），双击（连击）切最大化。Overlay 下这条
    //     是**必须**的：系统标题栏在透明叠加态不接管拖动。
    //     已知限制：Overlay 下窗口未聚焦时拖不动标题栏（tauri#4316）——
    //     第一次按下只把窗口激活，要再拖一次。Tauri 侧的行为，绕不开。
    //   · 边缘拖拽缩放：`resizable(true)`（默认即开）。
    //   · 关闭：Windows 侧界面的 ✕ 走 window_close 命令 → CloseRequested，
    //     与系统关闭按钮同一条事件路径，托盘拦截逻辑不变；macOS 用系统红点，
    //     走的就是系统那条路（同样是 CloseRequested）。
    // ── WebView2 后台保活参数（Windows 专属）──────────────────────
    // 窗口隐藏或最小化时，Chromium 默认会对后台窗口启用定时器节流
    // （Timer Throttling）与挂起，导致后台验证码铸造循环（ui/zcode-captcha-pool.js）
    // 的 setTimeout 被严重降频甚至冻结。解除这三项节流限制以维持后台令牌正常补充
    // （轻量模式下窗口整个销毁，该循环随之停止 —— 取舍见 AppSettings::lightweight_mode）。
    //
    // 开头的 `--disable-features=…` **不能省**：wry 对 additional_browser_args 是
    // **替换**语义（`unwrap_or_else`，见 wry 的 webview2/mod.rs），设了它就看不到
    // wry 的默认值 —— 而默认值里正有关掉 WebView2「⋯」溢出菜单与 SmartScreen 检查
    // 的那三项（Tauri 在 additional_browser_args 的文档警告里说明了这一点）。
    // 后面三项才是本 PR 新增的保活开关，与前缀互不冲突，可以并在一串里。
    #[cfg(target_os = "windows")]
    let browser_args = graphics::windows_browser_args(true);
    #[cfg(target_os = "windows")]
    let builder = WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App(remote::page().into()))
        .decorations(false)
        // WebView2 的原生拖拽与网页拖拽互斥，主窗口的文件上传使用网页拖拽。
        .disable_drag_drop_handler()
        .additional_browser_args(&browser_args);

    // macOS：`decorations(true)` 不能省 —— tao 建窗时若 decorations 为 false
    // 会直接走 Borderless 分支并**忽略** title_bar_style（见 tao 的
    // platform_impl/macos/window.rs），Overlay 就白设了，红绿灯也不会出现。
    // `hidden_title` 只隐藏系统画的标题文字（不影响窗口标题本身，它仍供系统
    // 的窗口菜单 / 任务切换使用），不隐藏三键。
    #[cfg(target_os = "macos")]
    let builder = WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App(remote::page().into()))
        .decorations(true)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        // 圆点位置：x 是首颗圆点到窗口左边缘的距离（系统标准就是 20），
        // y 是 tao 的 inset 语义 —— `inset_traffic_lights` 按
        // `title_bar_frame_height = close_rect.size.height + y` 设定标题栏容器高度
        // 并让三颗圆点在其中垂直居中。macOS `NSWindowButton::CloseButton` 的
        // frame 高度为 16pt（视觉圆点 12pt，frame 含上下留白共 16pt），
        // 因此 y = 16.0 时容器高 `16 + 16 = 32pt`，红绿灯垂直中心落在 16pt，
        // 与前端 32px 标题条文字精确垂直居中对齐。
        // 注意这里定的是**逻辑点**，不随界面缩放（设置里的 80%–130%）变化 ——
        // 缩放会改变那条 32px 标题条的逻辑高度，此时圆点不再严格居中（最多
        // 偏 5pt 上下），可接受；系统没给运行时改这个位置的接口。
        .traffic_light_position(tauri::LogicalPosition::new(20.0, 16.0));

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let builder = WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App(remote::page().into()))
        .decorations(false);

    let placement = window_state::plan_for_app(app);
    let preferred_theme = app.state::<state::AppState>().window.preferred_theme();
    let mut builder = builder
        .title(app_title())
        .min_inner_size(WIN_MIN_WIDTH, WIN_MIN_HEIGHT)
        .visible(false)
        .initialization_script(bridge::bridge_js(&app.package_info().version.to_string()));
    builder = match placement {
        window_state::WindowPlacementPlan::DefaultCentered { maximized } => builder
            .inner_size(WIN_WIDTH, WIN_HEIGHT)
            .center()
            .maximized(maximized),
        window_state::WindowPlacementPlan::FallbackCentered {
            logical_width,
            logical_height,
            maximized,
        } => builder
            .inner_size(logical_width, logical_height)
            .center()
            .maximized(maximized),
        window_state::WindowPlacementPlan::ExactPhysical {
            logical_width,
            logical_height,
            ..
        } => builder.inner_size(logical_width, logical_height),
    };
    if let Some(theme) = preferred_theme {
        builder = builder
            .theme(Some(theme))
            .background_color(background_color_for_theme(theme));
    }
    let window = builder.build()?;
    window_state::apply_after_build(app, &window, placement);
    if preferred_theme.is_none() {
        let resolved = window.theme().unwrap_or(tauri::Theme::Light);
        let _ = window.set_background_color(Some(background_color_for_theme(resolved)));
    }
    let state = app.state::<state::AppState>();
    let window_generation = state.window.next_window_generation();
    state.window.clear_webview_update_pending();
    state.window.set_webview_browser_pid(0);
    webview_recovery::attach(app, &window, window_generation);
    state.window.set_hidden(true);
    let generation = state.window.prepare_reveal(show_on_ready);
    if show_on_ready {
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(REVEAL_FALLBACK_TIMEOUT).await;
            if app_handle
                .state::<state::AppState>()
                .window
                .take_reveal_if_generation(generation)
            {
                reveal_existing_main_window(&app_handle);
            }
        });
    }
    Ok(window)
}

/// 同步并向主窗口去重派发「窗口已最小化或隐藏」状态，供页面暂停耗 GPU 的循环动画。
pub(crate) fn sync_window_visibility(app: &AppHandle, hidden: bool) {
    let previous = app.state::<state::AppState>().window.set_hidden(hidden);
    if previous != hidden {
        let _ = app.emit_to(MAIN_WINDOW_LABEL, "wb:window-visibility", hidden);
    }
}

/// 确保主窗口存在并返回它：没有（轻量模式销毁后 / 尚未创建）就按建窗参数重建。
///
/// 托盘唤起与单实例激活共用这条路径 —— 两者都只负责「把界面叫回来」，
/// 都不该假定窗口一定还在。若首次即时重建因旧 WebView2 进程尚未释放目录锁而失败，
/// 则记录日志并交由带等待与退避重试的 `rebuild_main_window` 兜底，绝不 panic。
pub fn ensure_main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        return Some(window);
    }
    match create_main_window(app, true) {
        Ok(window) => {
            if app
                .state::<AppState>()
                .window
                .set_webview_circuit_broken(false)
            {
                tray::sync_tooltip(app);
            }
            Some(window)
        }
        Err(error) => {
            server::logging::log(
                "[WebView]",
                &format!("⚠️ 重建主窗口首次尝试失败（{error}），将在等待旧渲染进程退出后重试"),
            );
            rebuild_main_window(
                app,
                RebuildOptions {
                    show_on_ready: true,
                    reason: "主窗口创建失败后重试",
                    wait_browser_exit: true,
                    notify_on_failure: true,
                    clear_gpu_cache: false,
                    reset_recovery_state: false,
                },
            );
            None
        }
    }
}

/// 主窗口重建配置。
pub(crate) struct RebuildOptions<'a> {
    pub show_on_ready: bool,
    pub reason: &'a str,
    pub wait_browser_exit: bool,
    pub notify_on_failure: bool,
    pub clear_gpu_cache: bool,
    pub reset_recovery_state: bool,
}

/// 托盘手动触发「重置界面」：清理 GPU 着色器缓存并在不中断本地网关的前提下销毁并重建主窗口。
pub fn reset_main_window(app: &AppHandle) {
    rebuild_main_window(
        app,
        RebuildOptions {
            show_on_ready: true,
            reason: "用户从托盘触发重置界面",
            wait_browser_exit: true,
            notify_on_failure: true,
            clear_gpu_cache: true,
            reset_recovery_state: true,
        },
    );
}

/// 从 WebView2 熔断态恢复主窗口：清理图形缓存、重置熔断计数并重建可见窗口（不中断网关）。
pub(crate) fn recover_main_window_from_circuit_breaker(app: &AppHandle, reason: &str) {
    rebuild_main_window(
        app,
        RebuildOptions {
            show_on_ready: true,
            reason,
            wait_browser_exit: true,
            notify_on_failure: true,
            clear_gpu_cache: true,
            reset_recovery_state: true,
        },
    );
}

/// 销毁当前主窗口并按需等待旧 WebView2 浏览器进程彻底退出，释放 `EBWebView` 目录锁。
pub(crate) async fn destroy_main_window_and_wait_exit(app: &AppHandle, wait_browser_exit: bool) {
    let old_pid = app.state::<AppState>().window.webview_browser_pid();

    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        window_state::capture_and_flush(app);
        let state = app.state::<AppState>();
        let destroyed_notify = state.window.main_destroyed_notifier();
        let _ = state.window.take_reveal_pending();

        if let Err(error) = window.destroy() {
            server::logging::log(
                "[WebView]",
                &format!("⚠️ 销毁旧主窗口返回错误（仍继续等待回收）: {error}"),
            );
        }

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.get_webview_window(MAIN_WINDOW_LABEL).is_some()
            && tokio::time::Instant::now() < deadline
        {
            let notified = destroyed_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if app.get_webview_window(MAIN_WINDOW_LABEL).is_none() {
                break;
            }
            tokio::select! {
                _ = &mut notified => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
            }
        }
    }

    if wait_browser_exit && old_pid != 0 {
        webview_recovery::wait_browser_process_exit(
            app,
            old_pid,
            std::time::Duration::from_millis(2500),
        )
        .await;
    }
}

/// 在不停止进程内网关的前提下安全销毁并重建主窗口。
///
/// 关键约束：
///   1. 串行化：通过 `WindowState::begin_rebuild` 防并发重入；重建期间若用户点击托盘，
///      会升级 `rebuild_show_on_ready`，完成后自动展示窗口；
///   2. 防误退出：重建全程保持 `is_rebuilding() == true`，即使关闭了「关闭到托盘」，
///      销毁唯一窗口触发的 `ExitRequested` 也会被 `exit::on_exit_requested` 拦住；
///   3. 等待旧 WebView2 进程退出：Windows 下 `controller.Close()` 后 `msedgewebview2.exe`
///      异步退出，重建前等待旧 Browser PID 退出并对 `create_main_window` 做退避重试，
///      避免 Evergreen 更新或快速重置时撞上 `EBWebView` 目录锁。
pub(crate) fn rebuild_main_window(app: &AppHandle, options: RebuildOptions<'_>) {
    let state = app.state::<AppState>();
    if exit::requested(&state) {
        return;
    }
    if !state.window.begin_rebuild(options.show_on_ready) {
        return;
    }

    let app_handle = app.clone();
    let reason = options.reason.to_string();
    let wait_browser_exit = options.wait_browser_exit;
    let notify_on_failure = options.notify_on_failure;
    let clear_gpu_cache = options.clear_gpu_cache;
    let reset_recovery_state = options.reset_recovery_state;
    desktop_runtime().spawn(async move {
        struct RebuildGuard {
            app: AppHandle,
        }
        impl Drop for RebuildGuard {
            fn drop(&mut self) {
                self.app.state::<AppState>().window.finish_rebuild();
            }
        }
        let _guard = RebuildGuard {
            app: app_handle.clone(),
        };

        server::logging::log("[WebView]", &format!("正在重建主窗口（{reason}）"));
        destroy_main_window_and_wait_exit(&app_handle, wait_browser_exit).await;

        if exit::requested(&app_handle.state::<AppState>()) {
            return;
        }

        if clear_gpu_cache {
            webview_circuit_breaker::clear_webview2_gpu_caches(&app_handle);
        }

        const RETRY_DELAYS_MS: [u64; 3] = [0, 300, 700];
        let mut last_error: Option<String> = None;
        for (attempt, delay_ms) in RETRY_DELAYS_MS.iter().enumerate() {
            if *delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(*delay_ms)).await;
            }
            if exit::requested(&app_handle.state::<AppState>()) {
                return;
            }
            if let Some(existing) = app_handle.get_webview_window(MAIN_WINDOW_LABEL) {
                if app_handle
                    .state::<AppState>()
                    .window
                    .set_webview_circuit_broken(false)
                {
                    tray::sync_tooltip(&app_handle);
                }
                if reset_recovery_state {
                    webview_recovery::reset_tracker();
                }
                if app_handle.state::<AppState>().window.rebuild_show_on_ready() {
                    show_and_focus_main_window(&app_handle, &existing);
                }
                return;
            }

            let should_show = app_handle.state::<AppState>().window.rebuild_show_on_ready();
            let app_create = app_handle.clone();
            let result = tokio::task::spawn_blocking(move || {
                create_main_window(&app_create, should_show)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
            .await;

            match result {
                Ok(Ok(())) => {
                    if app_handle
                        .state::<AppState>()
                        .window
                        .set_webview_circuit_broken(false)
                    {
                        tray::sync_tooltip(&app_handle);
                    }
                    if reset_recovery_state {
                        webview_recovery::reset_tracker();
                    }
                    server::logging::log("[WebView]", "主窗口已重建完成");
                    return;
                }
                Ok(Err(error)) => {
                    server::logging::log(
                        "[WebView]",
                        &format!(
                            "⚠️ 第 {} 次重建主窗口失败: {error}",
                            attempt + 1
                        ),
                    );
                    last_error = Some(error);
                }
                Err(error) => {
                    let message = format!("建窗任务异常中断: {error}");
                    server::logging::log("[WebView]", &format!("❌ {message}"));
                    last_error = Some(message);
                }
            }
        }

        let detail = last_error.unwrap_or_else(|| "未知错误".to_string());
        server::logging::log("[WebView]", &format!("❌ 重建主窗口失败: {detail}"));
        if notify_on_failure && !exit::requested(&app_handle.state::<AppState>()) {
            let app_dialog = app_handle.clone();
            let message = native_ui::window_rebuild_failed_message(&detail);
            let _ = app_handle.run_on_main_thread(move || {
                app_dialog
                    .dialog()
                    .message(message)
                    .title(native_ui::text(native_ui::TextKey::WindowRebuildFailedTitle))
                    .kind(MessageDialogKind::Error)
                    .buttons(MessageDialogButtons::OkCustom(
                        native_ui::text(native_ui::TextKey::Ok).to_string(),
                    ))
                    .show(|_| {});
            });
        }
    });
}

/// 桌面端共享的 Tokio 运行时（16 MiB 线程栈），避免沿用 Tauri 默认的 2 MiB 栈导致 Wasm 插件加载与长上下文大流式请求溢出。
static DESKTOP_RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> =
    std::sync::OnceLock::new();

pub(crate) fn desktop_runtime() -> &'static tokio::runtime::Runtime {
    // Tauri 要求传入的异步运行时底层对象在进程存活期间不得被销毁。
    DESKTOP_RUNTIME.get_or_init(|| {
        let runtime =
            agent2api_server::build_runtime().expect("创建桌面端 Tokio 运行时失败");
        tauri::async_runtime::set(runtime.handle().clone());
        runtime
    })
}

fn install_desktop_runtime() {
    let _ = desktop_runtime();
}

pub fn run() {
    // 崩溃现场（issue #463）：`panic = "abort"` 下进程会无声秒退，
    // 这条钩子让 panic 位置先落进日志再 abort。必须早于任何可能 panic 的初始化。
    server::crash_report::install();
    if std::env::args_os().nth(1).is_some_and(|arg| {
        arg == server::core::plugin_host::ANTIGRAVITY_MCP_BRIDGE_ARG
    }) {
        let code = server::core::plugin_host::run_antigravity_mcp_bridge();
        std::process::exit(if code == std::process::ExitCode::SUCCESS { 0 } else { 1 });
    }
    if std::env::args_os().nth(1).is_some_and(|arg| {
        arg == server::core::plugin_host::ANTIGRAVITY_TOOL_GATE_ARG
    }) {
        let code = server::core::plugin_host::run_antigravity_tool_gate();
        std::process::exit(if code == std::process::ExitCode::SUCCESS { 0 } else { 1 });
    }
    // 必须早于任何窗口、托盘、迁移或原生错误提示；之后只由 set_ui_locale 覆盖。
    native_ui::initialize_from_system();
    if let Some(code) = server::core::providers::subscriptions::dispatch_helper() {
        std::process::exit(i32::from(code));
    }
    graphics::initialize();
    install_desktop_runtime();
    let mut builder = tauri::Builder::default();

    // 单实例必须第一个注册：插件按注册顺序执行，晚于其它插件时，
    // 第二个实例可能已经建好窗口/托盘才被判定为重复启动
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // 启动期已被拒绝（目录迁移失败 / 另一登录会话已有实例）：当前进程没有后端
            // 与托盘，只在等用户确认原生提示后退出，不能再唤出空主窗口。
            if exit::early_failure(&app.state::<AppState>()) {
                return;
            }
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            if _args.iter().any(|arg| arg == graphics::COMPATIBILITY_FLAG) {
                graphics::confirm_compatibility_restart(app);
                return;
            }
            // 兜底消费命令行里的 agent2api:// 深链接（与 deep-link 插件同走去重队列，不会重复弹窗）
            if deep_link::ingest_urls(app, &_args, true) {
                return;
            }
            // 第二个实例已被插件结束进程，这里只负责把已有窗口叫到前台
            tray::show_main_window(app);
        }));
    }

    builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            // 自启动登记带 --autostart，启动时据此判断要不要静默（不显示窗口）。
            // MacosLauncher 是占位参数，本目标只关心 Windows。
            tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![AUTOSTART_FLAG])),
        )
        .manage(AppState::new())
        .invoke_handler(remote::guard(tauri::generate_handler![
            remote::server_action,
            remote::stream::remote_stream_open,
            remote::stream::remote_stream_read,
            remote::stream::remote_stream_close,
            commands::api_request,
            commands::api_request_text,
            commands::sync_branding_title,
            commands::backend_status,
            commands::wait_for_backend,
            commands::port_occupant,
            commands::end_port_occupant,
            commands::restart_app,
            commands::check_port,
            commands::change_port,
            commands::panel_admin_status,
            commands::panel_register,
            commands::panel_session_status,
            commands::panel_session_store,
            commands::panel_session_clear,
            commands::change_lan_access,
            // 界面直连网关时的凭证头（AI 助手页不经桥发请求，见 commands.rs）
            commands::direct_credentials,
            commands::local_ip,
            commands::start_login,
            login::managed_window::open_managed_login,
            commands::start_autoclaw_oauth_login,
            commands::login_kuku_sms_send,
            commands::login_kuku_sms_verify,
            commands::login_state,
            commands::cancel_login,
            commands::export_logs,
            commands::pick_folder,
            commands::pick_agent_config_file,
            desktop_client::pick_desktop_client,
            desktop_client::pick_bun_executable,
            desktop_client::read_local_desktop_credentials,
            commands::get_app_settings,
            graphics::get_graphics_settings,
            graphics::save_graphics_settings,
            commands::save_app_settings,
            commands::export_accounts,
            account_export::export_account_files,
            assistant_image::save_assistant_image,
            assistant_image::save_tool_image,
            assistant_image::save_model_test_image,
            commands::save_base64_file,
            commands::import_accounts,
            commands::export_database,
            commands::import_database,
            commands::cloud_sync_upload,
            commands::cloud_sync_download,
            commands::cloud_sync_import_key,
            commands::check_update,
            tray::take_update_check_request,
            deep_link::take_deep_link_imports,
            commands::system_info,
            commands::download_update,
            commands::update_progress,
            commands::cancel_update,
            commands::run_installer,
            commands::update_install_preflight,
            commands::open_update_download_dir,
            float_island::float_island_show,
            float_island::float_island_hide,
            float_island::float_island_toggle,
            float_island::float_island_is_visible,
            float_island::float_island_set_bounds,
            float_island::float_island_set_hitbox,
            float_island::float_island_open_main,
            float_island::float_island_open_web,
            client_update::client_update_status,
            client_update::client_update_check,
            client_update::client_update_get_channels,
            client_update::client_update_set_channels,
            client_update::client_update_get_schedule,
            client_update::client_update_set_schedule,
            client_update::client_update_get_proxy,
            client_update::client_update_set_proxy,
            client_update::client_update_download,
            client_update::client_update_progress,
            client_update::client_update_cancel,
            client_update::client_run_installer,
            commands::set_window_theme,
            commands::set_zoom,
            native_ui::set_ui_locale,
            commands::open_release_page,
            // 自定义标题栏的窗口三键（窗口已 decorations(false)，见建窗处）
            commands::window_ready,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_close,
            commands::window_is_maximized,
            commands::window_is_hidden,
        ]))
        .on_menu_event(|app, event| {
            tray::handle_app_menu_event(app, &event);
        })
        .setup(|app| {
            let handle = app.handle().clone();
            server::core::update::set_desktop_shell(true);
            remote::set_client_version(handle.package_info().version.to_string());
            panel_session::initialize(&handle);

            // ── 第一步：一次性配置目录迁移（`~/.workbuddy-proxy` → `~/.agent2api`）──
            // 必须是**全进程最早**的一处配置目录访问：晚于任何写盘（桌面设置、
            // config.json、日志库、账号库）时，一旦迁移失败，后续写盘就会把新目录
            // 建出来，`target.exists()` 从此为真，迁移再也无法重试，用户看到的是
            // 「账号/配置全没了」。放在这里，失败时下面所有会写盘的初始化都不执行。
            //
            // 这时日志库还没装，所以迁移日志只能走控制台（`eprintln!`，见 logging）。
            match server::config_migration::migrate_config_dir() {
                Ok(MigrationOutcome::Migrated { from, to }) => {
                    eprintln!(
                        "[Config] 📦 配置目录已迁移: {} → {}（旧目录保留，可回退）",
                        from.display(),
                        to.display()
                    );
                }
                Ok(MigrationOutcome::NothingToDo) => {}
                // 用户用环境变量显式指定了配置目录：迁移不适用，也不该提示打扰
                Ok(MigrationOutcome::SkippedEnvOverride) => {}
                Err(error) => {
                    // 迁移失败不能继续：以空配置启动会让新目录被后续写盘建出来，
                    // 迁移从此不会重试，且用户看到的是「数据消失」。
                    // 这里显示可读错误（原生对话框）后结束本次启动 ——
                    // 旧目录原样保留，新目录未被创建，下次启动自动重试。
                    report_startup_failure(&handle, &error);
                    return Ok(());
                }
            }

            // 配置目录迁移完成后立刻打开本地轮转日志（`{config_dir}/logs/server.log`，8MB 轮转），
            // 确保桌面端在无控制台环境下也能留下完整的启动、运行与崩溃现场（issue #463）。
            server::logging::init_file_sink();

            // 设置先读一次并缓存：窗口事件回调是同步的，需要立即拿到
            // close_to_tray 才能决定关窗是隐藏还是退出；lightweight 同理 ——
            // 它决定关窗是「销毁窗口」还是「隐藏」。#188：早先只缓存了前者，
            // 轻量模式要等设置页读过/存过一次（get_app_settings / save_app_settings）
            // 才写进缓存，于是「开机自启 → 直接关窗」这条路径上缓存恒为默认 false，
            // 关窗走了隐藏、轻量模式形同没开。
            let switching_server = match remote::initialize() {
                Ok(switching) => switching,
                Err(error) => {
                    startup_notice(&handle, native_ui::text(native_ui::TextKey::StartupFailureTitle), error, MessageDialogKind::Error);
                    return Ok(());
                }
            };
            let app_settings = settings::load();
            {
                let state = app.state::<AppState>();
                state.window.set_close_to_tray(app_settings.close_to_tray);
                state.window.set_lightweight(app_settings.lightweight_mode);
                state.window.set_show_tray_icon(app_settings.show_tray_icon);
                state.window.set_hide_dock_when_minimized(app_settings.hide_dock_when_minimized);
            }

            // ── 另一份实例已在别的登录会话里运行（issue #737）──────────
            // 单实例互斥体属于登录会话内的命名空间：同一用户注销后重新登录
            // （或被远程桌面工具注销后重连）时，开机自启会在新会话里再拉起一份，
            // 插件拦不住。必须赶在其余一切初始化之前拦下 —— 两份实例会同时
            // 打开同一份数据库与插件注册表，而「清理旧版网关」的旧判定认不出
            // 它是自己人，会把正在服务的那一份强制结束（见 backend::instance）。
            // 端口取自设置，所以只能排在配置目录迁移与首次读设置之后。
            if let Some(sibling_pid) = (!remote::remote()).then(backend::duplicate_instance).flatten() {
                refuse_duplicate_instance(&handle, sibling_pid);
                return Ok(());
            }

            // 登记本次桌面端运行标记；若上次标记未清理，说明上次疑似异常退出（issue #463）。
            let previous_unclean_exit =
                crash_marker::begin_session(&handle.package_info().version.to_string());

            // ── 旧「当前用户」级安装的清理 + 自启登记刷新（1.x → perMachine 迁移）──
            // 安装器改成 perMachine 后以管理员身份运行，此时 `%LOCALAPPDATA%` 与
            // HKCU 指向管理员账户，读不到也删不掉发起安装的用户的旧安装 ——
            // 只有这里（普通用户上下文的启动期）能覆盖到它。
            //
            // 旧版还把自启登记写成 `%LOCALAPPDATA%\<旧产品名>`、值名用旧产品名；
            // 新版装在 Program Files、值名换成 productName，两条互不覆盖，旧的那条
            // 指向已被删除的路径，用户不开设置页就永远不会被修正，自启静默失效。
            //
            // ── 为什么两件事放在同一个后台任务里顺序执行 ──────────────
            // 两件事都要读/写 HKCU 的 Run 键（清理判「旧登记是否已失效」、刷新写
            // 新登记），顺序执行让刷新看到的是清理之后的状态，也避免两个线程交错
            // 操作同一处注册表。
            //
            // 放后台：旧目录可能含 88MB 的 node.exe，`remove_dir_all` 叠加杀软扫描
            // 会明显拖慢启动，而这两件事与后续初始化没有任何依赖关系。
            // 失败只记日志、下次启动重试，绝不阻断启动（见 legacy_install 模块头）。
            let autostart_wanted = app_settings.autostart;
            let cleanup_handle = handle.clone();
            tauri::async_runtime::spawn_blocking(move || {
                // ── 开发态（debug 构建）不做安装迁移 ────────────────────────
                // 这两个动作都会改真实系统状态：清理会删掉本机已安装的正式版
                // （安装目录 + 快捷方式 + 卸载项），自启刷新会把开机自启登记指向
                // `target\debug` 下的调试副本。而 `tauri dev` 是日常动作 ——
                // 跑一次就把用户装的正式版删了，代价远大于收益（实际发生过：
                // 开发态启动后，开始菜单/桌面快捷方式全部失效）。
                // release 打包（唯一的发布形态）行为完全不变；要验证清理逻辑
                // 本身，用 `tauri build` 出的安装包跑。
                if cfg!(debug_assertions) {
                    return;
                }
                legacy_install::cleanup_legacy_user_install();
                if !autostart_wanted {
                    return;
                }
                let name = cleanup_handle.package_info().name.clone();
                // 幂等：登记已指向当前 exe 时不做任何写入；用户在任务管理器
                // 「启动」页里停用过的也不重建（判定见 legacy_install）
                if !legacy_install::autostart_needs_refresh(&name) {
                    return;
                }
                match cleanup_handle.autolaunch().enable() {
                    Ok(()) => {
                        eprintln!("[Cleanup] 已按当前安装路径重新登记开机自启（升级迁移）: {name}")
                    }
                    Err(error) => {
                        eprintln!("[Cleanup] 重新登记开机自启失败（下次启动再试）: {error}")
                    }
                }
            });

            // macOS 上将默认应用菜单中的 Cmd+Q 接入协调退出，既优雅停机也避免残留运行标记（issue #893）。
            if cfg!(target_os = "macos") {
                if let Err(error) = tray::install_macos_app_menu(&handle) {
                    eprintln!("[menu] 初始化 macOS 应用菜单失败: {error}");
                }
            }

            // 托盘先建好再建窗口：开机自启不显示窗口，托盘是唯一入口（macOS 关闭托盘图标时跳过）
            if !cfg!(target_os = "macos") || app_settings.show_tray_icon {
                if let Err(error) = tray::create(&handle) {
                    eprintln!("[tray] 创建托盘图标失败: {error}");
                }
            }

            // 主窗口先建好并加载界面，后端在后台异步拉起，
            // 界面不会因为等待 node 启动而白屏。
            // 开机自启时不显示窗口（visible(false) 比先显示再隐藏更干净，
            // 不会在任务栏闪一下）。
            //
            // ── 开机自启 + 轻量模式：窗口整个不建 ──────────────────────
            // 只 hide 不 destroy 的话，WebView2 那 6 个进程照样常驻（约
            // 200MB）—— 轻量模式的意义要等用户「打开窗口再关一次」才兑现，
            // 而自启路径永远走不到那一步（它不经过关窗）。这里直接跳过建窗，
            // 只留托盘与后端；用户点托盘（或双击图标触发单实例激活）时由
            // `ensure_main_window` 按同一份参数重建 —— 与轻量模式下「销毁
            // 再唤起」走的是同一条路径，因此窗口长得完全一样。
            //
            // 代价与轻量模式本身一致：跑在 WebView 里的 ZCode 验证码令牌池
            // 在用户打开窗口前不补货，该通道请求会以 503 落进请求日志（见
            // `AppSettings::lightweight_mode` 的说明）。关掉轻量模式或非自启
            // 启动都照旧建窗，不走这条。
            //
            // 建窗参数（无装饰标题栏、WebView2 保活、桥注入等）只在
            // create_main_window 一处声明：轻量模式下托盘重建也走它，
            // 两边必须长得一模一样。
            // ── 外部网页深链接（agent2api://）接收与冷启动检测 ──────────
            // 先挂运行期监听、再读冷启动初始 URL，确保在任何窗口创建之前就接住
            // macOS Apple Event 与 Windows/Linux 命令行传入的导入链接。
            // Windows 正式版由 NSIS 安装器写入 HKLM，macOS 由 Info.plist 声明；
            // Linux 免安装（如 AppImage）在非开发态按需向当前用户目录补登记一次。
            {
                let dl_handle = handle.clone();
                app.deep_link().on_open_url(move |event| {
                    let urls: Vec<String> = event.urls().into_iter().map(|u| u.to_string()).collect();
                    deep_link::ingest_urls(&dl_handle, &urls, true);
                });
                if let Ok(Some(initial_urls)) = app.deep_link().get_current() {
                    let urls: Vec<String> = initial_urls.into_iter().map(|u| u.to_string()).collect();
                    deep_link::ingest_urls(&handle, &urls, false);
                }
                let cli_urls = deep_link::collect_cli_deep_links();
                if !cli_urls.is_empty() {
                    deep_link::ingest_urls(&handle, &cli_urls, false);
                }
                #[cfg(all(target_os = "linux", not(debug_assertions)))]
                {
                    if let Err(error) = app.deep_link().register_all() {
                        eprintln!("[DeepLink] Linux 运行期登记协议失败（若已通过 deb 安装可忽略）: {error}");
                    }
                }
            }

            let launched_by_deep_link = app.state::<AppState>().deep_links.has_pending();
            let autostarted = launched_by_autostart() && !switching_server && !launched_by_deep_link;
            let launch_island_only = app_settings.float_island_enabled
                && app_settings.float_island_launch_only
                && !switching_server
                && !launched_by_deep_link;
            let effective_lightweight = app_settings.lightweight_mode
                && (!cfg!(target_os = "macos") || app_settings.show_tray_icon);
            let show_main_on_launch = !autostarted && !launch_island_only;
            if !(autostarted && effective_lightweight) {
                create_main_window(&handle, show_main_on_launch)?;
            }
            tray::sync_macos_dock_visibility(&handle, show_main_on_launch);
            if app_settings.float_island_enabled {
                float_island::spawn_show(&handle);
            }

            let unclean_exit_log = previous_unclean_exit.map(|unclean| {
                let log_path = server::logging::log_file_path_public();
                let log_path_display = log_path.display().to_string();
                if !autostarted {
                    let message = native_ui::text(native_ui::TextKey::UncleanExitMessage)
                        .replace("{path}", &log_path_display);
                    handle
                        .dialog()
                        .message(message)
                        .title(native_ui::text(native_ui::TextKey::UncleanExitTitle))
                        .kind(MessageDialogKind::Warning)
                        .buttons(MessageDialogButtons::OkCustom(
                            native_ui::text(native_ui::TextKey::Ok).to_string(),
                        ))
                        .show(|_| {});
                }
                format!(
                    "⚠️ 检测到上次桌面端疑似异常退出（{}），本次已重新启动；完整运行日志位于：{}",
                    unclean.summary(),
                    log_path_display
                )
            });

            if remote::remote() {
                if let Some(message) = unclean_exit_log {
                    server::logging::log_with_level("[Crash]", &message, "warn");
                }
                startup::stop(); // 纯客户端不初始化本机数据库、插件、定时任务或监听端口。
                remote::client_collectors_sync::spawn_background_loop();
                client_update::spawn_background_loop(handle.clone());
                return Ok(());
            }

            // 后端负责维护任务的持久化排期，桌面壳不额外触发刷新。
            // 显式投递到配置了大栈的 desktop_runtime，避免极端情况下落到 Tauri 默认小栈上。
            desktop_runtime().spawn(async move {
                let started = backend::ensure_ready(&handle).await;
                if let Some(message) = unclean_exit_log {
                    server::logging::log_with_level("[Crash]", &message, "warn");
                }
                exit::startup_result(&handle, started);
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Tauri 应用初始化失败")
        .run(|app, event| match event {
            // 关窗时按设置决定「隐藏到托盘」还是「真退出」。
            // 拦截关闭后窗口只是隐藏，后端进程继续存活，网关照常转发。
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { api, .. },
                ..
            } => {
                if label == float_island::FLOAT_ISLAND_LABEL {
                    if !exit::allowed(&app.state::<AppState>()) {
                        api.prevent_close();
                        float_island::hide(app);
                    }
                    return;
                }
                if label != MAIN_WINDOW_LABEL {
                    return;
                }
                window_state::capture_and_flush(app);
                let state = app.state::<AppState>();
                if exit::allowed(&state) {
                    return;
                }
                // 无论隐藏还是真退出都先同步拦截；清理失败时保留现有窗口显示原因。
                api.prevent_close();
                if state.window.close_to_tray() && !exit::requested(&state) {
                    let _ = state.window.take_reveal_pending();
                    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                        let effective_lightweight = state.window.lightweight()
                            && (!cfg!(target_os = "macos") || state.window.show_tray_icon());
                        if effective_lightweight {
                            // 轻量模式：直接销毁窗口 —— WebView2 那 6 个进程
                            // 随之退出（释放约 200MB 常驻内存），网关在进程内
                            // 不受影响。销毁后 `ExitRequested` 由下面的分支拦下
                            // （close_to_tray 开着 → prevent_exit，进程留在托盘），
                            // 托盘或 macOS 程序坞点击时由 `ensure_main_window` 按同一份参数重建。
                            let _ = window.destroy();
                            tray::sync_macos_dock_visibility(app, false);
                        } else if state.window.webview_update_pending() {
                            // WebView2 Evergreen 已在后台更新：趁用户收起窗口到托盘时
                            // 先隐藏再在后台静默重建，无感切换到新版运行时且不打断网关。
                            let _ = window.hide();
                            sync_window_visibility(app, true);
                            tray::sync_macos_dock_visibility(app, false);
                            rebuild_main_window(
                                app,
                                RebuildOptions {
                                    show_on_ready: false,
                                    reason: "WebView2 Evergreen 运行时已更新（收起到托盘后后台切换）",
                                    wait_browser_exit: true,
                                    notify_on_failure: false,
                                    clear_gpu_cache: false,
                                    reset_recovery_state: false,
                                },
                            );
                        } else {
                            let _ = window.hide();
                            sync_window_visibility(app, true);
                            tray::sync_macos_dock_visibility(app, false);
                        }
                    }
                } else if !exit::exit_in_flight(&state) {
                    let _ = exit::request_quit(app, 0);
                } else {
                    exit::show_failure(app);
                }
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Moved(_),
                ..
            } => {
                if label != MAIN_WINDOW_LABEL {
                    return;
                }
                if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                    window_state::record_from_window(app, &window);
                }
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Resized(_),
                ..
            } => {
                if label != MAIN_WINDOW_LABEL {
                    return;
                }
                if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                    let hidden = window.is_minimized().unwrap_or(false)
                        || !window.is_visible().unwrap_or(true);
                    sync_window_visibility(app, hidden);
                    window_state::record_from_window(app, &window);
                }
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Focused(true),
                ..
            } => {
                if label != MAIN_WINDOW_LABEL {
                    return;
                }
                if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                    let hidden = window.is_minimized().unwrap_or(false)
                        || !window.is_visible().unwrap_or(true);
                    sync_window_visibility(app, hidden);
                }
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } => {
                if label == float_island::FLOAT_ISLAND_LABEL {
                    tray::sync_float_island_checked(app, false);
                    return;
                }
                if label != MAIN_WINDOW_LABEL {
                    return;
                }
                window_state::capture_and_flush(app);
                let state = app.state::<AppState>();
                state.window.set_hidden(true);
                state.window.notify_main_destroyed();
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } => {
                if !has_visible_windows {
                    tray::show_main_window(app);
                }
            }
            tauri::RunEvent::ExitRequested { api, code, .. } => {
                exit::on_exit_requested(app, &api, code);
            }
            tauri::RunEvent::Exit => exit::on_exit(app),
            _ => {}
        });
}
