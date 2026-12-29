//! 本机文件由系统对话框选择。远端只收发文件内容，永远不接收用户的本机路径。
use std::{path::Path, time::Duration};

use crate::server::db::backup::MAX_BACKUP_BYTES;
use reqwest::{multipart::Form, RequestBuilder};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use super::{store, transport};

async fn transfer(connection: &str, path: &str) -> Result<RequestBuilder, String> {
    let (server, _, _) = store::current(Some(connection))?;
    let credential = transport::credential(connection, None, false).await?;
    store::check(Some(connection))?;
    Ok(transport::client()?
        .post(transport::endpoint(&server.base, path)?)
        .headers(transport::headers_with_entry(&credential, &server.entry_path)?)
        .timeout(Duration::from_millis(
            crate::commands::BACKUP_TRANSFER_TIMEOUT_MS,
        )))
}

pub async fn download(
    connection: &str,
    path: &Path,
    include_logs: bool,
    password: String,
) -> Result<Value, String> {
    let mut response = transfer(connection, "/api/backup/download")
        .await?
        .json(&json!({"includeLogs": include_logs, "password": password}))
        .send()
        .await
        .map_err(|_| "无法从远端服务器下载备份")?;
    if !response.status().is_success() {
        return transport::json_body(response).await;
    }
    if response
        .headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        != Some("application/octet-stream")
    {
        return Err("服务器没有返回加密备份文件".into());
    }
    let length = response.content_length();
    if length.is_some_and(|len| len > MAX_BACKUP_BYTES) {
        return Err("备份文件过大".into());
    }
    let metadata = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|h| serde_json::from_slice::<Vec<Value>>(h.as_bytes()).ok())
            .unwrap_or_default()
    };
    let (tables, keys) = (metadata("x-backup-tables"), metadata("x-backup-keys"));
    // 同目录暂存，断线、取消或切换服务器都不会覆盖原文件；收齐之后才一次替换。
    let (file, temporary) = tempfile::NamedTempFile::new_in(path.parent().ok_or("保存路径无效")?)
        .map_err(|e| e.to_string())?
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut size = 0u64;
    while let Some(block) = response
        .chunk()
        .await
        .map_err(|_| "备份传输中断，原文件未更改")?
    {
        store::check(Some(connection))?;
        size += block.len() as u64;
        if size > MAX_BACKUP_BYTES {
            return Err("备份文件过大".into());
        }
        file.write_all(&block).await.map_err(|e| e.to_string())?;
    }
    if size == 0 || length.is_some_and(|n| n != size) {
        return Err("备份未传输完整，原文件未更改".into());
    }
    file.sync_all().await.map_err(|e| e.to_string())?;
    drop(file);
    store::check(Some(connection))?;
    temporary.persist(path).map_err(|e| e.to_string())?;
    Ok(
        json!({"file": path.to_string_lossy(), "bytes": size, "tables": tables, "includedKeys": keys, "encrypted": true, "saved": true}),
    )
}

pub async fn upload(connection: &str, path: &Path, password: String) -> Result<Value, String> {
    let metadata = tokio::fs::metadata(path).await.map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_BACKUP_BYTES {
        return Err("请选择有效的备份文件".into());
    }
    let form = Form::new()
        .text("password", password)
        .file("backup", path)
        .await
        .map_err(|e| e.to_string())?;
    let response = transfer(connection, "/api/backup/upload")
        .await?
        .multipart(form)
        .send()
        .await
        .map_err(|_| "无法确认恢复结果，请查看当前服务器的恢复进度")?;
    let result = transport::json_body(response).await;
    store::check(Some(connection))?;
    result
}
