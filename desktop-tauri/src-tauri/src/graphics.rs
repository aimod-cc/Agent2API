use serde::Serialize;

#[cfg(any(target_os = "linux", target_os = "windows"))]
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};
#[cfg(any(target_os = "linux", target_os = "windows"))]
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub const COMPATIBILITY_FLAG: &str = "--disable-gpu";
#[cfg(target_os = "linux")]
const COMPOSITING_ENV: &str = "WEBKIT_DISABLE_COMPOSITING_MODE";
#[cfg(target_os = "windows")]
const WEBVIEW2_ARGS_ENV: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
#[cfg(any(target_os = "linux", target_os = "windows"))]
const INITIALIZED_ENV: &str = "_AGENT2API_GRAPHICS_INITIALIZED";
#[cfg(target_os = "linux")]
const ORIGINAL_ENV: &str = "_AGENT2API_WEBKIT_COMPOSITING_ORIGINAL";

/// wry 在 Windows 上的默认 WebView2 附加参数（关闭「⋯」溢出菜单与 SmartScreen 检查）。
///
/// wry 对 `additional_browser_args` 是**替换**语义，任何调用处都必须保留这段前缀。
#[cfg(any(target_os = "windows", test))]
const WINDOWS_DEFAULT_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
/// 主窗口后台保活参数：防止最小化/隐藏到托盘后 ZCode 验证码池定时器被 Chromium 节流冻结。
#[cfg(any(target_os = "windows", test))]
const WINDOWS_KEEPALIVE_BROWSER_ARGS: &str = "--disable-background-timer-throttling \
     --disable-backgrounding-occluded-windows \
     --disable-renderer-backgrounding";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphicsSettings {
    enabled: bool,
    active: bool,
    environment_override: bool,
    compatibility_mode: bool,
    restart_required: bool,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
struct RuntimeGraphics {
    active: bool,
    environment_override: bool,
    compatibility_mode: bool,
    saved: AtomicBool,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
static RUNTIME: OnceLock<RuntimeGraphics> = OnceLock::new();

#[cfg(any(target_os = "windows", test))]
fn browser_args_disable_gpu(raw: &str) -> bool {
    raw.split_whitespace()
        .any(|token| token.eq_ignore_ascii_case("--disable-gpu"))
}

#[cfg(any(target_os = "windows", test))]
fn compose_windows_browser_args(include_keepalive: bool, hardware_acceleration: bool) -> String {
    let mut args = String::from(WINDOWS_DEFAULT_BROWSER_ARGS);
    if include_keepalive {
        args.push(' ');
        args.push_str(WINDOWS_KEEPALIVE_BROWSER_ARGS);
    }
    if !hardware_acceleration {
        args.push_str(" --disable-gpu");
    }
    args
}

/// 当前进程是否启用了硬件加速（仅 Windows/Linux 有效；尚未初始化时默认开启）。
#[cfg(target_os = "windows")]
pub fn hardware_acceleration_active() -> bool {
    RUNTIME.get().map_or(true, |runtime| runtime.active)
}

/// 生成 Windows WebView2 建窗附加参数：始终保留 wry 默认禁用项，按需附带后台保活与 `--disable-gpu`。
#[cfg(target_os = "windows")]
pub fn windows_browser_args(include_keepalive: bool) -> String {
    compose_windows_browser_args(include_keepalive, hardware_acceleration_active())
}

pub fn initialize() {
    #[cfg(target_os = "linux")]
    {
        if RUNTIME.get().is_some() {
            return;
        }
        // Tauri 重启会继承参数和环境；一次性兼容参数不能覆盖重启后保存的新选择。
        let inherited = std::env::var_os(INITIALIZED_ENV).is_some();
        if inherited {
            if let Some(original) = std::env::var_os(ORIGINAL_ENV) {
                std::env::set_var(COMPOSITING_ENV, original);
            } else {
                std::env::remove_var(COMPOSITING_ENV);
            }
        }
        let original = std::env::var_os(COMPOSITING_ENV);
        let environment_override = original.as_ref().is_some_and(|value| value != "0");
        if let Some(value) = original {
            std::env::set_var(ORIGINAL_ENV, value);
        } else {
            std::env::remove_var(ORIGINAL_ENV);
        }
        std::env::set_var(INITIALIZED_ENV, "1");

        let compatibility = !inherited && std::env::args_os().any(|arg| arg == COMPATIBILITY_FLAG);
        let active = crate::settings::load().hardware_acceleration
            && !compatibility
            && !environment_override;
        // 环境只在 Tauri、WebKit 与后台线程启动前修改。
        if !active {
            std::env::set_var(COMPOSITING_ENV, "1");
        }
        let _ = RUNTIME.set(RuntimeGraphics {
            active,
            environment_override,
            compatibility_mode: compatibility,
            saved: AtomicBool::new(false),
        });
        eprintln!(
            "[Graphics] 硬件加速{}",
            if active {
                "已开启"
            } else {
                "已关闭（兼容模式）"
            }
        );
    }

    #[cfg(target_os = "windows")]
    {
        if RUNTIME.get().is_some() {
            return;
        }
        // Tauri 重启会继承命令行参数与环境变量；一次性 `--disable-gpu` 不能覆盖重启后保存的新选择。
        let inherited = std::env::var_os(INITIALIZED_ENV).is_some();
        std::env::set_var(INITIALIZED_ENV, "1");

        let environment_override = std::env::var(WEBVIEW2_ARGS_ENV)
            .ok()
            .is_some_and(|value| browser_args_disable_gpu(&value));
        let compatibility = !inherited && std::env::args_os().any(|arg| arg == COMPATIBILITY_FLAG);
        let active = crate::settings::load().hardware_acceleration
            && !compatibility
            && !environment_override;
        let _ = RUNTIME.set(RuntimeGraphics {
            active,
            environment_override,
            compatibility_mode: compatibility,
            saved: AtomicBool::new(false),
        });
        eprintln!(
            "[Graphics] WebView2 硬件加速{}",
            if active {
                "已开启"
            } else {
                "已关闭（兼容模式 --disable-gpu）"
            }
        );
    }
}

#[tauri::command]
pub async fn get_graphics_settings() -> Result<GraphicsSettings, String> {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        if !crate::remote::remote() {
            crate::startup::wait().await?;
        }
        let runtime = RUNTIME.get().ok_or("图形设置尚未初始化")?;
        let enabled = crate::settings::load().hardware_acceleration;
        Ok(GraphicsSettings {
            enabled,
            active: runtime.active,
            environment_override: runtime.environment_override,
            compatibility_mode: runtime.compatibility_mode,
            restart_required: runtime.saved.load(Ordering::Relaxed)
                || (enabled != runtime.active
                    && !runtime.compatibility_mode
                    && !runtime.environment_override),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    Err("当前平台不支持硬件加速设置".into())
}

#[tauri::command]
pub async fn save_graphics_settings(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        if !crate::remote::remote() {
            crate::startup::wait().await?;
        }
        let runtime = RUNTIME.get().ok_or("图形设置尚未初始化")?;
        if enabled && runtime.environment_override {
            #[cfg(target_os = "linux")]
            return Err(
                "启动环境已关闭硬件加速，请先移除 WEBKIT_DISABLE_COMPOSITING_MODE 后重新启动"
                    .into(),
            );
            #[cfg(target_os = "windows")]
            return Err(
                "启动环境已通过 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS 关闭硬件加速，请先移除 --disable-gpu 后重新启动"
                    .into(),
            );
        }
        let mut settings = crate::settings::load();
        settings.hardware_acceleration = enabled;
        crate::settings::save(&settings)?;
        runtime.saved.store(true, Ordering::Relaxed);
        let restart = crate::commands::schedule_app_restart(&app)
            .map_err(|error| format!("设置已保存，但未能重启应用：{error}"))?;
        restart
            .wait()
            .await
            .map_err(|error| format!("设置已保存，但未能重启应用：{error}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (app, enabled);
        Err("当前平台不支持硬件加速设置".into())
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn restart_in_compatibility_mode(app: &tauri::AppHandle) {
    use crate::native_ui::{self, TextKey};

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = save_graphics_settings(handle.clone(), false).await {
            handle
                .dialog()
                .message(error)
                .title(native_ui::text(TextKey::CompatibilityRestartFailed))
                .kind(MessageDialogKind::Error)
                .buttons(MessageDialogButtons::OkCustom(
                    native_ui::text(TextKey::Ok).to_string(),
                ))
                .show(|_| {});
        }
    });
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn confirm_compatibility_restart(app: &tauri::AppHandle) {
    use crate::native_ui::{self, TextKey};

    let handle = app.clone();
    app.dialog()
        .message(native_ui::text(TextKey::CompatibilityRestartMessage))
        .title(native_ui::text(TextKey::CompatibilityRestart))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            native_ui::text(TextKey::Ok).to_string(),
            native_ui::text(TextKey::Cancel).to_string(),
        ))
        .show(move |accepted| {
            if !accepted {
                return;
            }
            restart_in_compatibility_mode(&handle);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_disable_gpu_flag_in_webview2_env_args() {
        assert!(browser_args_disable_gpu("--disable-gpu"));
        assert!(browser_args_disable_gpu("--foo=1 --DISABLE-GPU --bar"));
        assert!(!browser_args_disable_gpu(""));
        assert!(!browser_args_disable_gpu("--disable-gpu-vsync"));
    }

    #[test]
    fn composes_windows_browser_args_preserving_default_and_keepalive_flags() {
        let normal = compose_windows_browser_args(true, true);
        assert!(normal.contains("msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert!(normal.contains("--disable-background-timer-throttling"));
        assert!(!normal.contains("--disable-gpu"));

        let compat = compose_windows_browser_args(true, false);
        assert!(compat.contains("msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert!(compat.contains("--disable-backgrounding-occluded-windows"));
        assert!(compat.contains("--disable-gpu"));

        let login_compat = compose_windows_browser_args(false, false);
        assert!(login_compat.contains("msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert!(!login_compat.contains("--disable-background-timer-throttling"));
        assert!(login_compat.contains("--disable-gpu"));
    }
}
