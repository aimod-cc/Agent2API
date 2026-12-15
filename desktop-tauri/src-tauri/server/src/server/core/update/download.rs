use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::server::logging;

use super::{
    assert_downloadable, integrity, safe_file_name, website, Task, UpdateError,
    UpdateManager, MAX_INSTALLER_BYTES, USER_AGENT,
};

impl UpdateManager {
    pub fn get_progress(&self) -> Value {
        self.lock()
            .task
            .clone()
            .map(|task| task.to_json())
            .unwrap_or(Value::Null)
    }

    pub fn cancel_download(&self) -> Value {
        let flag = {
            let mut guard = self.lock();
            let Some(task) = guard.task.as_mut().filter(|task| task.active) else {
                return serde_json::json!({ "canceled": false });
            };
            task.canceled = true;
            guard.cancel_flag.clone()
        };
        if let Some(flag) = flag {
            flag.store(true, Ordering::SeqCst);
        }
        serde_json::json!({ "canceled": true })
    }

    pub fn start_download(&self, url: &str, name: &str) -> Result<Value, UpdateError> {
        self.start_download_inner(url, name, false)
    }

    pub(super) fn start_download_inner(&self, url: &str, name: &str, systemd: bool) -> Result<Value, UpdateError> {
        if !systemd && self.lock().service_update_active {
            return Err(UpdateError::with_status(409, "服务端一键更新正在进行，不能另起下载"));
        }
        if let Some(task) = self.lock().task.clone().filter(|task| task.active) {
            return Ok(task.to_json());
        }
        let target = assert_downloadable(url)?;
        let fallback = target
            .path_segments()
            .and_then(|mut parts| parts.next_back())
            .unwrap_or("");
        let filename = safe_file_name(if name.is_empty() { fallback } else { name });
        let directory = self.download_dir();
        std::fs::create_dir_all(&directory)
            .map_err(|error| UpdateError::new(format!("创建下载目录失败: {error}")))?;
        let path = directory.join(&filename);
        let cancel = Arc::new(AtomicBool::new(false));
        let snapshot = {
            let mut guard = self.lock();
            if !systemd && guard.service_update_active {
                return Err(UpdateError::with_status(409, "服务端一键更新正在进行，不能另起下载"));
            }
            if let Some(task) = guard.task.as_ref().filter(|task| task.active) {
                return Ok(task.to_json());
            }
            let task = Task {
                active: true,
                done: false,
                canceled: false,
                error: None,
                filename,
                source_url: target.as_str().to_string(),
                path: None,
                received: 0,
                total: 0,
                preparing: true,
            };
            let snapshot = task.to_json();
            guard.task = Some(task);
            guard.cancel_flag = Some(cancel.clone());
            snapshot
        };
        let service = self.clone();
        crate::spawn_task(async move {
            service.run_download(target, path, cancel).await;
        });
        Ok(snapshot)
    }

    async fn run_download(&self, target: url::Url, path: PathBuf, cancel: Arc<AtomicBool>) {
        let partial = path.with_file_name(format!(
            "{}.part",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        let outcome = tokio::select! {
            outcome = self.download_verified(&target, &partial, &cancel) => outcome,
            _ = wait_cancel(&cancel) => Ok(0),
        };
        let canceled = cancel.load(Ordering::SeqCst);
        let outcome = if outcome.is_ok() && !canceled {
            match tokio::fs::rename(&partial, &path).await {
                Ok(()) => outcome,
                Err(error) => Err(UpdateError::new(format!("保存校验后的安装包失败: {error}"))),
            }
        } else {
            outcome
        };
        if outcome.is_err() || canceled {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        {
            let mut guard = self.lock();
            if let Some(task) = guard.task.as_mut() {
                task.active = false;
                task.preparing = false;
                task.path = None;
                if !canceled {
                    match &outcome {
                        Ok(size) => {
                            task.done = true;
                            task.received = *size;
                            task.total = *size;
                            task.path = Some(path.to_string_lossy().to_string());
                        }
                        Err(error) => task.error = Some(error.message.clone()),
                    }
                }
            }
        }
        if canceled {
            logging::log("[Update]", "下载已取消");
        } else {
            match outcome {
                Ok(size) => logging::log(
                    "[Update]",
                    &format!(
                        "✅ 安装包已就绪: {}（{:.1} MB）",
                        path.display(),
                        size as f64 / 1024.0 / 1024.0
                    ),
                ),
                Err(error) => logging::log("[Update]", &format!("❌ {}", error.message)),
            }
        }
    }

    async fn download_verified(
        &self,
        target: &url::Url,
        path: &PathBuf,
        cancel: &Arc<AtomicBool>,
    ) -> Result<u64, UpdateError> {
        if integrity::cached_for_url(target.as_str()).is_none() {
            self.restore_cached_digests(super::CURRENT_VERSION);
        }
        let expected = integrity::trusted_digest(target.as_str()).await
            .ok_or_else(|| UpdateError::new("未取得官网安装包校验值，已拒绝下载，请重新检查更新"))?;
        let headers = vec![
            ("User-Agent".to_string(), USER_AGENT.to_string()),
            ("Accept".to_string(), "application/octet-stream".to_string()),
        ];
        if cancel.load(Ordering::SeqCst) { return Ok(0); }
        if let Some(task) = self.lock().task.as_mut() {
            task.preparing = false;
            task.received = 0;
            task.total = 0;
        }
        let response = website::request(target.as_str(), &headers, None).await?;
        if response.status().as_u16() != 200 {
            return Err(UpdateError::new(format!("下载失败：官网返回 HTTP {}", response.status().as_u16())));
        }
        logging::log("[Update]", &format!("开始下载 {}（Agent2API 官网）", path.file_name().unwrap_or_default().to_string_lossy()));
        self.write_response(response, path, &expected, cancel).await
    }

    async fn write_response(
        &self,
        response: reqwest::Response,
        path: &PathBuf,
        expected: &(String, u64),
        cancel: &Arc<AtomicBool>,
    ) -> Result<u64, UpdateError> {
        let declared = response.content_length().unwrap_or(0);
        let expected_size = expected.1;
        let total = if expected_size > 0 {
            expected_size
        } else {
            declared
        };
        if total > MAX_INSTALLER_BYTES || declared > MAX_INSTALLER_BYTES {
            return Err(UpdateError::new("安装包超过体积上限，已中止"));
        }
        {
            let mut guard = self.lock();
            if let Some(task) = guard.task.as_mut() {
                task.received = 0;
                task.total = total;
            }
        }
        let mut file = tokio::fs::File::create(path)
            .await
            .map_err(|error| UpdateError::new(format!("创建下载文件失败: {error}")))?;
        let mut stream = response.bytes_stream();
        let mut received = 0u64;
        let mut hasher = Sha256::new();
        while let Some(chunk) = tokio::select! {
            item = tokio::time::timeout(Duration::from_secs(30), stream.next()) => {
                item.map_err(|_| UpdateError::new("下载长时间没有数据，请重新下载"))?
            }
            _ = wait_cancel(cancel) => return Ok(received),
        } {
            let chunk = chunk.map_err(|error| UpdateError::new(format!("下载中断: {error}")))?;
            received += chunk.len() as u64;
            if received > MAX_INSTALLER_BYTES {
                return Err(UpdateError::new("安装包超过体积上限"));
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|error| UpdateError::new(format!("写入安装包失败: {error}")))?;
            let mut guard = self.lock();
            if let Some(task) = guard.task.as_mut() {
                task.received = received;
            }
        }
        file.flush()
            .await
            .map_err(|error| UpdateError::new(format!("写入安装包失败: {error}")))?;
        if received == 0
            || (declared > 0 && received != declared)
            || (expected_size > 0 && received != expected_size)
        {
            return Err(UpdateError::new("安装包不完整，已拒绝使用"));
        }
        if format!("{:x}", hasher.finalize()) != expected.0 {
            return Err(UpdateError::new("安装包 SHA-256 与可信发布校验值不一致，已拒绝使用"));
        }
        Ok(received)
    }
}

async fn wait_cancel(flag: &Arc<AtomicBool>) {
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
