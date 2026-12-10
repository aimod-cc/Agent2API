use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

#[tauri::command]
pub async fn pick_desktop_client(
    app: AppHandle,
    default_path: Option<String>,
) -> Result<Value, String> {
    if app.get_webview_window(crate::MAIN_WINDOW_LABEL).is_none() {
        return Err("本机客户端选择仅用于桌面主窗口".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut picker = app
            .dialog()
            .file()
            .set_title(crate::native_ui::text(
                crate::native_ui::TextKey::SelectClientProgram,
            ))
            .add_filter(
                crate::native_ui::text(crate::native_ui::TextKey::ClientProgram),
                &["exe"],
            );
        if let Some(path) = default_path
            .as_deref()
            .map(std::path::Path::new)
            .and_then(|path| path.parent())
            .filter(|path| path.is_dir())
        {
            picker = picker.set_directory(path);
        }
        let Some(file) = picker.blocking_pick_file() else {
            return Ok(json!({ "canceled": true }));
        };
        let path = file.into_path().map_err(|_| "所选客户端程序路径无效")?;
        Ok(json!({ "canceled": false, "path": path.display().to_string() }))
    })
    .await
    .map_err(|_| "客户端程序选择未完成".to_string())?
}

/// 选择本机 Bun 可执行文件（仅用于本机网关，远端连接模式下不开放）。
#[tauri::command]
pub async fn pick_bun_executable(
    app: AppHandle,
    default_path: Option<String>,
) -> Result<Value, String> {
    if app.get_webview_window(crate::MAIN_WINDOW_LABEL).is_none() {
        return Err("本机 Bun 选择仅用于桌面主窗口".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut picker = app
            .dialog()
            .file()
            .set_title("选择本机 Bun 可执行文件");
        #[cfg(windows)]
        {
            picker = picker
                .add_filter("Bun (bun.exe)", &["exe"])
                .add_filter(
                    crate::native_ui::text(crate::native_ui::TextKey::AllFiles),
                    &["*"],
                );
        }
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
        let path = file.into_path().map_err(|_| "所选 Bun 路径无效")?;
        Ok(json!({ "canceled": false, "path": path.display().to_string() }))
    })
    .await
    .map_err(|_| "选择 Bun 文件未完成".to_string())?
}
