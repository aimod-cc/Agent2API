//! Persistent, account-scoped media bytes owned by the host process.
//!
//! The database stores opaque metadata; bytes live below the database directory.
//! Provider code never supplies a filesystem path. Every lookup is scoped through
//! the owning provider task and account, and only sealed resources can be read.
use super::{provider_media_tasks::Store as TaskStore, Db};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};

const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_VIDEO_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Hard per-provider/account ceiling for committed media bytes (writing + sealed).
const MAX_ACCOUNT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_APPEND_BYTES: usize = 1024 * 1024;
const MAX_READ_BYTES: usize = 1024 * 1024;

/// One process-wide lock coordinates independently constructed Store handles.
fn media_lock() -> &'static Mutex<()> {
    static LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Usage {
    pub used_bytes: u64,
    pub quota_bytes: u64,
    pub asset_count: u64,
    pub writing_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Asset {
    pub resource_id: String,
    pub task_id: String,
    pub provider_id: String,
    pub account_id: String,
    pub media_kind: String,
    pub mime_type: String,
    pub state: String,
    pub byte_length: Option<u64>,
    pub sha256: Option<String>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

#[derive(Clone)]
pub struct Store {
    db: Db,
    root: Arc<PathBuf>,
}

impl Store {
    pub fn new(db: Db) -> Result<Self, String> {
        let parent = db.file().parent().ok_or("数据库目录不可用")?;
        let root = parent.join("media-assets");
        fs::create_dir_all(&root).map_err(|e| format!("创建媒体存储目录失败: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("设置媒体存储目录权限失败: {e}"))?;
        }
        Ok(Self { db, root: Arc::new(root) })
    }

    fn path(&self, key: &str, sealed: bool) -> Result<PathBuf, String> {
        if key.len() != 36 || !key.starts_with("asset_")
            || !key[6..].bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("媒体存储键无效".into());
        }
        Ok(self.root.join(format!("{key}.{}", if sealed { "blob" } else { "part" })))
    }

    /// Allocate an empty private file and a task-owned metadata row.
    pub fn begin(&self, provider: &str, account: &str, task_id: &str, kind: &str,
        mime: &str, now: i64, expires_at: Option<i64>) -> Result<Asset, String> {
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let max = match (kind, mime) {
            ("image", "image/png" | "image/jpeg" | "image/webp") => MAX_IMAGE_BYTES,
            ("video", "video/mp4" | "video/webm") => MAX_VIDEO_BYTES,
            _ => return Err("媒体类型或 MIME 不受支持".into()),
        };
        if expires_at.is_some_and(|expiry| expiry <= now) {
            return Err("媒体资源过期时间必须晚于创建时间".into());
        }
        let task = TaskStore::new(self.db.clone()).get(provider, account, task_id)?
            .ok_or("媒体任务不存在或无权访问")?;
        if task.media_kind != kind { return Err("媒体资源类型与任务不一致".into()); }

        let resource_id = crate::server::core::protocol::random_id("asset");
        let mut random = [0u8; 15];
        getrandom::getrandom(&mut random).map_err(|_| "无法生成媒体存储键")?;
        let storage_key = format!("asset_{}", random.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let part = self.path(&storage_key, false)?;
        OpenOptions::new().write(true).create_new(true).open(&part)
            .map_err(|e| format!("创建媒体文件失败: {e}"))?;
        let result = match self.db.with_mut(|conn| {
            conn.execute(
                "INSERT INTO provider_media_resources
                 (resource_id,task_id,media_kind,mime_type,state,storage_key,max_bytes,created_at,updated_at,expires_at)
                 VALUES (?1,?2,?3,?4,'writing',?5,?6,?7,?7,?8)",
                params![resource_id, task_id, kind, mime, storage_key, max as i64, now, expires_at],
            ).map_err(|e| e.to_string())
        }) {
            Some(result) => result,
            None => { let _ = fs::remove_file(part); return Err("媒体资源数据库暂不可用".into()); }
        };
        if let Err(error) = result {
            let _ = fs::remove_file(part);
            return Err(error);
        }
        self.get(provider, account, &resource_id)?.ok_or_else(|| "媒体资源写入后无法读取".to_string())
    }

    /// Return the current account-scoped storage ledger for management surfaces.
    /// The same accounting rules are used by append(): writing bytes reserve their
    /// committed offset and sealed resources count their immutable byte_length.
    pub fn usage(&self, provider: &str, account: &str) -> Result<Usage, String> {
        self.db.with(|conn| conn.query_row(
            "SELECT
                COALESCE(SUM(CASE
                    WHEN r.state='writing' THEN r.next_offset
                    WHEN r.state='sealed' THEN COALESCE(r.byte_length,0)
                    ELSE 0 END),0),
                COUNT(*),
                COALESCE(SUM(CASE WHEN r.state='writing' THEN 1 ELSE 0 END),0)
             FROM provider_media_resources r
             JOIN provider_media_tasks t ON t.task_id=r.task_id
             WHERE t.provider_id=?1 AND t.account_id=?2
               AND (r.expires_at IS NULL OR r.expires_at > ?3)",
            params![provider, account, now_ms()],
            |row| Ok(Usage {
                used_bytes: row.get::<_,i64>(0)?.max(0) as u64,
                quota_bytes: MAX_ACCOUNT_BYTES,
                asset_count: row.get::<_,i64>(1)?.max(0) as u64,
                writing_count: row.get::<_,i64>(2)?.max(0) as u64,
            }),
        ).map_err(|e| e.to_string()))
            .ok_or_else(|| "媒体资源数据库暂不可用".to_string())?
    }

    /// Append exactly at the caller's expected offset. A retry with a stale offset
    /// is rejected; the file is truncated back to the committed offset first.
    pub fn append(&self, provider: &str, account: &str, resource_id: &str,
        expected_offset: u64, bytes: &[u8]) -> Result<u64, String> {
        if bytes.is_empty() || bytes.len() > MAX_APPEND_BYTES {
            return Err("媒体分片大小无效".into());
        }
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let row = scoped_row(&tx, provider, account, resource_id)?
                .ok_or("媒体资源不存在或无权访问")?;
            if row.state != "writing" || row.next_offset != expected_offset {
                return Err("媒体资源偏移冲突或资源已封存".into());
            }
            let next = expected_offset.checked_add(bytes.len() as u64).ok_or("媒体资源长度溢出")?;
            // Enforce an account-scoped quota at the same serialized write boundary.
            // Writing assets reserve their committed bytes; sealed assets count their
            // immutable byte_length. Expired assets do not consume quota.
            let used: i64 = tx.query_row(
                "SELECT COALESCE(SUM(CASE
                    WHEN r.state='writing' THEN r.next_offset
                    WHEN r.state='sealed' THEN COALESCE(r.byte_length,0)
                    ELSE 0 END),0)
                 FROM provider_media_resources r
                 JOIN provider_media_tasks t ON t.task_id=r.task_id
                 WHERE t.provider_id=?1 AND t.account_id=?2
                   AND (r.expires_at IS NULL OR r.expires_at > ?3)",
                params![provider, account, now_ms()],
                |record| record.get(0),
            ).map_err(|e| e.to_string())?;
            if (used.max(0) as u64).saturating_add(bytes.len() as u64) > MAX_ACCOUNT_BYTES {
                return Err("账号媒体存储空间已达到 8 GiB 上限".into());
            }
            if next > row.max_bytes { return Err("媒体资源超过大小限制".into()); }
            let path = self.path(&row.storage_key, false)?;
            let mut file = OpenOptions::new().read(true).write(true).open(&path)
                .map_err(|e| format!("打开媒体文件失败: {e}"))?;
            file.set_len(expected_offset).map_err(|e| format!("恢复媒体分片边界失败: {e}"))?;
            file.seek(SeekFrom::Start(expected_offset)).map_err(|e| e.to_string())?;
            file.write_all(bytes).map_err(|e| format!("写入媒体分片失败: {e}"))?;
            file.sync_data().map_err(|e| format!("同步媒体分片失败: {e}"))?;
            tx.execute(
                "UPDATE provider_media_resources SET next_offset=?1,revision=revision+1,updated_at=?2
                 WHERE resource_id=?3 AND state='writing' AND next_offset=?4",
                params![next as i64, now_ms(), resource_id, expected_offset as i64],
            ).map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(next)
        }).ok_or("媒体资源数据库暂不可用")?
    }

    /// Seal only when file length matches the committed offset; persist SHA-256
    /// and atomically rename the private staging file to its immutable blob name.
    pub fn seal(&self, provider: &str, account: &str, resource_id: &str) -> Result<Asset, String> {
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let result = self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let row = scoped_row(&tx, provider, account, resource_id)?
                .ok_or("媒体资源不存在或无权访问")?;
            if row.state != "writing" || row.next_offset == 0 {
                return Err("媒体资源为空或已封存".into());
            }
            let part = self.path(&row.storage_key, false)?;
            let blob = self.path(&row.storage_key, true)?;
            // A previous process may have stopped after the rename but before
            // the SQLite commit. In that state the row is still "writing" while
            // the immutable blob already exists; finish that seal instead of
            // failing forever with a missing .part file.
            let source = match (part.exists(), blob.exists()) {
                (true, false) => part.clone(),
                (false, true) => blob.clone(),
                (true, true) => return Err("媒体资源同时存在临时文件和封存文件".into()),
                (false, false) => return Err("媒体资源文件丢失，无法封存".into()),
            };
            let mut file = File::open(&source).map_err(|e| format!("打开媒体文件失败: {e}"))?;
            if file.metadata().map_err(|e| e.to_string())?.len() != row.next_offset {
                return Err("媒体文件长度与已提交偏移不一致".into());
            }
            let mut hasher = Sha256::new();
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
                if count == 0 { break; }
                hasher.update(&buffer[..count]);
            }
            let digest = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
            let mut renamed = false;
            if source == part {
                fs::rename(&part, &blob).map_err(|e| format!("封存媒体文件失败: {e}"))?;
                renamed = true;
            }
            let update = tx.execute(
                "UPDATE provider_media_resources SET state='sealed',byte_length=next_offset,sha256=?1,
                 revision=revision+1,updated_at=?2 WHERE resource_id=?3 AND state='writing'",
                params![digest, now_ms(), resource_id],
            );
            if let Err(error) = update {
                if renamed { let _ = fs::rename(&blob, &part); }
                return Err(error.to_string());
            }
            tx.commit().map_err(|e| {
                if renamed { let _ = fs::rename(&blob, &part); }
                e.to_string()
            })?;
            Ok(())
        }).ok_or("媒体资源数据库暂不可用")?;
        result?;
        self.get(provider, account, resource_id)?.ok_or_else(|| "封存后媒体资源无法读取".to_string())
    }

    /// Seal an output and publish its task completion in one SQLite transaction.
    /// The file rename is rolled back if the database commit fails. A cancellation
    /// that wins the transaction prevents both publication and completion.
    pub fn seal_and_complete(&self, provider: &str, account: &str, resource_id: &str) -> Result<Asset, String> {
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let result = self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let row = scoped_row(&tx, provider, account, resource_id)?
                .ok_or("媒体资源不存在或无权访问")?;
            let task: (String, bool, i64, Option<String>) = tx.query_row(
                "SELECT status,cancel_requested,revision,resource_id FROM provider_media_tasks
                 WHERE task_id=(SELECT task_id FROM provider_media_resources WHERE resource_id=?1)
                   AND provider_id=?2 AND account_id=?3",
                params![resource_id, provider, account],
                |record| Ok((record.get(0)?, record.get(1)?, record.get(2)?, record.get(3)?)),
            ).map_err(|error| error.to_string())?;
            if task.0 == "completed" && task.3.as_deref() == Some(resource_id) && row.state == "sealed" {
                tx.commit().map_err(|e| e.to_string())?;
                return Ok(false);
            }
            if task.1 || !matches!(task.0.as_str(), "queued" | "processing") {
                return Err("媒体任务已取消或进入终态，不能发布输出资源".into());
            }
            let mut renamed = false;
            if row.state == "writing" {
                if row.next_offset == 0 {
                    return Err("媒体资源为空，不能封存".into());
                }
                let part = self.path(&row.storage_key, false)?;
                let blob = self.path(&row.storage_key, true)?;
                // A process may stop after the filesystem rename but before SQLite
                // commits. In that case the row is still "writing" while the blob
                // already exists; validate and finish that interrupted seal.
                let source = match (part.exists(), blob.exists()) {
                    (true, false) => part.clone(),
                    (false, true) => blob.clone(),
                    (true, true) => return Err("媒体资源同时存在临时文件和封存文件".into()),
                    (false, false) => return Err("媒体资源文件丢失，无法封存".into()),
                };
                let mut file = File::open(&source).map_err(|e| format!("打开媒体文件失败: {e}"))?;
                if file.metadata().map_err(|e| e.to_string())?.len() != row.next_offset {
                    return Err("媒体文件长度与已提交偏移不一致".into());
                }
                let mut hasher = Sha256::new();
                let mut buffer = [0u8; 64 * 1024];
                loop {
                    let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
                    if count == 0 { break; }
                    hasher.update(&buffer[..count]);
                }
                let digest = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
                if source == part {
                    fs::rename(&part, &blob).map_err(|e| format!("封存媒体文件失败: {e}"))?;
                    renamed = true;
                }
                if let Err(error) = tx.execute(
                    "UPDATE provider_media_resources SET state='sealed',byte_length=next_offset,sha256=?1,
                     revision=revision+1,updated_at=?2 WHERE resource_id=?3 AND state='writing'",
                    params![digest, now_ms(), resource_id],
                ) {
                    let _ = fs::rename(&blob, &part);
                    return Err(error.to_string());
                }
            } else if row.state != "sealed" {
                return Err("媒体资源状态不允许封存".into());
            }
            let changed = match tx.execute(
                "UPDATE provider_media_tasks SET status='completed',resource_id=?1,
                 error_code=NULL,error_message=NULL,revision=revision+1,updated_at=?2
                 WHERE task_id=(SELECT task_id FROM provider_media_resources WHERE resource_id=?1)
                   AND provider_id=?3 AND account_id=?4 AND revision=?5
                   AND status IN ('queued','processing') AND cancel_requested=0",
                params![resource_id, now_ms(), provider, account, task.2],
            ) {
                Ok(changed) => changed,
                Err(error) => {
                    if renamed {
                        let _ = fs::rename(self.path(&row.storage_key, true)?, self.path(&row.storage_key, false)?);
                    }
                    return Err(error.to_string());
                }
            };
            if changed != 1 {
                if renamed {
                    let _ = fs::rename(self.path(&row.storage_key, true)?, self.path(&row.storage_key, false)?);
                }
                return Err("媒体任务版本冲突或已请求取消，输出未发布".into());
            }
            if let Err(error) = tx.commit() {
                if renamed {
                    let _ = fs::rename(self.path(&row.storage_key, true)?, self.path(&row.storage_key, false)?);
                }
                return Err(error.to_string());
            }
            Ok(renamed)
        }).ok_or("媒体资源数据库暂不可用")?;
        result?;
        self.get(provider, account, resource_id)?.ok_or_else(|| "完成后媒体资源无法读取".to_string())
    }

    pub fn get(&self, provider: &str, account: &str, resource_id: &str) -> Result<Option<Asset>, String> {
        self.db.with(|conn| conn.query_row(
            "SELECT r.resource_id,r.task_id,t.provider_id,t.account_id,r.media_kind,r.mime_type,
                    r.state,r.byte_length,r.sha256,r.created_at,r.expires_at
             FROM provider_media_resources r JOIN provider_media_tasks t ON t.task_id=r.task_id
             WHERE r.resource_id=?1 AND t.provider_id=?2 AND t.account_id=?3
               AND (r.expires_at IS NULL OR r.expires_at > ?4)",
            params![resource_id, provider, account, now_ms()], row_to_asset,
        ).optional().map_err(|e| e.to_string()))
            .ok_or("媒体资源数据库暂不可用")?
    }

    /// Read a bounded byte range; no caller-controlled path is accepted.
    pub fn read_range(&self, provider: &str, account: &str, resource_id: &str,
        offset: u64, length: usize) -> Result<(Asset, Vec<u8>), String> {
        if length == 0 || length > MAX_READ_BYTES { return Err("媒体读取范围无效".into()); }
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let asset = self.get(provider, account, resource_id)?.ok_or("媒体资源不存在或无权访问")?;
        if asset.state != "sealed" { return Err("媒体资源尚未封存".into()); }
        let row = self.db.with(|conn| conn.query_row(
            "SELECT storage_key,byte_length FROM provider_media_resources r
             JOIN provider_media_tasks t ON t.task_id=r.task_id
             WHERE r.resource_id=?1 AND t.provider_id=?2 AND t.account_id=?3 AND r.state='sealed'",
            params![resource_id, provider, account],
            |row| Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?)),
        ).optional().map_err(|e| e.to_string())).ok_or("媒体资源数据库暂不可用")??
            .ok_or("媒体资源不存在或无权访问")?;
        let total = row.1.max(0) as u64;
        if offset > total { return Err("媒体读取偏移超出文件范围".into()); }
        let take = (total - offset).min(length as u64) as usize;
        let path = self.path(&row.0, true)?;
        let mut file = File::open(path).map_err(|e| format!("读取媒体文件失败: {e}"))?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let mut data = vec![0; take];
        file.read_exact(&mut data).map_err(|e| format!("媒体文件读取不完整: {e}"))?;
        Ok((asset, data))
    }

    /// List a bounded newest-first page for one provider/account. The composite cursor includes the
    /// resource ID so equal-millisecond creation times cannot be skipped.
    pub fn list(&self, provider: &str, account: &str, limit: usize,
        before: Option<i64>, before_id: Option<&str>) -> Result<Vec<Asset>, String> {
        if limit == 0 || limit > 201 || before_id.is_some_and(|id| id.is_empty() || id.len() > 128) {
            return Err("媒体列表分页参数无效".into());
        }
        if before.is_none() && before_id.is_some() {
            return Err("媒体列表游标缺少时间戳".into());
        }
        self.db.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT r.resource_id,r.task_id,t.provider_id,t.account_id,r.media_kind,r.mime_type,
                        r.state,r.byte_length,r.sha256,r.created_at,r.expires_at
                 FROM provider_media_resources r JOIN provider_media_tasks t ON t.task_id=r.task_id
                 WHERE t.provider_id=?1 AND t.account_id=?2
                   AND (?3 IS NULL OR r.created_at < ?3 OR (r.created_at = ?3 AND (?4 IS NULL OR r.resource_id < ?4)))
                   AND (r.expires_at IS NULL OR r.expires_at > ?6)
                 ORDER BY r.created_at DESC,r.resource_id DESC LIMIT ?5"
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![provider, account, before, before_id, limit as i64, now_ms()], row_to_asset)
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体资源数据库暂不可用".to_string())?
    }

    /// Remove expired resources in bounded batches. Task history is retained,
    /// but the output pointer is cleared before bytes are unlinked.
    pub fn prune_expired(&self, now: i64, limit: usize) -> Result<usize, String> {
        if limit == 0 || limit > 1000 { return Err("媒体清理批量大小无效".into()); }
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let removed = self.db.with_mut(|conn| -> Result<Vec<String>, String> {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let keys = {
                let mut statement = tx.prepare(
                    "SELECT storage_key FROM provider_media_resources
                     WHERE expires_at IS NOT NULL AND expires_at <= ?1
                     ORDER BY expires_at ASC LIMIT ?2"
                ).map_err(|e| e.to_string())?;
                let rows = statement.query_map(params![now, limit as i64], |row| row.get::<_,String>(0))
                    .map_err(|e| e.to_string())?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())?
            };
            for key in &keys {
                tx.execute("UPDATE provider_media_tasks SET resource_id=NULL,revision=revision+1,updated_at=?1 WHERE resource_id=(SELECT resource_id FROM provider_media_resources WHERE storage_key=?2)",
                    params![now,key]).map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM provider_media_resources WHERE storage_key=?1",[key])
                    .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(keys)
        }).ok_or_else(|| "媒体资源数据库暂不可用".to_string())??;
        let count = removed.len();
        for key in removed {
            let _ = fs::remove_file(self.path(&key, false)?);
            let _ = fs::remove_file(self.path(&key, true)?);
        }
        Ok(count)
    }

    /// Abandon stale, unsealed uploads left behind by a crashed provider call.
    /// The updated_at watermark is refreshed on every append, so active uploads are
    /// not reclaimed. Task history is retained and non-terminal tasks become failed.
    pub fn prune_stale_writing(&self, now: i64, stale_before: i64, limit: usize) -> Result<usize, String> {
        if limit == 0 || limit > 1000 || stale_before > now {
            return Err("媒体未完成上传清理参数无效".into());
        }
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let removed = self.db.with_mut(|conn| -> Result<Vec<String>, String> {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let rows = {
                let mut statement = tx.prepare(
                    "SELECT resource_id,task_id,storage_key FROM provider_media_resources
                     WHERE state='writing' AND (
                       updated_at <= ?1 OR EXISTS (
                         SELECT 1 FROM provider_media_tasks t
                         WHERE t.task_id=provider_media_resources.task_id
                           AND t.status IN ('completed','failed','canceled')
                       )
                     )
                     ORDER BY updated_at ASC,resource_id ASC LIMIT ?2"
                ).map_err(|e| e.to_string())?;
                let rows = statement.query_map(params![stale_before, limit as i64], |row| {
                    Ok((row.get::<_,String>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?))
                }).map_err(|e| e.to_string())?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())?
            };
            for (resource_id, task_id, _) in &rows {
                tx.execute(
                    "UPDATE provider_media_tasks SET
                     resource_id=CASE WHEN resource_id=?3 THEN NULL ELSE resource_id END,
                     status=CASE WHEN status IN ('queued','processing','cancel_pending') THEN 'failed' ELSE status END,
                     error_code=CASE WHEN status IN ('queued','processing','cancel_pending') THEN 'media_upload_abandoned' ELSE error_code END,
                     error_message=CASE WHEN status IN ('queued','processing','cancel_pending') THEN '媒体上传超过 24 小时未完成，已清理' ELSE error_message END,
                     revision=revision+1,updated_at=?1
                     WHERE task_id=?2",
                    params![now, task_id, resource_id],
                ).map_err(|e| e.to_string())?;
                tx.execute(
                    "DELETE FROM provider_media_resources WHERE resource_id=?1 AND state='writing'",
                    [resource_id],
                ).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(rows.into_iter().map(|(_,_,key)| key).collect())
        }).ok_or_else(|| "媒体资源数据库暂不可用".to_string())??;
        let count = removed.len();
        for key in removed {
            let _ = fs::remove_file(self.path(&key, false)?);
            let _ = fs::remove_file(self.path(&key, true)?);
        }
        Ok(count)
    }


    /// Reclaim sealed bytes left behind when a task became terminal before its
    /// resource pointer could be committed (for example, cancellation racing
    /// with the final seal). A 24-hour grace period avoids racing a live worker.
    /// Completed tasks and resources still referenced by any task are preserved.
    pub fn prune_unreferenced_sealed(&self, now: i64, stale_before: i64, limit: usize) -> Result<usize, String> {
        if limit == 0 || limit > 1000 || stale_before > now {
            return Err("媒体孤立封存资源清理参数无效".into());
        }
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let removed = self.db.with_mut(|conn| -> Result<Vec<String>, String> {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let keys = {
                let mut statement = tx.prepare(
                    "SELECT r.resource_id,r.storage_key
                     FROM provider_media_resources r
                     JOIN provider_media_tasks t ON t.task_id=r.task_id
                     WHERE r.state='sealed'
                       AND r.updated_at <= ?1
                       AND t.status IN ('failed','canceled')
                       AND (t.resource_id IS NULL OR t.resource_id != r.resource_id)
                     ORDER BY r.updated_at ASC,r.resource_id ASC LIMIT ?2"
                ).map_err(|e| e.to_string())?;
                let rows = statement.query_map(params![stale_before, limit as i64], |row| {
                    Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?))
                }).map_err(|e| e.to_string())?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())?
            };
            for (resource_id, _) in &keys {
                tx.execute(
                    "DELETE FROM provider_media_resources
                     WHERE resource_id=?1 AND state='sealed'
                       AND EXISTS (
                         SELECT 1 FROM provider_media_tasks t
                         WHERE t.task_id=provider_media_resources.task_id
                           AND t.status IN ('failed','canceled')
                           AND (t.resource_id IS NULL OR t.resource_id != provider_media_resources.resource_id)
                       )",
                    [resource_id],
                ).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(keys.into_iter().map(|(_,key)| key).collect())
        }).ok_or_else(|| "媒体资源数据库暂不可用".to_string())??;
        let count = removed.len();
        for key in removed {
            let _ = fs::remove_file(self.path(&key, false)?);
            let _ = fs::remove_file(self.path(&key, true)?);
        }
        Ok(count)
    }

    /// Reconcile the private directory after a crash. Rows are authoritative:
    /// files without a database resource row are safe to unlink.
    pub fn cleanup_orphans(&self) -> Result<usize, String> {
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let known = self.db.with(|conn| {
            let mut statement = conn.prepare("SELECT storage_key FROM provider_media_resources")
                .map_err(|e| e.to_string())?;
            let rows = statement.query_map([], |row| row.get::<_,String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()
                .map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体资源数据库暂不可用".to_string())??;
        let mut removed = 0usize;
        for entry in fs::read_dir(self.root.as_ref()).map_err(|e| format!("扫描媒体目录失败: {e}"))? {
            let entry = entry.map_err(|e| e.to_string())?;
            // symlink_metadata never follows a link. Check again here rather than
            // relying only on DirEntry::file_type, so the age check cannot inspect a
            // link target if an entry is replaced between directory enumeration and
            // metadata lookup.
            let metadata = entry.path().symlink_metadata().map_err(|e| e.to_string())?;
            if !metadata.file_type().is_file() { continue; }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue; };
            let key = name.strip_suffix(".part").or_else(|| name.strip_suffix(".blob"));
            if let Some(key) = key {
                // Only names emitted by begin() belong to this store. A stale
                // operator file that merely ends in .part/.blob is not ours to delete.
                if key.len() != 36 || !key.starts_with("asset_")
                    || !key[6..].bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    continue;
                }
                if !known.contains(key) {
                    // Cross-process startup may be between file creation and row commit.
                    // Only remove orphan candidates older than 24 hours.
                    let stale = metadata.modified().ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age >= std::time::Duration::from_secs(24 * 60 * 60));
                    if stale {
                        // remove_file unlinks the directory entry; it does not follow
                        // a symlink if one is substituted after the metadata check.
                        fs::remove_file(entry.path()).map_err(|e| format!("清理孤立媒体文件失败: {e}"))?;
                        removed += 1;
                    }
                }
            }
        }
        Ok(removed)
    }

    /// Discard incomplete uploads for one non-terminal task before retrying a
    /// provider chunk transfer. Unlike public delete(), this does not fail the
    /// task or touch a sealed resource.
    pub fn discard_writing_for_task(
        &self, provider: &str, account: &str, task_id: &str,
    ) -> Result<usize, String> {
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let removed = self.db.with_mut(|conn| -> Result<Vec<(String, String)>, String> {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let mut statement = tx.prepare(
                "SELECT r.resource_id,r.storage_key
                 FROM provider_media_resources r
                 JOIN provider_media_tasks t ON t.task_id=r.task_id
                 WHERE r.task_id=?1 AND t.provider_id=?2 AND t.account_id=?3
                   AND r.state='writing' AND t.status IN ('queued','processing','cancel_pending')",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![task_id,provider,account], |row| {
                Ok((row.get::<_,String>(0)?, row.get::<_,String>(1)?))
            }).map_err(|e| e.to_string())?;
            let found = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())?;
            drop(statement);
            for (resource_id, _) in &found {
                tx.execute(
                    "UPDATE provider_media_tasks SET resource_id=NULL,revision=revision+1,updated_at=?1
                     WHERE task_id=?2 AND provider_id=?3 AND account_id=?4 AND resource_id=?5",
                    params![now_ms(),task_id,provider,account,resource_id],
                ).map_err(|e| e.to_string())?;
                tx.execute(
                    "DELETE FROM provider_media_resources WHERE resource_id=?1 AND state='writing'",
                    [resource_id],
                ).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(found)
        }).ok_or("媒体资源数据库暂不可用")??;
        let count = removed.len();
        for (_, key) in removed {
            let _ = fs::remove_file(self.path(&key, false)?);
        }
        Ok(count)
    }

    /// Delete only the caller's resource. The completed task record remains as
    /// an audit entry, but its now-removed output reference is cleared.
    pub fn delete(&self, provider: &str, account: &str, resource_id: &str) -> Result<bool, String> {
        let _guard = media_lock().lock().map_err(|_| "媒体存储正忙")?;
        let key = self.db.with_mut(|conn| -> Result<Option<String>, String> {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let row: Option<(String, String)> = tx.query_row(
                "SELECT r.storage_key,r.task_id FROM provider_media_resources r JOIN provider_media_tasks t ON t.task_id=r.task_id
                 WHERE r.resource_id=?1 AND t.provider_id=?2 AND t.account_id=?3",
                params![resource_id,provider,account], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(|e| e.to_string())?;
            let Some((key, task_id)) = row else { tx.commit().map_err(|e| e.to_string())?; return Ok(None); };
            let now = now_ms();
            tx.execute(
                "UPDATE provider_media_tasks SET
                    resource_id=NULL,
                    status=CASE WHEN status IN ('queued','processing','cancel_pending') THEN 'failed' ELSE status END,
                    error_code=CASE WHEN status IN ('queued','processing','cancel_pending') THEN 'media_asset_deleted' ELSE error_code END,
                    error_message=CASE WHEN status IN ('queued','processing','cancel_pending') THEN '媒体输出资源已被删除' ELSE error_message END,
                    revision=revision+1,updated_at=?1
                 WHERE task_id=?2 AND provider_id=?3 AND account_id=?4",
                params![now,task_id,provider,account],
            ).map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM provider_media_resources WHERE resource_id=?1",[resource_id])
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(Some(key))
        }).ok_or("媒体资源数据库暂不可用")??;
        if let Some(key) = key {
            let _ = fs::remove_file(self.path(&key, false)?);
            let _ = fs::remove_file(self.path(&key, true)?);
            Ok(true)
        } else { Ok(false) }
    }
}

struct ResourceRow { storage_key: String, state: String, next_offset: u64, max_bytes: u64 }
fn scoped_row(conn: &rusqlite::Connection, provider: &str, account: &str, id: &str)
    -> Result<Option<ResourceRow>, String> {
    conn.query_row(
        "SELECT r.storage_key,r.state,r.next_offset,r.max_bytes FROM provider_media_resources r
         JOIN provider_media_tasks t ON t.task_id=r.task_id
         WHERE r.resource_id=?1 AND t.provider_id=?2 AND t.account_id=?3",
        params![id,provider,account],
        |row| Ok(ResourceRow { storage_key:row.get(0)?,state:row.get(1)?,
            next_offset:row.get::<_,i64>(2)?.max(0) as u64,max_bytes:row.get::<_,i64>(3)?.max(0) as u64 }),
    ).optional().map_err(|e| e.to_string())
}
fn row_to_asset(row: &rusqlite::Row<'_>) -> rusqlite::Result<Asset> {
    Ok(Asset { resource_id:row.get(0)?,task_id:row.get(1)?,provider_id:row.get(2)?,account_id:row.get(3)?,
        media_kind:row.get(4)?,mime_type:row.get(5)?,state:row.get(6)?,
        byte_length:row.get::<_,Option<i64>>(7)?.map(|v|v.max(0) as u64),sha256:row.get(8)?,
        created_at:row.get(9)?,expires_at:row.get(10)? })
}
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::test_temp::TempDb;

    #[test]
    fn seal_and_complete_recovers_filesystem_rename_after_restart() {
        use super::super::provider_media_tasks::Status;
        let (db, _guard) = TempDb::open("media-assets-atomic-seal-recovery");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let created = tasks.create(super::super::provider_media_tasks::Create {
            task_id: "task-atomic-seal-recovery".into(),
            provider_id: "muse".into(),
            account_id: "account-a".into(),
            media_kind: "video".into(),
            request_json: "{}".into(),
            request_digest: "atomic-seal-recovery".into(),
            idempotency_key: None,
            api_key_id: None,
            now,
            expires_at: None,
        }).unwrap();
        let processing = tasks.advance("muse", "account-a", &created.task_id, created.revision,
            Status::Processing, None, None, None, None, now + 1).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin("muse", "account-a", &created.task_id,
            "video", "video/mp4", now + 2, None).unwrap();
        let bytes = b"\0\0\0\x18ftypisom-atomic-recovery";
        store.append("muse", "account-a", &asset.resource_id, 0, bytes).unwrap();

        // Simulate process death after rename but before the SQLite transaction commits.
        let key = store.db.with(|conn| conn.query_row(
            "SELECT storage_key FROM provider_media_resources WHERE resource_id=?1",
            [&asset.resource_id], |row| row.get::<_, String>(0),
        )).unwrap().unwrap();
        fs::rename(store.path(&key, false).unwrap(), store.path(&key, true).unwrap()).unwrap();

        let sealed = store.seal_and_complete("muse", "account-a", &asset.resource_id).unwrap();
        assert_eq!(sealed.state, "sealed");
        assert_eq!(sealed.byte_length, Some(bytes.len() as u64));
        // Retrying after a lost response must be safe and return the same sealed asset.
        let retried = store.seal_and_complete("muse", "account-a", &asset.resource_id).unwrap();
        assert_eq!(retried.resource_id, sealed.resource_id);
        assert_eq!(retried.sha256, sealed.sha256);
        let completed = tasks.get("muse", "account-a", &created.task_id).unwrap().unwrap();
        assert_eq!(completed.status, Status::Completed);
        assert_eq!(completed.resource_id.as_deref(), Some(asset.resource_id.as_str()));
        let (_, read) = store.read_range("muse", "account-a", &asset.resource_id, 0, 64).unwrap();
        assert_eq!(read, bytes);
        assert!(completed.revision > processing.revision);
    }

    #[test]
    fn seal_recovers_filesystem_rename_after_interrupted_commit() {
        let (db, _guard) = TempDb::open("media-assets-seal-rename-recovery");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let created = tasks.create(super::super::provider_media_tasks::Create {
            task_id: "task-seal-rename-recovery".into(),
            provider_id: "muse".into(),
            account_id: "account-a".into(),
            media_kind: "image".into(),
            request_json: "{}".into(),
            request_digest: "seal-rename-recovery".into(),
            idempotency_key: None,
            api_key_id: None,
            now,
            expires_at: None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin("muse", "account-a", &created.task_id,
            "image", "image/png", now + 1, None).unwrap();
        let bytes = b"partial-image-bytes";
        store.append("muse", "account-a", &asset.resource_id, 0, bytes).unwrap();

        // Simulate a crash between the filesystem rename and the SQLite commit.
        let key = store.db.with(|conn| conn.query_row(
            "SELECT storage_key FROM provider_media_resources WHERE resource_id=?1",
            [&asset.resource_id], |row| row.get::<_, String>(0),
        )).unwrap().unwrap();
        fs::rename(store.path(&key, false).unwrap(), store.path(&key, true).unwrap()).unwrap();

        let sealed = store.seal("muse", "account-a", &asset.resource_id).unwrap();
        assert_eq!(sealed.state, "sealed");
        assert_eq!(sealed.byte_length, Some(bytes.len() as u64));
        assert!(sealed.sha256.is_some_and(|digest| digest.len() == 64));
        let (_, read) = store.read_range("muse", "account-a", &asset.resource_id, 0, 1024).unwrap();
        assert_eq!(read, bytes);
        // A repeated seal after a lost response must be harmless.
        let retried = store.seal("muse", "account-a", &asset.resource_id);
        assert!(retried.is_err(), "a sealed resource must not be resealed");
    }

    #[test]
    fn cancel_winning_before_asset_seal_prevents_output_publication() {
        use super::super::provider_media_tasks::Status;
        let (db, _guard) = TempDb::open("media-assets-cancel-before-seal");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let queued = tasks.create(super::super::provider_media_tasks::Create {
            task_id: "task-cancel-before-seal".into(),
            provider_id: "muse".into(),
            account_id: "account-a".into(),
            media_kind: "video".into(),
            request_json: "{}".into(),
            request_digest: "cancel-before-seal".into(),
            idempotency_key: None,
            api_key_id: None,
            now,
            expires_at: None,
        }).unwrap();
        let processing = tasks.advance("muse", "account-a", &queued.task_id, queued.revision,
            Status::Processing, Some("fake-upstream-cancel".into()), None, None, None, now + 1).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin("muse", "account-a", &queued.task_id,
            "video", "video/mp4", now + 2, None).unwrap();
        let bytes = b"\0\0\0\x18ftypisom-cancel";
        store.append("muse", "account-a", &asset.resource_id, 0, bytes).unwrap();

        let canceled = tasks.request_cancel("muse", "account-a", &queued.task_id, now + 3).unwrap();
        assert_eq!(canceled.status, Status::CancelPending);
        assert!(store.seal_and_complete("muse", "account-a", &asset.resource_id).is_err());

        let after = tasks.get("muse", "account-a", &queued.task_id).unwrap().unwrap();
        assert_eq!(after.status, Status::CancelPending);
        assert!(after.cancel_requested);
        assert!(after.resource_id.is_none());
        let resource = store.get("muse", "account-a", &asset.resource_id).unwrap().unwrap();
        assert_eq!(resource.state, "writing");
        assert!(after.revision > processing.revision);
    }

    #[test]
    fn concurrent_cancel_and_asset_seal_publish_exactly_one_terminal_outcome() {
        use super::super::provider_media_tasks::Status;
        use std::sync::{Arc, Barrier};
        use std::thread;

        let (db, _guard) = TempDb::open("media-assets-cancel-seal-race");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let queued = tasks.create(super::super::provider_media_tasks::Create {
            task_id: "task-cancel-seal-race".into(),
            provider_id: "muse".into(),
            account_id: "account-a".into(),
            media_kind: "video".into(),
            request_json: "{}".into(),
            request_digest: "cancel-seal-race".into(),
            idempotency_key: None,
            api_key_id: None,
            now,
            expires_at: None,
        }).unwrap();
        tasks.advance("muse", "account-a", &queued.task_id, queued.revision,
            Status::Processing, Some("fake-upstream-race".into()), None, None, None, now + 1).unwrap();

        let store = Store::new(db).unwrap();
        let asset = store.begin("muse", "account-a", &queued.task_id,
            "video", "video/mp4", now + 2, None).unwrap();
        let bytes = b"\0\0\0\x18ftypisom-cancel-seal-race";
        store.append("muse", "account-a", &asset.resource_id, 0, bytes).unwrap();

        let barrier = Arc::new(Barrier::new(3));
        let seal_store = store.clone();
        let seal_barrier = barrier.clone();
        let resource_id = asset.resource_id.clone();
        let seal = thread::spawn(move || {
            seal_barrier.wait();
            seal_store.seal_and_complete("muse", "account-a", &resource_id)
        });

        let cancel_tasks = tasks.clone();
        let cancel_barrier = barrier.clone();
        let task_id = queued.task_id.clone();
        let cancel = thread::spawn(move || {
            cancel_barrier.wait();
            cancel_tasks.request_cancel("muse", "account-a", &task_id, now + 3)
        });

        barrier.wait();
        let seal_result = seal.join().expect("seal thread must not panic");
        let cancel_result = cancel.join().expect("cancel thread must not panic");
        let final_task = tasks.get("muse", "account-a", &queued.task_id).unwrap().unwrap();
        let final_asset = store.get("muse", "account-a", &asset.resource_id).unwrap().unwrap();

        match final_task.status {
            Status::Completed => {
                assert!(seal_result.is_ok(), "successful publication must return the sealed asset");
                assert_eq!(cancel_result.unwrap().status, Status::Completed);
                assert!(!final_task.cancel_requested);
                assert_eq!(final_task.resource_id.as_deref(), Some(asset.resource_id.as_str()));
                assert_eq!(final_asset.state, "sealed");
                let (_, downloaded) = store.read_range(
                    "muse", "account-a", &asset.resource_id, 0, 1024,
                ).unwrap();
                assert_eq!(downloaded, bytes);
            }
            Status::CancelPending => {
                assert!(seal_result.is_err(), "a winning cancellation must block publication");
                assert_eq!(cancel_result.unwrap().status, Status::CancelPending);
                assert!(final_task.cancel_requested);
                assert!(final_task.resource_id.is_none());
                assert_eq!(final_asset.state, "writing");
                assert!(store.read_range(
                    "muse", "account-a", &asset.resource_id, 0, 1024,
                ).is_err(), "unsealed canceled output must never be downloadable");
            }
            status => panic!("unexpected terminal outcome for cancel/seal race: {status:?}"),
        }
    }

    #[test]
    fn lists_prunes_expired_and_preserves_fresh_orphans() {
        let (db, _guard) = TempDb::open("media-assets-cleanup");
        let now = now_ms();
        let expires_at = now.saturating_add(60 * 60 * 1_000);
        let task = TaskStore::new(db.clone()).create(super::super::provider_media_tasks::Create {
            task_id:"task-expiry".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"expiry".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:Some(expires_at),
        }).unwrap();
        let store = Store::new(db).unwrap();
        store.begin("muse","account-a",&task.task_id,"image","image/png",now,Some(expires_at)).unwrap();
        let asset = store.db.with(|conn| conn.query_row(
            "SELECT resource_id FROM provider_media_resources WHERE task_id=?1",[&task.task_id],|r|r.get::<_,String>(0)
        )).unwrap().unwrap();
        store.append("muse","account-a",&asset,0,b"image").unwrap();
        store.seal("muse","account-a",&asset).unwrap();
        let listed = store.list("muse","account-a",20,None,None).unwrap();
        assert_eq!(listed.len(),1);
        assert!(store.list("muse","account-a",20,None,Some("asset_cursor")).is_err());
        assert!(store.list("muse","account-a",20,Some(listed[0].created_at),Some(&listed[0].resource_id)).unwrap().is_empty());
        assert!(store.list("muse","other-account",20,None,None).unwrap().is_empty());
        assert_eq!(store.prune_expired(expires_at,10).unwrap(),1);
        assert!(store.list("muse","account-a",20,None,None).unwrap().is_empty());

        let orphan = store.root.join(format!("asset_{}.part", "a".repeat(30)));
        fs::write(&orphan,b"orphan").unwrap();
        assert_eq!(store.cleanup_orphans().unwrap(),0);
        assert!(orphan.exists());
    }

    #[test]
    fn composite_cursor_keeps_same_millisecond_assets_across_pages() {
        let (db, _guard) = TempDb::open("media-assets-composite-cursor");
        let store = Store::new(db.clone()).unwrap();
        let tasks = TaskStore::new(db);
        let now = now_ms();
        for index in 0..3 {
            let task_id = format!("task-same-ms-{index}");
            let task = tasks.create(super::super::provider_media_tasks::Create {
                task_id: task_id.clone(), provider_id: "muse".into(), account_id: "account-a".into(),
                media_kind: "image".into(), request_json: "{}".into(),
                request_digest: format!("same-ms-{index}"), idempotency_key: None,
                api_key_id: None, now, expires_at: None,
            }).unwrap();
            store.begin("muse", "account-a", &task.task_id, "image", "image/png", now, None).unwrap();
            let asset_id = store.db.with(|conn| conn.query_row(
                "SELECT resource_id FROM provider_media_resources WHERE task_id=?1",
                [&task.task_id], |row| row.get::<_, String>(0),
            )).unwrap().unwrap();
            store.append("muse", "account-a", &asset_id, 0, b"image").unwrap();
            store.seal("muse", "account-a", &asset_id).unwrap();
        }

        let first = store.list("muse", "account-a", 2, None, None).unwrap();
        assert_eq!(first.len(), 2);
        let last = first.last().unwrap();
        let second = store.list("muse", "account-a", 2, Some(last.created_at), Some(&last.resource_id)).unwrap();
        assert_eq!(second.len(), 1);
        assert!(second[0].created_at == now);
        assert!(first.iter().all(|asset| asset.created_at == now));
        assert_ne!(first[0].resource_id, first[1].resource_id);
        assert_ne!(first[1].resource_id, second[0].resource_id);
    }

    #[test]
    fn prunes_stale_writing_assets_and_fails_nonterminal_tasks() {
        let (db, _guard) = TempDb::open("media-assets-stale-writing");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let task = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"task-stale-writing".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"stale-writing".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin("muse","account-a",&task.task_id,"image","image/png",now,None).unwrap();
        store.append("muse","account-a",&asset.resource_id,0,b"partial").unwrap();
        let active_task = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"task-active-writing".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"active-writing".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let active = store.begin("muse","account-a",&active_task.task_id,"image","image/png",now,None).unwrap();
        store.append("muse","account-a",&active.resource_id,0,b"still active").unwrap();
        let stale_before = now.saturating_sub(1);
        store.db.with_mut(|conn| conn.execute(
            "UPDATE provider_media_resources SET updated_at=?1 WHERE resource_id=?2",
            params![now.saturating_sub(2),asset.resource_id],
        )).unwrap().unwrap();
        assert_eq!(store.prune_stale_writing(now,stale_before,1000).unwrap(),1);
        assert!(store.get("muse","account-a",&asset.resource_id).unwrap().is_none());
        assert_eq!(store.get("muse","account-a",&active.resource_id).unwrap().unwrap().state,"writing");
        let updated = tasks.get("muse","account-a",&task.task_id).unwrap().unwrap();
        assert_eq!(updated.status, super::super::provider_media_tasks::Status::Failed);
        assert_eq!(updated.error_code.as_deref(), Some("media_upload_abandoned"));
        assert!(updated.resource_id.is_none());
    }

    #[test]
    fn terminal_task_partial_asset_is_pruned_without_waiting_24_hours() {
        let (db, _guard) = TempDb::open("media-assets-terminal-writing");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let task = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"task-terminal-writing".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"video".into(),request_json:"{}".into(),request_digest:"terminal-writing".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin("muse","account-a",&task.task_id,"video","video/mp4",now,None).unwrap();
        tasks.advance("muse","account-a",&task.task_id,task.revision,
            super::super::provider_media_tasks::Status::Failed,None,None,
            Some("worker_interrupted"),Some("worker stopped"),now+1).unwrap();

        assert_eq!(store.prune_stale_writing(now+2, now.saturating_sub(24*60*60*1000), 1000).unwrap(),1);
        assert!(store.get("muse","account-a",&asset.resource_id).unwrap().is_none());
        let terminal = tasks.get("muse","account-a",&task.task_id).unwrap().unwrap();
        assert_eq!(terminal.status, super::super::provider_media_tasks::Status::Failed);
        assert_eq!(terminal.error_code.as_deref(), Some("worker_interrupted"));
    }


    #[test]
    fn prunes_only_old_unreferenced_sealed_assets_of_terminal_tasks() {
        use super::super::provider_media_tasks::Status;
        let (db, _guard) = TempDb::open("media-assets-sealed-orphans");
        let tasks = TaskStore::new(db.clone());
        let store = Store::new(db).unwrap();
        let now = now_ms();
        let make_sealed = |task_id: &str| {
            let created = tasks.create(super::super::provider_media_tasks::Create {
                task_id:task_id.into(),provider_id:"muse".into(),account_id:"account-a".into(),
                media_kind:"video".into(),request_json:"{}".into(),request_digest:task_id.into(),
                idempotency_key:None,api_key_id:None,now,expires_at:None,
            }).unwrap();
            let processing = tasks.advance("muse","account-a",task_id,created.revision,
                Status::Processing,None,None,None,None,now+1).unwrap();
            let asset = store.begin("muse","account-a",task_id,"video","video/mp4",now+2,None).unwrap();
            store.append("muse","account-a",&asset.resource_id,0,b"\0\0\0\x18ftypisom").unwrap();
            let sealed = store.seal("muse","account-a",&asset.resource_id).unwrap();
            (processing,sealed)
        };

        let (_cancel_processing,canceled_asset) = make_sealed("sealed-canceled");
        let cancel_pending = tasks.request_cancel("muse","account-a","sealed-canceled",now+3).unwrap();
        assert_eq!(cancel_pending.status,Status::CancelPending);
        tasks.advance("muse","account-a","sealed-canceled",cancel_pending.revision,
            Status::Canceled,None,None,None,None,now+4).unwrap();

        let (failed_processing,failed_asset) = make_sealed("sealed-failed");
        tasks.advance("muse","account-a","sealed-failed",failed_processing.revision,
            Status::Failed,None,None,Some("test_failure"),Some("test"),now+4).unwrap();

        let (completed_processing,completed_asset) = make_sealed("sealed-completed");
        tasks.advance("muse","account-a","sealed-completed",completed_processing.revision,
            Status::Completed,None,Some(&completed_asset.resource_id),None,None,now+4).unwrap();

        let (_active_processing,active_asset) = make_sealed("sealed-processing");
        let (_fresh_processing,fresh_asset) = make_sealed("sealed-fresh-canceled");
        let fresh_pending = tasks.request_cancel("muse","account-a","sealed-fresh-canceled",now+3).unwrap();
        tasks.advance("muse","account-a","sealed-fresh-canceled",fresh_pending.revision,
            Status::Canceled,None,None,None,None,now+4).unwrap();

        let old = now.saturating_sub(48*60*60*1000);
        for asset in [&canceled_asset,&failed_asset,&completed_asset,&active_asset] {
            store.db.with_mut(|conn| conn.execute(
                "UPDATE provider_media_resources SET updated_at=?1 WHERE resource_id=?2",
                params![old,asset.resource_id],
            )).unwrap().unwrap();
        }
        let stale_before = now.saturating_sub(24*60*60*1000);
        assert_eq!(store.prune_unreferenced_sealed(now,stale_before,1000).unwrap(),2);
        assert!(store.get("muse","account-a",&canceled_asset.resource_id).unwrap().is_none());
        assert!(store.get("muse","account-a",&failed_asset.resource_id).unwrap().is_none());
        assert!(store.get("muse","account-a",&completed_asset.resource_id).unwrap().is_some());
        assert!(store.get("muse","account-a",&active_asset.resource_id).unwrap().is_some());
        assert!(store.get("muse","account-a",&fresh_asset.resource_id).unwrap().is_some());
        assert_eq!(tasks.get("muse","account-a","sealed-completed").unwrap().unwrap().status,Status::Completed);
        assert_eq!(tasks.get("muse","account-a","sealed-processing").unwrap().unwrap().status,Status::Processing);
        assert_eq!(tasks.get("muse","account-a","sealed-fresh-canceled").unwrap().unwrap().status,Status::Canceled);
    }

    #[test]
    fn deleting_unsealed_asset_marks_its_task_failed() {
        let (db, _guard) = TempDb::open("media-assets-delete-writing");
        let tasks = TaskStore::new(db.clone());
        let task = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"task-writing".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"writing".into(),
            idempotency_key:None, api_key_id:None,now:10,expires_at:None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin("muse","account-a",&task.task_id,"image","image/png",11,None).unwrap();
        assert!(store.delete("muse","account-a",&asset.resource_id).unwrap());
        let updated = tasks.get("muse","account-a",&task.task_id).unwrap().unwrap();
        assert_eq!(updated.status, super::super::provider_media_tasks::Status::Failed);
        assert_eq!(updated.error_code.as_deref(), Some("media_asset_deleted"));
        assert!(updated.resource_id.is_none());
    }

    #[test]
    fn discard_writing_for_task_is_scoped_and_keeps_task_active() {
        use super::super::provider_media_tasks::Status;
        let (db, _guard) = TempDb::open("media-assets-discard-task-writing");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let make_processing = |task_id: &str, account_id: &str| {
            let created = tasks.create(super::super::provider_media_tasks::Create {
                task_id: task_id.into(), provider_id: "fake".into(), account_id: account_id.into(),
                media_kind: "video".into(), request_json: "{}".into(),
                request_digest: task_id.into(), idempotency_key: None, api_key_id: None,
                now, expires_at: None,
            }).unwrap();
            let upstream_id = format!("upstream-{task_id}");
            tasks.advance("fake", account_id, task_id, created.revision, Status::Processing,
                Some(upstream_id.as_str()), None, None, None, now + 1).unwrap()
        };
        let task_a = make_processing("partial-a", "account-a");
        let task_b = make_processing("partial-b", "account-b");
        let store = Store::new(db).unwrap();
        let asset_a = store.begin("fake", "account-a", &task_a.task_id, "video", "video/mp4", now + 2, None).unwrap();
        let asset_b = store.begin("fake", "account-b", &task_b.task_id, "video", "video/mp4", now + 2, None).unwrap();
        store.append("fake", "account-a", &asset_a.resource_id, 0, b"partial-a").unwrap();
        store.append("fake", "account-b", &asset_b.resource_id, 0, b"partial-b").unwrap();
        tasks.advance("fake", "account-a", &task_a.task_id, task_a.revision, Status::Processing,
            None, Some(&asset_a.resource_id), None, None, now + 3).unwrap();
        tasks.advance("fake", "account-b", &task_b.task_id, task_b.revision, Status::Processing,
            None, Some(&asset_b.resource_id), None, None, now + 3).unwrap();

        assert_eq!(store.discard_writing_for_task("fake", "account-a", &task_a.task_id).unwrap(), 1);
        assert!(store.get("fake", "account-a", &asset_a.resource_id).unwrap().is_none());
        assert_eq!(store.get("fake", "account-b", &asset_b.resource_id).unwrap().unwrap().state, "writing");
        let still_active = tasks.get("fake", "account-a", &task_a.task_id).unwrap().unwrap();
        assert_eq!(still_active.status, Status::Processing);
        assert!(still_active.resource_id.is_none());
    }

    #[test]
    fn usage_reports_only_current_account_unexpired_media() {
        let (db, _guard) = TempDb::open("media-assets-usage");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let task_a = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"usage-a".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"usage-a".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let task_b = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"usage-b".into(),provider_id:"muse".into(),account_id:"account-b".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"usage-b".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let a = store.begin("muse","account-a",&task_a.task_id,"image","image/png",now,None).unwrap();
        let b = store.begin("muse","account-b",&task_b.task_id,"image","image/png",now,None).unwrap();
        store.append("muse","account-a",&a.resource_id,0,b"12345").unwrap();
        store.append("muse","account-b",&b.resource_id,0,b"123456789").unwrap();

        let usage_a = store.usage("muse","account-a").unwrap();
        assert_eq!(usage_a.used_bytes,5);
        assert_eq!(usage_a.asset_count,1);
        assert_eq!(usage_a.writing_count,1);
        assert_eq!(usage_a.quota_bytes,MAX_ACCOUNT_BYTES);
        let usage_b = store.usage("muse","account-b").unwrap();
        assert_eq!(usage_b.used_bytes,9);
        assert_eq!(usage_b.asset_count,1);
    }

    #[test]
    fn account_media_quota_is_enforced_without_affecting_other_accounts() {
        let (db, _guard) = TempDb::open("media-assets-account-quota");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let task_a = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"quota-a".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"video".into(),request_json:"{}".into(),request_digest:"quota-a".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let task_b = tasks.create(super::super::provider_media_tasks::Create {
            task_id:"quota-b".into(),provider_id:"muse".into(),account_id:"account-b".into(),
            media_kind:"video".into(),request_json:"{}".into(),request_digest:"quota-b".into(),
            idempotency_key:None, api_key_id:None,now,expires_at:None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let asset_a = store.begin("muse","account-a",&task_a.task_id,"video","video/mp4",now,None).unwrap();
        let asset_b = store.begin("muse","account-b",&task_b.task_id,"video","video/mp4",now,None).unwrap();

        // Simulate an account with an already-full committed media ledger without
        // allocating multi-gigabyte test files. The quota check must run before IO.
        store.db.with_mut(|conn| conn.execute(
            "UPDATE provider_media_resources SET next_offset=?1 WHERE resource_id=?2",
            params![MAX_ACCOUNT_BYTES as i64,asset_a.resource_id],
        )).unwrap().unwrap();
        assert!(store.append("muse","account-a",&asset_a.resource_id,MAX_ACCOUNT_BYTES,b"x")
            .unwrap_err().contains("8 GiB"));
        assert_eq!(store.append("muse","account-b",&asset_b.resource_id,0,b"x").unwrap(),1);
    }

    #[test]
    fn stores_sealed_bytes_and_enforces_account_scope() {
        let (db, _guard) = TempDb::open("media-assets");
        let task = TaskStore::new(db.clone()).create(super::super::provider_media_tasks::Create {
            task_id:"task-media".into(),provider_id:"muse".into(),account_id:"account-a".into(),
            media_kind:"image".into(),request_json:"{}".into(),request_digest:"d".into(),
            idempotency_key:None, api_key_id:None,now:1,expires_at:None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        store.begin("muse","account-a",&task.task_id,"image","image/png",2,None).unwrap();
        let asset = store.db.with(|conn| conn.query_row(
            "SELECT resource_id FROM provider_media_resources WHERE task_id=?1",[&task.task_id],|r|r.get::<_,String>(0)
        )).unwrap().unwrap();
        assert_eq!(store.append("muse","account-a",&asset,0,b"png-bytes").unwrap(),9);
        let sealed = store.seal("muse","account-a",&asset).unwrap();
        assert_eq!(sealed.state,"sealed");
        let task_store = TaskStore::new(store.db.clone());
        task_store.advance("muse","account-a",&task.task_id,task.revision,
            super::super::provider_media_tasks::Status::Completed,None,Some(&asset),None,None,3).unwrap();
        assert!(store.get("muse","account-b",&asset).unwrap().is_none());
        let (metadata, bytes) = store.read_range("muse","account-a",&asset,2,4).unwrap();
        assert_eq!(metadata.sha256.unwrap().len(),64);
        assert_eq!(bytes,b"g-by");
        assert!(store.delete("muse","account-b",&asset).is_err() || !store.delete("muse","account-b",&asset).unwrap());
        assert!(store.delete("muse","account-a",&asset).unwrap());
        assert!(store.get("muse","account-a",&asset).unwrap().is_none());
        let completed_task = TaskStore::new(store.db.clone()).get("muse","account-a",&task.task_id).unwrap().unwrap();
        assert_eq!(completed_task.status, super::super::provider_media_tasks::Status::Completed);
        assert!(completed_task.resource_id.is_none());
    }
    #[test]
    fn orphan_cleanup_removes_only_stale_untracked_asset_files() {
        let (db, _guard) = TempDb::open("media-assets-orphan-reconciliation");
        let now = now_ms();
        let tasks = TaskStore::new(db.clone());
        let task = tasks.create(super::super::provider_media_tasks::Create {
            task_id: "orphan-reconcile-task".into(),
            provider_id: "muse".into(),
            account_id: "account-a".into(),
            media_kind: "image".into(),
            request_json: "{}".into(),
            request_digest: "orphan-reconcile".into(),
            idempotency_key: None,
            api_key_id: None,
            now,
            expires_at: None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let known = store.begin(
            "muse", "account-a", &task.task_id, "image", "image/png", now, None,
        ).unwrap();
        let known_key = store.db.with(|conn| conn.query_row(
            "SELECT storage_key FROM provider_media_resources WHERE resource_id=?1",
            [&known.resource_id], |row| row.get::<_, String>(0),
        )).unwrap().unwrap();
        let known_part = store.path(&known_key, false).unwrap();
        let known_blob = store.path(&known_key, true).unwrap();
        File::create(&known_blob).unwrap();

        let stale_key = "asset_111111111111111111111111111111";
        let stale_part = store.path(stale_key, false).unwrap();
        File::create(&stale_part).unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();

        let fresh_key = "asset_222222222222222222222222222222";
        let fresh_blob = store.path(fresh_key, true).unwrap();
        File::create(&fresh_blob).unwrap();

        let unrelated = store.root.join("operator-notes.txt");
        File::create(&unrelated).unwrap();
        let unrelated_suffix = store.root.join("operator-notes.txt.part");
        File::create(&unrelated_suffix).unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
        let malformed_asset_name = store.root.join("asset_not-a-storage-key.blob");
        File::create(&malformed_asset_name).unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
        let directory = store.root.join("nested");
        fs::create_dir_all(&directory).unwrap();

        assert_eq!(store.cleanup_orphans().unwrap(), 1);
        assert!(!stale_part.exists(), "stale untracked .part files are removed");
        assert!(fresh_blob.exists(), "recent untracked files are retained for the crash window");
        assert!(known_part.exists(), "database-referenced .part files are retained");
        assert!(known_blob.exists(), "database-referenced .blob files are retained");
        assert!(unrelated.exists(), "unrecognized files are ignored");
        assert!(unrelated_suffix.exists(), "arbitrary stale .part files are not owned by the media store");
        assert!(malformed_asset_name.exists(), "malformed asset keys are not owned by the media store");
        assert!(directory.exists(), "directories are not traversed or removed");
    }

    #[test]
    fn cleanup_rejects_unbounded_or_future_cutoffs_without_mutating_assets() {
        let (db, _guard) = TempDb::open("media-assets-cleanup-argument-bounds");
        let tasks = TaskStore::new(db.clone());
        let now = now_ms();
        let task = tasks.create(super::super::provider_media_tasks::Create {
            task_id: "cleanup-bounds-task".into(),
            provider_id: "muse".into(),
            account_id: "account-a".into(),
            media_kind: "image".into(),
            request_json: "{}".into(),
            request_digest: "cleanup-bounds".into(),
            idempotency_key: None,
            api_key_id: None,
            now,
            expires_at: None,
        }).unwrap();
        let store = Store::new(db).unwrap();
        let asset = store.begin(
            "muse", "account-a", &task.task_id, "image", "image/png", now, None,
        ).unwrap();
        store.append("muse", "account-a", &asset.resource_id, 0, b"keep-me").unwrap();

        assert!(store.prune_stale_writing(now, now, 0).is_err());
        assert!(store.prune_stale_writing(now, now, 1001).is_err());
        assert!(store.prune_stale_writing(now, now + 1, 1).is_err());
        assert!(store.prune_unreferenced_sealed(now, now, 0).is_err());
        assert!(store.prune_unreferenced_sealed(now, now, 1001).is_err());
        assert!(store.prune_unreferenced_sealed(now, now + 1, 1).is_err());

        let preserved = store.get("muse", "account-a", &asset.resource_id).unwrap().unwrap();
        assert_eq!(preserved.state, "writing");
        assert_eq!(preserved.byte_length, None);
        assert_eq!(tasks.get("muse", "account-a", &task.task_id).unwrap().unwrap().status,
            super::super::provider_media_tasks::Status::Queued);
    }

    #[cfg(unix)]
    #[test]
    fn orphan_cleanup_never_follows_or_removes_symlinks() {
        let (db, _guard) = TempDb::open("media-assets-orphan-symlink");
        let store = Store::new(db).unwrap();
        let outside = store.root.parent().unwrap().join("media-assets-outside-target");
        File::create(&outside).unwrap().write_all(b"keep-outside").unwrap();

        let link = store.root.join("asset_333333333333333333333333333333.blob");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        assert_eq!(store.cleanup_orphans().unwrap(), 0);
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&outside).unwrap(), b"keep-outside");

        fs::remove_file(&link).unwrap();
        fs::remove_file(&outside).unwrap();
    }

}
