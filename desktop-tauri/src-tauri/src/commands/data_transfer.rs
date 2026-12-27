//! 日志导出、账号导入导出、数据库备份与云同步命令。

use serde_json::{json, Value};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::gateway;
use crate::native_ui::{self, TextKey};
/// 导出运行日志：拉取 JSONL 原文，弹系统保存框落盘。
#[tauri::command]
pub async fn export_logs(app: AppHandle, query: Option<String>) -> Result<Value, String> {
    let query = query.unwrap_or_default();
    let query = query.trim_start_matches('?');
    let path = if query.is_empty() { "/api/logs/download".to_string() } else { format!("/api/logs/download?{query}") };
    let text = gateway::call_text("GET", &path).await?;
    let count = text.lines().filter(|line| !line.trim().is_empty()).count();
    if count == 0 {
        return Ok(json!({ "count": 0 }));
    }

    let stamp = timestamp_for_filename();
    let default_name = format!("workbuddy-logs-{stamp}.jsonl");
    let file = tauri_plugin_dialog::DialogExt::dialog(&app)
        .file()
        .set_title(native_ui::text(TextKey::ExportLogs))
        .set_file_name(&default_name)
        .add_filter("JSON Lines", &["jsonl"])
        .add_filter(native_ui::text(TextKey::AllFiles), &["*"])
        .blocking_save_file();

    let Some(target) = file else {
        return Ok(json!({ "canceled": true, "count": count }));
    };
    let path = target
        .into_path()
        .map_err(|error| format!("保存路径无效: {error}"))?;
    std::fs::write(&path, text.as_bytes()).map_err(|error| format!("写入日志文件失败: {error}"))?;
    Ok(json!({ "count": count, "file": path.to_string_lossy() }))
}

/// 导出账号：拉取导出数据，弹系统保存框落盘。
///
/// 账号与自定义提供商定义**都为 0** 时直接返回，不弹保存框 —— 让用户选完
/// 路径再被告知「没东西可存」是纯打扰。只有定义没有账号（或反之）仍值得导：
/// 导出文件现在同时承载两层（v2 起带 `customProviders` 段）。
#[tauri::command]
pub async fn export_accounts(app: AppHandle, connection: Option<String>) -> Result<Value, String> {
    let remote = crate::remote::remote();
    let conn = connection.as_deref();
    if remote {
        crate::remote::ready_target(conn)?;
    }
    let data = if remote {
        crate::remote::request(conn, "GET", "/api/accounts/export", None, None, false).await?
    } else {
        gateway::call("GET", "/api/accounts/export", None).await?
    };
    if remote {
        crate::remote::check_connection(conn)?;
    }
    let accounts = data
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let custom_providers = data
        .get("customProviders")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if accounts.is_empty() && custom_providers.is_empty() {
        return Ok(json!({ "count": 0 }));
    }

    let stamp = timestamp_for_filename();
    let default_name = format!("workbuddy-accounts-{stamp}.json");
    let file = app
        .dialog()
        .file()
        .set_title(native_ui::text(TextKey::ExportAccounts))
        .set_file_name(&default_name)
        .add_filter("JSON", &["json"])
        .add_filter(native_ui::text(TextKey::AllFiles), &["*"])
        .blocking_save_file();

    let Some(target) = file else {
        return Ok(json!({ "canceled": true }));
    };
    let path = target
        .into_path()
        .map_err(|error| format!("保存路径无效: {error}"))?;
    if remote {
        crate::remote::check_connection(conn)?;
    }
    let text = serde_json::to_string_pretty(&data)
        .map_err(|error| format!("导出内容序列化失败: {error}"))?;
    std::fs::write(&path, text.as_bytes()).map_err(|error| format!("写入账号文件失败: {error}"))?;
    Ok(json!({
        "count": accounts.len(),
        "customProviders": custom_providers.len(),
        "file": path.to_string_lossy(),
    }))
}

/// 从一个或多个文件导入账号（merge 语义：按身份匹配，命中更新、未命中追加）。
///
/// 兼容整体导出文件 `{ version, exportedAt, customProviders, accounts }`、
/// 单账号对象与直接的账号数组 `[...]`。支持一次多选多个 JSON 文件合并导入，
/// 单个文件读取或格式异常不阻断其余有效文件。
#[tauri::command]
pub async fn import_accounts(app: AppHandle) -> Result<Value, String> {
    let files = app
        .dialog()
        .file()
        .set_title(native_ui::text(TextKey::ImportAccounts))
        .add_filter("JSON", &["json"])
        .add_filter(native_ui::text(TextKey::AllFiles), &["*"])
        .blocking_pick_files();

    let Some(targets) = files.filter(|items| !items.is_empty()) else {
        return Ok(json!({ "canceled": true }));
    };

    let multi = targets.len() > 1;
    let mut all_accounts: Vec<Value> = Vec::new();
    let mut custom_provider_order: Vec<String> = Vec::new();
    let mut custom_provider_map: std::collections::HashMap<String, Value> =
        std::collections::HashMap::new();
    let mut custom_provider_extra: Vec<Value> = Vec::new();
    let mut file_errors: Vec<Value> = Vec::new();

    for target in targets {
        let path = match target.into_path() {
            Ok(path) => path,
            Err(error) => {
                let message = format!("文件路径无效: {error}");
                if !multi {
                    return Err(message);
                }
                file_errors.push(json!({ "id": "未知文件", "message": message }));
                continue;
            }
        };
        let label = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("未知文件")
            .to_string();
        let parsed = std::fs::read_to_string(&path)
            .map_err(|error| format!("读取文件失败: {error}"))
            .and_then(|text| parse_import_file_text(&text));
        match parsed {
            Ok((accounts, custom_providers)) => {
                all_accounts.extend(accounts);
                if let Some(definitions) = custom_providers {
                    for definition in definitions {
                        if let Some(id) = definition
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|id| !id.is_empty())
                        {
                            if !custom_provider_map.contains_key(id) {
                                custom_provider_order.push(id.to_string());
                            }
                            custom_provider_map.insert(id.to_string(), definition);
                        } else {
                            custom_provider_extra.push(definition);
                        }
                    }
                }
            }
            Err(message) => {
                if !multi {
                    return Err(message);
                }
                file_errors.push(json!({ "id": label, "message": message }));
            }
        }
    }

    if all_accounts.is_empty() {
        if file_errors.is_empty() {
            return Err("所选文件中没有可导入的账号".to_string());
        }
        return Ok(json!({
            "total": 0,
            "added": 0,
            "updated": 0,
            "skipped": 0,
            "failed": file_errors.len(),
            "errors": file_errors,
            "customProviders": { "added": 0, "updated": 0 },
        }));
    }

    let mut payload = json!({ "accounts": all_accounts, "mode": "merge" });
    let mut merged_providers: Vec<Value> = custom_provider_order
        .into_iter()
        .filter_map(|id| custom_provider_map.remove(&id))
        .collect();
    merged_providers.extend(custom_provider_extra);
    if !merged_providers.is_empty() {
        payload["customProviders"] = Value::Array(merged_providers);
    }

    let mut result = gateway::call("POST", "/api/accounts/import", Some(&payload)).await?;
    if !file_errors.is_empty() {
        if let Some(object) = result.as_object_mut() {
            let prev_failed = object.get("failed").and_then(Value::as_u64).unwrap_or(0);
            object.insert(
                "failed".to_string(),
                Value::from(prev_failed + file_errors.len() as u64),
            );
            let existing = object
                .get("errors")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut combined = file_errors;
            combined.extend(existing);
            object.insert("errors".to_string(), Value::Array(combined));
        }
    }
    Ok(result)
}

fn parse_import_file_text(text: &str) -> Result<(Vec<Value>, Option<Vec<Value>>), String> {
    let trimmed = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let parsed: Value =
        serde_json::from_str(trimmed).map_err(|error| format!("文件不是有效 JSON: {error}"))?;
    let document = unwrap_envelope_file(parsed);
    let accounts = match &document {
        Value::Object(map) if map.contains_key("accounts") => map
            .get("accounts")
            .and_then(Value::as_array)
            .cloned()
            .ok_or("文件中缺少 accounts 数组")?,
        Value::Object(map)
            if map
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.trim().is_empty()) =>
        {
            vec![document.clone()]
        }
        Value::Array(items) => items.clone(),
        _ => return Err("文件内容既不是导出文件、单账号文件，也不是账号数组".to_string()),
    };
    let custom_providers = match &document {
        Value::Object(map) => match map.get("customProviders") {
            Some(Value::Array(definitions)) => Some(definitions.clone()),
            Some(_) => return Err("customProviders 必须是数组".to_string()),
            None => None,
        },
        _ => None,
    };
    Ok((accounts, custom_providers))
}

/// 网页端旧版「导出」把管理 API 的 `{ success, data }` 响应信封整个存成了
/// 文件：顶层没有 accounts 而 data 里有时下钻一层，让旧文件不作废。
/// 标准导出文件（顶层就是 accounts）与纯账号数组原样通过。
fn unwrap_envelope_file(parsed: Value) -> Value {
    let Value::Object(map) = &parsed else {
        return parsed;
    };
    if map.contains_key("accounts") {
        return parsed;
    }
    match map.get("data") {
        Some(data) if data.get("accounts").is_some() => data.clone(),
        _ => parsed,
    }
}

/// 整库备份：用户选择路径，后端直写密码加密完整包。
///
/// 与账号导出（`export_accounts`）不同：**没有「空库不导」分支** —— 整库
/// 语义下 kv 表至少有配置项，空库同样值得备份。文件内容不经壳中转，
/// 后端按路径直写（几十 MB 的导出不占两份内存，见 `api/backup_api`）。
#[tauri::command]
pub async fn export_database(
    app: AppHandle,
    #[allow(non_snake_case)] includeLogs: Option<bool>,
    password: String,
    connection: Option<String>,
) -> Result<Value, String> {
    let remote = crate::remote::remote();
    if remote { crate::remote::ready_target(connection.as_deref())?; }
    if password.chars().count() < 12 || password.len() > 1024 {
        return Err("备份密码需要至少 12 位，且不能超过 1024 字节".into());
    }
    let stamp = timestamp_for_filename();
    let default_name = format!("agent2api-backup-{stamp}.a2ab");
    let file = app
        .dialog()
        .file()
        .set_title(native_ui::text(TextKey::BackupDatabase))
        .set_file_name(&default_name)
        .add_filter(native_ui::text(TextKey::EncryptedBackup), &["a2ab"])
        .blocking_save_file();
    let Some(target) = file else {
        return Ok(json!({ "canceled": true }));
    };
    let path = target
        .into_path()
        .map_err(|error| format!("保存路径无效: {error}"))?;
    if remote {
        return crate::remote::backup::download(
            connection.as_deref().ok_or("缺少服务器标识")?, &path, includeLogs.unwrap_or(true), password,
        ).await;
    }
    let payload = json!({
        "filePath": path.to_string_lossy(),
        // 前端不传（旧壳直调）时按完整导出
        "includeLogs": includeLogs.unwrap_or(true),
        "password": password,
    });
    let mut data = gateway::call_with_timeout(
        "POST",
        "/api/backup/export",
        Some(&payload),
        BACKUP_TRANSFER_TIMEOUT_MS,
    )
    .await?;
    if let Value::Object(map) = &mut data {
        map.insert("file".to_string(), Value::String(path.to_string_lossy().to_string()));
    }
    Ok(data)
}

/// 整库恢复 / 备份的请求预算：30 分钟。
///
/// 60 秒的通用预算对这两条完全不成立 —— 恢复要读整份 SQL、在暂存库上执行、
/// 校验、拍安全备份、覆盖主库、重载内存态；几百 MB 的库在慢盘上跑几分钟很
/// 正常（实测一台机器 61 秒就被壳掐断，后端其实还在跑）。**超时的那一方必须
/// 是后端**：它自己失败会回一条带原因的 500，而壳提前掐断只会让用户看到
/// 「连接本地代理超时」，还误以为数据没进去。
pub(crate) const BACKUP_TRANSFER_TIMEOUT_MS: u64 = 30 * 60 * 1000;

/// 整库恢复：选择加密包或旧 SQL，后端校验后整体替换数据库。
///
/// 覆盖前的确认弹窗由前端负责（文案里说明「本机数据会先自动备份到
/// backups/ 目录」「恢复后需重新登录面板」）；这里只做选文件与转发。
#[tauri::command]
pub async fn import_database(app: AppHandle, password: Option<String>, connection: Option<String>) -> Result<Value, String> {
    let remote = crate::remote::remote();
    if remote { crate::remote::ready_target(connection.as_deref())?; }
    let file = app
        .dialog()
        .file()
        .set_title(native_ui::text(TextKey::RestoreDatabase))
        .add_filter(native_ui::text(TextKey::DatabaseBackup), &["a2ab", "sql"])
        .add_filter(native_ui::text(TextKey::AllFiles), &["*"])
        .blocking_pick_file();
    let Some(target) = file else {
        return Ok(json!({ "canceled": true }));
    };
    let path = target
        .into_path()
        .map_err(|error| format!("文件路径无效: {error}"))?;
    if remote {
        return crate::remote::backup::upload(
            connection.as_deref().ok_or("缺少服务器标识")?, &path, password.unwrap_or_default(),
        ).await;
    }
    let payload = json!({ "filePath": path.to_string_lossy(), "password": password.unwrap_or_default() });
    // 即便放宽到 30 分钟，请求仍可能先于后端收尾而超时（超大库 / 极慢盘）。
    // 那时**不能**报失败：后端照旧在跑，进度弹窗还在轮询。所以超时后去问一次
    // 进度快照 —— 它带着真实阶段，界面据此继续显示「正在替换主数据库…」，
    // 而不是弹出一条「恢复失败：连接本地代理超时」。
    match gateway::call_with_timeout(
        "POST",
        "/api/backup/import",
        Some(&payload),
        BACKUP_TRANSFER_TIMEOUT_MS,
    )
    .await
    {
        Ok(data) => Ok(data),
        Err(message) if message.contains("超时") => {
            let progress = gateway::call("GET", "/api/backup/progress", None).await;
            match progress {
                Ok(snapshot) if snapshot.get("active").and_then(Value::as_bool) == Some(true) => {
                    // 后端仍在恢复：把错误换成一句「还在跑」，界面继续等
                    Err("恢复仍在进行中，请等待进度弹窗里的结果".to_string())
                }
                Ok(snapshot) => {
                    if snapshot.get("done").and_then(Value::as_bool) == Some(true) {
                        if let Some(result) = snapshot.get("result") {
                            return Ok(result.clone());
                        }
                    }
                    let failed = snapshot.get("failed").and_then(Value::as_bool) == Some(true);
                    let detail = snapshot
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if failed && !detail.is_empty() {
                        Err(detail)
                    } else {
                        Err(message)
                    }
                }
                Err(_) => Err(message),
            }
        }
        Err(message) => Err(message),
    }
}

/// 云同步上传 / 下载的请求预算。
///
/// 60 秒是管理 API 的通用超时，而这两条要打外网传几 MB：慢速云盘 / 家用上行
/// 上 60 秒很容易不够，被壳提前掐断时后端其实还在传（用户看到「超时」，远端
/// 却可能已经写了一半）。300 秒与后端传输层的单次超时（`cloud_sync::webdav`
/// 的 `TRANSFER_TIMEOUT_SECS`）对齐 —— 两边预算一致，谁先到都不会造成
/// 「壳说失败、后端还在跑」的分叉。
const CLOUD_SYNC_TIMEOUT_MS: u64 = 300_000;

/// 云同步上传（设置页「数据 → 云同步」的「上传」）。
#[tauri::command]
pub async fn cloud_sync_upload() -> Result<Value, String> {
    gateway::call_with_timeout(
        "POST",
        "/api/cloud-sync/upload",
        Some(&json!({})),
        CLOUD_SYNC_TIMEOUT_MS,
    )
    .await
}

/// 云同步下载（下载成功会整体替换本机业务数据）。
#[tauri::command]
pub async fn cloud_sync_download() -> Result<Value, String> {
    gateway::call_with_timeout(
        "POST",
        "/api/cloud-sync/download",
        Some(&json!({})),
        CLOUD_SYNC_TIMEOUT_MS,
    )
    .await
}

/// 用同步密码解出远端账号密钥并装到本机。
///
/// 走壳命令而不是通用 `call`：密码作为参数出现在 Tauri IPC 里，不经过
/// HTTP 请求体（少一处可能被中间层记录的落点）。
#[tauri::command]
pub async fn cloud_sync_import_key(password: String) -> Result<Value, String> {
    let payload = json!({ "password": password });
    gateway::call("POST", "/api/cloud-sync/import-key", Some(&payload)).await
}

/// 将前端已拿到的 base64 ZIP 文件经系统保存对话框落盘（避免 WebKit / Firefox 同步 revoke 下载失效）。
#[tauri::command]
pub async fn save_base64_file(
    app: AppHandle,
    filename: String,
    #[allow(non_snake_case)] contentBase64: String,
) -> Result<Value, String> {
    use base64::Engine;
    const MAX_SAVE_BYTES: usize = 32 * 1024 * 1024;
    let raw_name = filename
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("plugin.zip");
    let safe_name: String = raw_name
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let safe_name = if safe_name.is_empty() {
        "plugin.zip".to_string()
    } else {
        safe_name
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(contentBase64.trim())
        .map_err(|_| "文件内容编码无效".to_string())?;
    if bytes.is_empty() || bytes.len() > MAX_SAVE_BYTES {
        return Err("导出文件为空或超过 32 MiB 上限".to_string());
    }
    let is_zip = safe_name.to_ascii_lowercase().ends_with(".zip");
    let saved_path = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
        let mut dialog = app.dialog().file().set_file_name(&safe_name);
        if is_zip {
            dialog = dialog.add_filter("ZIP", &["zip"]);
        }
        let Some(target) = dialog.blocking_save_file() else {
            return Ok(None);
        };
        let path = target
            .into_path()
            .map_err(|error| format!("保存路径无效: {error}"))?;
        std::fs::write(&path, &bytes).map_err(|error| format!("写入文件失败: {error}"))?;
        Ok(Some(path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| format!("保存文件任务中断: {error}"))??;
    match saved_path {
        Some(path) => Ok(json!({ "saved": true, "file": path })),
        None => Ok(json!({ "canceled": true })),
    }
}

/// 本地时间戳（yyyy-MM-dd-HH-mm-ss），避免引入时间格式化依赖
fn timestamp_for_filename() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // 从 UTC 秒换算本地日期时间：这里只用于文件名，用 UTC+8 近似即可
    let secs = now + 8 * 3600;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    // civil_from_days：把 1970-01-01 起的天数换算成年月日
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}-{hour:02}-{minute:02}-{second:02}")
}
