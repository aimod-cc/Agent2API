//! 桌面交互、系统设置、应用更新与窗口控制命令。

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt as AutostartExt;

use crate::gateway;
use crate::native_ui::{self, TextKey};
use crate::settings::{self, AppSettings};
use crate::state::AppState;
/// 弹系统文件夹选择框，返回选中的绝对路径（取消 → `{canceled: true}`）。
///
/// 目前只有「下载内核」弹窗的「选择目录…」用它。**只负责选，不负责建**：
/// 目标目录可以还不存在（用户也能在输入框里直接敲一个新路径），真正建目录是
/// 下载开始时后端 `create_dir_all` 的事 —— 在这里建的话，「选了但最后没下载」
/// 会平白留下一个空目录。
///
/// `defaultDir` 给对话框一个起点（通常是当前内核目录），不存在时忽略。
#[tauri::command]
pub async fn pick_folder(app: AppHandle, default_dir: Option<String>) -> Result<Value, String> {
    let mut builder = tauri_plugin_dialog::DialogExt::dialog(&app)
        .file()
        .set_title(native_ui::text(TextKey::SelectFolder));
    if let Some(dir) = default_dir.filter(|text| !text.trim().is_empty()) {
        let path = std::path::PathBuf::from(dir);
        if path.is_dir() {
            builder = builder.set_directory(path);
        }
    }
    let Some(folder) = builder.blocking_pick_folder() else {
        return Ok(json!({ "canceled": true }));
    };
    let path = folder
        .into_path()
        .map_err(|error| format!("文件夹路径无效: {error}"))?;
    Ok(json!({ "canceled": false, "path": path.to_string_lossy() }))
}

#[tauri::command]
pub async fn pick_agent_config_file(
    app: AppHandle,
    default_path: Option<String>,
) -> Result<Value, String> {
    if app.get_webview_window(crate::MAIN_WINDOW_LABEL).is_none() {
        return Err("本机配置文件选择仅用于桌面主窗口".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut picker = tauri_plugin_dialog::DialogExt::dialog(&app)
            .file()
            .set_title(native_ui::text(TextKey::SelectClientConfigFile))
            .add_filter(
                native_ui::text(TextKey::ConfigFiles),
                &["json", "jsonc", "toml", "yaml", "yml", "env"],
            )
            .add_filter(native_ui::text(TextKey::AllFiles), &["*"]);
        if let Some(dir) = default_path
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(std::path::Path::new)
            .and_then(|path| if path.is_dir() { Some(path) } else { path.parent() })
            .filter(|dir| dir.is_dir())
        {
            picker = picker.set_directory(dir);
        }
        let Some(file) = picker.blocking_pick_file() else {
            return Ok(json!({ "canceled": true }));
        };
        let path = file
            .into_path()
            .map_err(|error| format!("配置文件路径无效: {error}"))?;
        Ok(json!({ "canceled": false, "path": path.to_string_lossy() }))
    })
    .await
    .map_err(|_| "配置文件选择未完成".to_string())?
}

/// 读取应用设置。
///
/// `autostart` 以系统注册表的实际状态为准，而不是设置文件里的值：
/// 用户可能在任务管理器的「启动」页里单独禁用了本应用，
/// 那种情况下配置文件仍是 true，界面会显示成「已开启」，与实际不符。
#[tauri::command]
pub async fn get_app_settings(app: AppHandle) -> Result<AppSettings, String> {
    if !crate::remote::remote() { crate::startup::wait().await?; }
    let mut current = settings::load();
    if let Ok(enabled) = app.autolaunch().is_enabled() {
        current.autostart = enabled;
    }
    // 顺手把缓存与磁盘对齐：拦截关窗时要用到最新值
    let window_state = &app.state::<AppState>().window;
    window_state.set_close_to_tray(current.close_to_tray);
    window_state.set_lightweight(current.lightweight_mode);
    window_state.set_show_tray_icon(current.show_tray_icon);
    window_state.set_hide_dock_when_minimized(current.hide_dock_when_minimized);
    if crate::remote::remote() { current.panel_session = Default::default(); }
    Ok(current)
}

/// 覆盖保存应用设置，返回保存后的结果。
///
/// `autostart` 变化时同步系统自启动登记；返回值里的 `autostart` 取插件
/// 反馈的实际结果，避免出现「界面显示已开启但注册表没写进去」。
///
/// ── 为什么 `proxyPort` 要从磁盘上带过来 ──────────────────────
/// 本命令的调用方（设置页）只管「关闭到托盘」与「开机自启」两个开关，
/// 它发来的 patch 里没有端口字段 —— 而本命令是**全量覆盖**写入。
/// 若直接落盘，`proxyPort` 会被反序列化成 0（= 未设置），把用户通过
/// 「更换端口」设过的端口悄悄抹掉，下次开机又回到 3065 上撞冲突。
/// 端口不归这个命令管，就原样保留磁盘上的值。
#[tauri::command]
pub async fn save_app_settings(app: AppHandle, patch: AppSettings) -> Result<AppSettings, String> {
    if !crate::remote::remote() { crate::startup::wait().await?; }
    let mut saved = patch;
    let current = settings::load();
    // 端口与图形加速各有独立保存入口，旧界面的全量提交也不能重置它们。
    saved.proxy_port = current.proxy_port;
    saved.hardware_acceleration = current.hardware_acceleration;
    saved.lan_access = current.lan_access;
    saved.lan_panel = current.lan_panel;
    saved.panel_session = current.panel_session;

    let autolaunch = app.autolaunch();
    let currently_enabled = autolaunch.is_enabled().unwrap_or(false);
    if saved.autostart != currently_enabled {
        let result = if saved.autostart {
            autolaunch.enable()
        } else {
            autolaunch.disable()
        };
        if let Err(error) = result {
            return Err(format!("更新开机自启动失败: {error}"));
        }
        // 以系统实际状态回填：写注册表成功但被策略拦下时，这里能如实反映
        saved.autostart = autolaunch.is_enabled().unwrap_or(saved.autostart);
    }

    // macOS 关闭顶部菜单栏托盘图标时，强制保留程序坞图标且关窗不销毁界面，
    // 防止用户失去唤起入口并满足「关闭托盘时点程序坞直接唤起」的预期。
    if !saved.show_tray_icon {
        saved.hide_dock_when_minimized = false;
        saved.lightweight_mode = false;
    }

    settings::save(&saved)?;
    // 立即生效：配置改完不用重启，下一次关窗就走新行为
    {
        let window_state = &app.state::<AppState>().window;
        window_state.set_close_to_tray(saved.close_to_tray);
        window_state.set_lightweight(saved.lightweight_mode);
        window_state.set_show_tray_icon(saved.show_tray_icon);
        window_state.set_hide_dock_when_minimized(saved.hide_dock_when_minimized);
    }
    crate::tray::set_visible(&app, saved.show_tray_icon);
    let main_visible = app
        .get_webview_window(crate::MAIN_WINDOW_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    crate::tray::sync_macos_dock_visibility(&app, main_visible);
    if saved.float_island_enabled {
        if let Err(error) = crate::float_island::show_async(app.clone()).await {
            saved.float_island_enabled = current.float_island_enabled;
            let _ = settings::save(&saved);
            return Err(error);
        }
    } else {
        crate::float_island::hide(&app);
    }
    if crate::remote::remote() { saved.panel_session = Default::default(); }
    Ok(saved)
}

/// 检查新版本：把本应用版本作为 query 参数交给后端比较。
///
/// 版本号必须由壳提供 —— 后端以独立进程运行，不知道自己被哪个壳打包，
/// 缺了它后端只能回报「最新版本是多少」，无法判断「是否有更新」。
/// 取值用运行时的 package_info（打包配置里的版本），而不是编译期常量：
/// 版本号在 Cargo.toml 与 tauri.conf.json 各有一份，前者可能与实际安装包不一致。
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Value, String> {
    let current = app.package_info().version.to_string();
    let path = format!("/api/update/check?current={}", urlencoding(&current));
    gateway::call("GET", &path, None).await
}

/// 设置页「版本信息」：后端那份环境快照 + 壳侧独有的三项。
///
/// ── 为什么不让界面直接打 `/api/system-info` ──────────────────
/// 桌面端的界面来自 Tauri 自定义协议、网关在 `127.0.0.1:{port}`：跨源，且
/// 面板认证开启后裸 fetch 会被 401 挡下（与 `direct_credentials` 那段注释
/// 说的是同一件事）。走壳命令由 `gateway::request_builder` 自动补凭证，
/// 两种形态（开 / 没开面板认证）都不用界面操心。
///
/// ── 壳侧补的三项 ────────────────────────────────────────────
///   · `app.version`：运行时 `package_info` 覆盖后端编译期常量 —— 与
///     `check_update` 同一口径（版本号在 Cargo.toml 与 tauri.conf.json 各一份，
///     装到机器上的那个包以 tauri.conf.json 为准）；
///   · `runtime.webviewVersion`：WebView2 / WKWebView 的版本。界面白屏、
///     CSS 不生效、`structuredClone` 之类的 API 缺失时，这是第一个要看的值；
///     拿不到（Linux 上没装运行时等）就给空串，界面显示「—」；
///   · `runtime.debugBuild`：后端那份说的是 **server crate** 的编译形态，
///     而用户装的是壳 —— 桌面端以壳为准（`tauri dev` 与正式包都是同一个
///     server crate，但壳一个带 `[Dev]` 一个不带）。
#[tauri::command]
pub async fn system_info(app: AppHandle, hide_username: Option<bool>) -> Result<Value, String> {
    let path = if hide_username.unwrap_or(false) {
        "/api/system-info?hideUsername=1"
    } else {
        "/api/system-info"
    };
    let mut info = gateway::call("GET", path, None).await?;

    // 三处覆盖都做「有才写」：结构异常（老后端 / 响应被改）时保持后端那份，
    // 不让整条命令因为少一个对象就失败。
    if let Some(object) = info.as_object_mut() {
        if let Some(app_section) = object.get_mut("app").and_then(Value::as_object_mut) {
            app_section.insert(
                "version".to_string(),
                Value::String(app.package_info().version.to_string()),
            );
        }
        if let Some(runtime) = object.get_mut("runtime").and_then(Value::as_object_mut) {
            // wry 的 webview_version 只在运行时可用；Linux 缺 webkit2gtk 等
            // 极端情形下会失败 —— 失败给空串，不把整条命令带崩。
            let webview = tauri::webview_version().unwrap_or_default();
            runtime.insert("webviewVersion".to_string(), Value::String(webview));
            runtime.insert("debugBuild".to_string(), Value::Bool(cfg!(debug_assertions)));
        }
    }
    Ok(info)
}

/// 下载安装包（后端负责联网与落盘，这里只转发参数）
#[tauri::command]
pub async fn download_update(url: String, name: Option<String>) -> Result<Value, String> {
    let payload = json!({ "url": url, "name": name.unwrap_or_default() });
    gateway::call("POST", "/api/update/download", Some(&payload)).await
}

/// 下载进度（前端轮询）
#[tauri::command]
pub async fn update_progress() -> Result<Value, String> {
    gateway::call("GET", "/api/update/progress", None).await
}

/// 取消下载
#[tauri::command]
pub async fn cancel_update() -> Result<Value, String> {
    gateway::call("POST", "/api/update/cancel", Some(&json!({}))).await
}

/// 只运行受控下载目录内已核验的安装包；等待者取消不重复执行安装动作。
/// Windows/AppImage先确认后台清理成功；dmg/deb保持仅打开、不停止服务的行为。
/// `force = true` 仅在用户明确点击「强制退出并安装」后调用：先保底落盘数据库再拉起安装程序。
#[tauri::command]
pub async fn run_installer(
    app: AppHandle,
    path: String,
    restart: Option<bool>,
    force: Option<bool>,
) -> Result<Value, String> {
    crate::exit::run_installer_with_options(app, path, restart, force.unwrap_or(false)).await
}

/// 更新安装前轻量预检：返回当前活跃请求、长连接与插件任务数，供前端决定是否提醒用户。
#[tauri::command]
pub fn update_install_preflight(app: AppHandle) -> Value {
    crate::exit::install_preflight(&app)
}

/// 在系统文件管理器中打开受控的更新下载目录（若传入已核验的安装包路径则直接高亮定位）。
#[tauri::command]
pub fn open_update_download_dir(path: Option<String>) -> Result<Value, String> {
    let target = crate::update::open_download_dir(path.as_deref())?;
    Ok(json!({ "opened": true, "path": target.to_string_lossy() }))
}

/// 用系统默认浏览器打开 Release 页面。
///
/// 只允许 http(s)：直接交给系统打开器时，file:// 会变成「用默认程序打开本地文件」，
/// 等于给渲染层留了一个执行本机文件的口子。
///
/// 打开动作复用 login.rs 的实现（Windows 走 ShellExecuteW）：本地原来的
/// `cmd /C start` 会把 URL 里的 `&` 当命令分隔符，带查询串的链接会被截断，
/// 而且控制台窗口会闪一下。
#[tauri::command]
pub fn open_release_page(url: String) -> Result<Value, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("ccswitch://"))
    {
        return Err("只允许打开 http(s) 或 ccswitch:// 链接".to_string());
    }
    crate::login::open_in_browser(trimmed)?;
    Ok(json!({ "url": trimmed }))
}

/// 设置主窗口主题（跟随界面深浅色切换）。
///
/// Windows 上这决定系统标题栏的深浅色（tao 内部走 DWMWA_USE_IMMERSIVE_DARK_MODE）：
/// 不设置时标题栏由操作系统按「系统主题」绘制，于是界面切到深色时标题栏仍是浅色，
/// 顶部就会出现一条刺眼的白带。传入 None 表示交回系统跟随，语义与 Tauri 一致。
#[tauri::command]
pub fn set_window_theme(app: AppHandle, theme: Option<String>) -> Result<(), String> {
    let theme = match theme.as_deref() {
        Some("dark") => Some(tauri::Theme::Dark),
        Some("light") => Some(tauri::Theme::Light),
        _ => None,
    };
    app.state::<AppState>().window.set_preferred_theme(theme);
    let window = app
        .get_webview_window(crate::MAIN_WINDOW_LABEL)
        .ok_or_else(|| "主窗口不存在".to_string())?;
    window.set_theme(theme).map_err(|error| format!("设置窗口主题失败: {error}"))?;
    let resolved = theme
        .or_else(|| window.theme().ok())
        .unwrap_or(tauri::Theme::Light);
    let _ = window.set_background_color(Some(crate::background_color_for_theme(resolved)));
    Ok(())
}

/// 设置主窗口的界面缩放（浏览器缩放同款：整体缩放整页，含布局与字号）。
///
/// 因子走 Tauri 的 `set_zoom` —— Windows 上是 WebView2 的 ZoomFactor，语义与
/// 用户按 Ctrl +/- 一致（不是 CSS zoom：那个只改布局，还会和 WebView 缩放叠加）。
/// 界面上是「百分比下拉」（设置页「显示 → 界面缩放」，80%–130%、一档 5%），
/// 这里再把关口收一遍：渲染层传来的值不信任 —— 非有限值拒绝、范围外直接报错
/// （不静默夹取，免得界面显示 130% 而实际是别的值）。
///
/// 返回值是**实际生效的因子**（规整到两位小数），界面拿它回写显示。缩放的
/// 持久化在前端 localStorage，壳这侧不记账（与窗口主题同一口径：壳只执行动作，
/// 偏好由界面自己记）。
#[tauri::command]
pub fn set_zoom(app: AppHandle, scale: f64) -> Result<f64, String> {
    const MIN: f64 = 0.8;
    const MAX: f64 = 1.3;
    if !scale.is_finite() {
        return Err(format!("界面缩放值非法: {scale}"));
    }
    // 先规整再比范围：0.95 这类因子在浮点里是 0.9499999…，直接比大小会把 95% 误判出界
    let factor = (scale * 100.0).round() / 100.0;
    if !(MIN..=MAX).contains(&factor) {
        return Err(format!("界面缩放需在 80%–130% 之间（收到 {:.0}%）", factor * 100.0));
    }
    let window = main_window(&app)?;
    window
        .set_zoom(factor)
        .map_err(|error| format!("设置界面缩放失败: {error}"))?;
    Ok(factor)
}

// ── 自定义标题栏的窗口三键 ─────────────────────────────────────
// 主窗口已去掉系统装饰（见 lib.rs 建窗处的 `.decorations(false)`，参考
// OmniProxy 的自定义标题栏），最小化 / 最大化 / 关闭改由界面自绘的标题栏
// 承担。这四个命令是 `WebviewWindow` 同名方法的薄封装：界面经桥接层
// （bridge.rs）调用，不直接感知 Tauri —— 与本文件其余命令同一取向。
//
// ── 关闭为什么可以直接给 window.close ─────────────────────────
// 它触发的是 CloseRequested，与点系统标题栏的 ✕ 走**同一条事件路径**：
// lib.rs 里「关闭到托盘」的拦截逻辑（prevent_close + hide）对两者一视同仁，
// 关闭行为不因标题栏的引入而改变。
//
// 拖动与双击最大化不在这里：那是 `data-tauri-drag-region` 的内建行为
// （Tauri 2 core 脚本监听 mousedown），前端只声明属性，无需命令参与。

/// 前端首屏渲染就绪通知：若主窗口处于待展示态（普通启动或轻量模式托盘重建），此时再展示并聚焦。
/// 开机自启静默建窗时不置待展示标记，故不会意外弹出窗口。
#[tauri::command]
pub fn window_ready(app: AppHandle) {
    if app.state::<AppState>().window.take_reveal_pending() {
        crate::reveal_existing_main_window(&app);
    }
}

/// 最小化主窗口（标题栏「最小化」按钮）。
#[tauri::command]
pub fn window_minimize(app: AppHandle) -> Result<(), String> {
    let window = main_window(&app)?;
    window.minimize().map_err(|error| format!("最小化窗口失败: {error}"))?;
    crate::sync_window_visibility(&app, true);
    Ok(())
}

/// 切换主窗口最大化 / 还原（标题栏「最大化」按钮）。
///
/// Tauri 2.11 的 `WebviewWindow` 没有 toggle_maximize（那是 JS 侧 API 的名字），
/// 壳侧只有 maximize / unmaximize / is_maximized —— 所以这里「先查再切」：
/// 已最大化就还原，否则最大化。切换后的实际状态由界面再查
/// [`window_is_maximized`] 获取（窗口尺寸变化也会触发它重查），命令本身
/// 不返回状态 —— 让「图标显示什么」只有一份事实来源。
#[tauri::command]
pub fn window_toggle_maximize(app: AppHandle) -> Result<(), String> {
    let window = main_window(&app)?;
    let result = if window
        .is_maximized()
        .map_err(|error| format!("查询窗口状态失败: {error}"))?
    {
        window.unmaximize()
    } else {
        window.maximize()
    };
    result.map_err(|error| format!("切换窗口最大化失败: {error}"))
}

/// 关闭主窗口（标题栏 ✕）。
///
/// 与系统关闭按钮同语义：发出 CloseRequested，「关闭到托盘」开启时被
/// lib.rs 拦成隐藏（托盘继续转发），否则正常退出 —— 注释理由见上组说明。
#[tauri::command]
pub fn window_close(app: AppHandle) -> Result<(), String> {
    let window = main_window(&app)?;
    window.close().map_err(|error| format!("关闭窗口失败: {error}"))
}

/// 查询主窗口是否处于最大化（标题栏据此切换最大化 / 还原图标）。
///
/// 界面在初始化时查一次，此后订阅 `tauri://resize`（见 bridge.rs 的
/// onWindowResize）：最大化 / 还原 / 拖拽缩放都会改变窗口尺寸，每次
/// 变化后重查一次即可让图标保持同步，不需要壳再发明一个专用事件。
#[tauri::command]
pub fn window_is_maximized(app: AppHandle) -> Result<bool, String> {
    let window = main_window(&app)?;
    window.is_maximized().map_err(|error| format!("查询窗口状态失败: {error}"))
}

/// 查询主窗口当前是否被最小化或隐藏，便于前端在初始化或恢复时同步暂停/恢复循环动画。
#[tauri::command]
pub fn window_is_hidden(app: AppHandle) -> Result<bool, String> {
    let window = main_window(&app)?;
    let hidden = window.is_minimized().unwrap_or(false) || !window.is_visible().unwrap_or(true);
    crate::sync_window_visibility(&app, hidden);
    Ok(hidden)
}

/// 取主窗口句柄：四个窗口命令共用的一步查找（不存在时报可读错误）。
fn main_window(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    app.get_webview_window(crate::MAIN_WINDOW_LABEL)
        .ok_or_else(|| "主窗口不存在".to_string())
}

/// 最小化的 query 转义：版本号只含数字与点，做一层保险即可
fn urlencoding(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => ch.to_string(),
            other => format!("%{:02X}", other as u32 & 0xFF),
        })
        .collect()
}
