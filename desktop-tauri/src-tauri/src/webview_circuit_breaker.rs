//! Windows WebView2 连续崩溃熔断自救与 GPU 着色器缓存清理。
//!
//! 当 WebView2 进程短时间内多次异常并触发自动恢复上限（熔断）时：
//!   1. 标记主窗口进入熔断待恢复态，防止销毁唯一主窗口触发误退出；
//!   2. 更新托盘悬停提示，收起/销毁已经失效的纯黑主窗口并等待旧渲染进程退出；
//!   3. 弹出系统原生三键提示框（不依赖网页内核），告知后台网关仍在正常运行，
//!      并提供「重置界面」「以兼容模式重启」「稍后处理」三个明确入口；
//!   4. 在兜底重建或手动重置界面时，安全清理 WebView2 的纯 GPU / 着色器缓存目录，
//!      在不触碰账号、配置与业务数据的前提下打破因缓存损坏引发的连环崩溃。

#[cfg(any(target_os = "windows", test))]
use std::path::{Path, PathBuf};

use tauri::AppHandle;
#[cfg(target_os = "windows")]
use tauri::Manager;

/// 允许自动清理的 WebView2 纯 GPU / 着色器缓存子目录白名单（相对 `EBWebView` 根目录）。
///
/// 仅包含可由 WebView2 自动重建的图形编译缓存，绝不触碰 Cookie、LocalStorage、
/// 业务 SQLite 库、账号凭证或扩展状态。
#[cfg(any(target_os = "windows", test))]
const GPU_CACHE_SUBDIRS: [&str; 5] = [
    "Default/GPUCache",
    "Default/DawnGraphiteCache",
    "Default/DawnWebGPUCache",
    "ShaderCache",
    "GPUPersistentCache",
];

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct GpuCacheClearReport {
    pub removed: Vec<&'static str>,
    pub skipped_errors: Vec<(&'static str, String)>,
}

/// 在给定的 `EBWebView` 根目录中安全清理纯 GPU / 着色器缓存子目录。
///
/// 会显式跳过符号链接与非目录节点；单目录删除失败（例如仍被其他窗口占用）
/// 时仅记录并继续，绝不阻断窗口重建流程。
#[cfg(any(target_os = "windows", test))]
pub(crate) fn clear_gpu_caches_in_dir(ebwebview_dir: &Path) -> GpuCacheClearReport {
    let mut report = GpuCacheClearReport::default();
    if !ebwebview_dir.is_dir() {
        return report;
    }

    for rel in GPU_CACHE_SUBDIRS {
        let target = ebwebview_dir.join(rel);
        let meta = match std::fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                report.skipped_errors.push((rel, error.to_string()));
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(&target) {
            Ok(()) => report.removed.push(rel),
            Err(error) => report.skipped_errors.push((rel, error.to_string())),
        }
    }

    report
}

/// 按当前环境解析 WebView2 的 `EBWebView` 数据根目录。
///
/// 优先尊重 `WEBVIEW2_USER_DATA_FOLDER`（兼容用户手工重定向数据目录）；
/// 否则使用 Tauri/wry 在 Windows 上的默认落点 `{app_local_data_dir}/EBWebView`。
#[cfg(any(target_os = "windows", test))]
fn resolve_ebwebview_dir(
    env_override: Option<&str>,
    app_local_data_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        let base = PathBuf::from(raw);
        let nested = base.join("EBWebView");
        if nested.is_dir() {
            return Some(nested);
        }
        if base.join("Default").is_dir() || base.join("Local State").is_file() {
            return Some(base);
        }
        return Some(nested);
    }
    app_local_data_dir.map(|dir| dir.join("EBWebView"))
}

/// 清理主窗口对应的 WebView2 GPU / 着色器缓存（仅 Windows 生效）。
pub(crate) fn clear_webview2_gpu_caches(app: &AppHandle) {
    #[cfg(target_os = "windows")]
    {
        let env_override = std::env::var("WEBVIEW2_USER_DATA_FOLDER").ok();
        let local_data_dir = app.path().app_local_data_dir().ok();
        let Some(ebwebview_dir) =
            resolve_ebwebview_dir(env_override.as_deref(), local_data_dir.as_deref())
        else {
            return;
        };

        let report = clear_gpu_caches_in_dir(&ebwebview_dir);
        if !report.removed.is_empty() {
            crate::server::logging::log(
                "[WebView]",
                &format!(
                    "已清理 {} 个 WebView2 图形缓存目录（{}）",
                    report.removed.len(),
                    report.removed.join(", ")
                ),
            );
        }
        if !report.skipped_errors.is_empty() {
            let detail = report
                .skipped_errors
                .iter()
                .map(|(rel, err)| format!("{rel}: {err}"))
                .collect::<Vec<_>>()
                .join("; ");
            crate::server::logging::log(
                "[WebView]",
                &format!("⚠️ 部分 WebView2 图形缓存目录暂未清理（已跳过）: {detail}"),
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = app;
}

/// 用户在熔断恢复原生对话框中做出的选择。
#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryChoice {
    ResetInterface,
    CompatibilityRestart,
    Later,
}

#[cfg(any(target_os = "windows", test))]
fn map_dialog_choice(
    result: &tauri_plugin_dialog::MessageDialogResult,
    reset_label: &str,
    compat_label: &str,
) -> RecoveryChoice {
    use tauri_plugin_dialog::MessageDialogResult;

    match result {
        MessageDialogResult::Yes | MessageDialogResult::Ok => RecoveryChoice::ResetInterface,
        MessageDialogResult::No => RecoveryChoice::CompatibilityRestart,
        MessageDialogResult::Custom(label) if label == reset_label => {
            RecoveryChoice::ResetInterface
        }
        MessageDialogResult::Custom(label) if label == compat_label => {
            RecoveryChoice::CompatibilityRestart
        }
        MessageDialogResult::Cancel | MessageDialogResult::Custom(_) => RecoveryChoice::Later,
    }
}

/// WebView2 触发自动恢复上限（熔断）后的统一收尾：
/// 收起失效黑屏壳、刷新托盘状态，并弹出系统原生自救对话框。
#[cfg(target_os = "windows")]
pub(crate) fn on_circuit_broken(app: &AppHandle, detail: &str, suggest_compatibility: bool) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    use crate::native_ui::{self, TextKey};
    use crate::state::AppState;

    let state = app.state::<AppState>();
    if crate::exit::requested(&state) {
        return;
    }

    let suggestion = if suggest_compatibility {
        "已暂停自动重建并收起失效窗口，请点击弹窗中的「重置界面」或「以兼容模式重启」（关闭 GPU 硬件加速）"
    } else {
        "已暂停自动重建并收起失效窗口以避免黑屏循环，请点击弹窗或托盘中的「重置界面」/「以兼容模式重启」"
    };
    crate::server::logging::log(
        "[WebView]",
        &format!("❌ WebView2 短时间内多次异常（{detail}）；{suggestion}"),
    );

    // 先置熔断标志，确保下面销毁唯一主窗口时不会被 `exit::on_exit_requested` 误判为退出整个进程。
    state.window.set_webview_circuit_broken(true);
    crate::tray::sync_tooltip(app);

    let app_handle = app.clone();
    crate::desktop_runtime().spawn(async move {
        let state = app_handle.state::<AppState>();
        if crate::exit::requested(&state) {
            return;
        }

        // 若此刻用户尚未手动发起重建，主动销毁已失效的纯黑主窗口并等待旧渲染进程退出，
        // 避免桌面上长期滞留无响应的黑板。
        if !state.window.is_rebuilding() && state.window.is_webview_circuit_broken() {
            crate::destroy_main_window_and_wait_exit(&app_handle, true).await;
        }

        let state = app_handle.state::<AppState>();
        if crate::exit::requested(&state)
            || state.window.is_rebuilding()
            || !state.window.is_webview_circuit_broken()
        {
            return;
        }

        if !state.window.begin_webview_recovery_dialog() {
            return;
        }

        let title = native_ui::text(TextKey::WebviewCircuitBrokenTitle).to_string();
        let message = native_ui::text(TextKey::WebviewCircuitBrokenMessage).to_string();
        let reset_label = native_ui::text(TextKey::TrayResetUi).to_string();
        let compat_label = native_ui::text(TextKey::CompatibilityRestart).to_string();
        let later_label = native_ui::text(TextKey::Later).to_string();

        let reset_match = reset_label.clone();
        let compat_match = compat_label.clone();
        let handle_after = app_handle.clone();

        app_handle
            .dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNoCancelCustom(
                reset_label,
                compat_label,
                later_label,
            ))
            .show_with_result(move |result| {
                handle_after
                    .state::<AppState>()
                    .window
                    .finish_webview_recovery_dialog();
                if crate::exit::requested(&handle_after.state::<AppState>()) {
                    return;
                }
                match map_dialog_choice(&result, &reset_match, &compat_match) {
                    RecoveryChoice::ResetInterface => {
                        crate::recover_main_window_from_circuit_breaker(
                            &handle_after,
                            "用户在熔断恢复弹窗点击重置界面",
                        );
                    }
                    RecoveryChoice::CompatibilityRestart => {
                        crate::graphics::restart_in_compatibility_mode(&handle_after);
                    }
                    RecoveryChoice::Later => {
                        crate::server::logging::log(
                            "[WebView]",
                            "用户选择稍后处理 WebView2 熔断状态；后台网关保持运行，随时点击托盘图标可重建界面",
                        );
                    }
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri_plugin_dialog::MessageDialogResult;

    #[test]
    fn clear_gpu_caches_only_removes_whitelisted_gpu_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // 创建 5 个允许清理的纯图形缓存目录
        for rel in GPU_CACHE_SUBDIRS {
            let p = root.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("data_0"), b"cache").unwrap();
        }
        // 创建业务 / 浏览器关键数据目录与文件，确保绝不被误删
        let kept_cookie = root.join("Default").join("Network").join("Cookies");
        std::fs::create_dir_all(kept_cookie.parent().unwrap()).unwrap();
        std::fs::write(&kept_cookie, b"session").unwrap();
        let local_state = root.join("Local State");
        std::fs::write(&local_state, b"{}").unwrap();

        let report = clear_gpu_caches_in_dir(root);
        assert_eq!(report.removed.len(), GPU_CACHE_SUBDIRS.len());
        assert!(report.skipped_errors.is_empty());

        for rel in GPU_CACHE_SUBDIRS {
            assert!(!root.join(rel).exists(), "{rel} 应被清理");
        }
        assert!(kept_cookie.is_file(), "Cookies 等用户状态绝不能被误删");
        assert!(local_state.is_file(), "Local State 绝不能被误删");
    }

    #[test]
    fn clear_gpu_caches_handles_missing_directories_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let report = clear_gpu_caches_in_dir(&missing);
        assert!(report.removed.is_empty());
        assert!(report.skipped_errors.is_empty());
    }

    #[test]
    fn resolve_ebwebview_dir_prefers_env_override_and_falls_back_to_local_data() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom_udf");
        std::fs::create_dir_all(custom.join("EBWebView")).unwrap();

        assert_eq!(
            resolve_ebwebview_dir(Some(custom.to_str().unwrap()), Some(dir.path())),
            Some(custom.join("EBWebView"))
        );

        // 若自定义目录直接存放了 Default/（无 EBWebView 子目录），直接命中该目录
        let flat = dir.path().join("flat_udf");
        std::fs::create_dir_all(flat.join("Default")).unwrap();
        assert_eq!(
            resolve_ebwebview_dir(Some(flat.to_str().unwrap()), Some(dir.path())),
            Some(flat)
        );

        // 未设环境变量时回落到 app_local_data_dir/EBWebView
        assert_eq!(
            resolve_ebwebview_dir(Some("   "), Some(dir.path())),
            Some(dir.path().join("EBWebView"))
        );
    }

    #[test]
    fn maps_three_button_dialog_results_consistently() {
        let reset = "重置界面";
        let compat = "以兼容模式重启";
        let later = "稍后处理";

        assert_eq!(
            map_dialog_choice(&MessageDialogResult::Custom(reset.into()), reset, compat),
            RecoveryChoice::ResetInterface
        );
        assert_eq!(
            map_dialog_choice(&MessageDialogResult::Yes, reset, compat),
            RecoveryChoice::ResetInterface
        );
        assert_eq!(
            map_dialog_choice(&MessageDialogResult::Custom(compat.into()), reset, compat),
            RecoveryChoice::CompatibilityRestart
        );
        assert_eq!(
            map_dialog_choice(&MessageDialogResult::No, reset, compat),
            RecoveryChoice::CompatibilityRestart
        );
        assert_eq!(
            map_dialog_choice(&MessageDialogResult::Custom(later.into()), reset, compat),
            RecoveryChoice::Later
        );
        assert_eq!(
            map_dialog_choice(&MessageDialogResult::Cancel, reset, compat),
            RecoveryChoice::Later
        );
    }
}
