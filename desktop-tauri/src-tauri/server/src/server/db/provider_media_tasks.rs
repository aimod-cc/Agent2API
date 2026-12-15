//! Durable provider-neutral media task records.
//!
//! Task metadata lives in the host database. Provider code may only advance an
//! existing task using its current revision; it cannot replace task identity or
//! account ownership. Media bytes are handled by the separate host resource store.

use super::Db;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    /// 宿主已把任务交给 provider 提交，但上游 ID 尚未可靠落盘。
    Submitting,
    Processing,
    CancelPending,
    Completed,
    Failed,
    Canceled,
}

impl Status {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Submitting => "submitting",
            Self::Processing => "processing",
            Self::CancelPending => "cancel_pending",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    fn terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Canceled)
    }

    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "queued" => Ok(Self::Queued),
            "submitting" => Ok(Self::Submitting),
            "processing" => Ok(Self::Processing),
            "cancel_pending" => Ok(Self::CancelPending),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "canceled" => Ok(Self::Canceled),
            _ => Err("数据库中的媒体任务状态无效".into()),
        }
    }

    fn may_advance_to(&self, next: &Self) -> bool {
        use Status::*;
        match self {
            Queued => matches!(next, Queued | Submitting | Processing | CancelPending | Completed | Failed | Canceled),
            Submitting => matches!(next, Processing | CancelPending | Failed | Canceled),
            Processing => matches!(next, Processing | CancelPending | Completed | Failed | Canceled),
            CancelPending => matches!(next, CancelPending | Completed | Failed | Canceled),
            Completed | Failed | Canceled => self == next,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub task_id: String,
    pub provider_id: String,
    pub account_id: String,
    pub media_kind: String,
    pub status: Status,
    pub request_json: String,
    pub request_digest: String,
    pub idempotency_key: Option<String>,
    pub upstream_task_id: Option<String>,
    pub resource_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub cancel_requested: bool,
    pub poll_attempts: u32,
    pub revision: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub expires_at: Option<i64>,
    /// Stable gateway API Key identity; NULL is reserved for host management tasks.
    #[serde(default)]
    pub api_key_id: Option<String>,
}

pub struct Create {
    pub task_id: String,
    pub provider_id: String,
    pub account_id: String,
    pub media_kind: String,
    pub request_json: String,
    pub request_digest: String,
    pub idempotency_key: Option<String>,
    pub api_key_id: Option<String>,
    pub now: i64,
    pub expires_at: Option<i64>,
}

#[derive(Clone)]
pub struct Store {
    db: Db,
}

impl Store {
    pub fn new(db: Db) -> Self { Self { db } }

    /// Creates once per provider/account for host tasks, and once per provider/media-kind/API-key
    /// for public tasks so account rerouting cannot duplicate a submission. A reused key with a
    /// different normalized request digest is a conflict, never a resubmission.
    pub fn create(&self, input: Create) -> Result<Task, String> {
        if input.task_id.is_empty() || input.task_id.len() > 128
            || input.provider_id.is_empty() || input.provider_id.len() > 128
            || input.account_id.is_empty() || input.account_id.len() > 256
            || !matches!(input.media_kind.as_str(), "image" | "video")
            || input.request_json.len() > 256 * 1024
            || input.request_digest.is_empty() || input.request_digest.len() > 128
            || input.idempotency_key.as_ref().is_some_and(|key|
                key.trim().is_empty() || key != key.trim() || key.len() > 256)
            || input.api_key_id.as_ref().is_some_and(|id|
                id.trim().is_empty() || id != id.trim() || id.len() > 128)
            || input.expires_at.is_some_and(|expires_at| expires_at <= input.now)
        {
            return Err("媒体任务参数无效（过期时间必须晚于创建时间）".into());
        }
        self.db.with_mut(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
            if let Some(key) = input.idempotency_key.as_deref() {
                let existing = if let Some(owner) = input.api_key_id.as_deref() {
                    read_by_api_key_idempotency(&tx, owner, &input.provider_id, &input.media_kind, key)?
                } else {
                    read_by_idempotency(&tx, &input.provider_id, &input.account_id, None, key)?
                };
                if let Some(existing) = existing {
                    if existing.request_digest != input.request_digest {
                        return Err("idempotency key 已用于不同的媒体请求".into());
                    }
                    tx.commit().map_err(|e| e.to_string())?;
                    return Ok(existing);
                }
            }
            tx.execute(
                "INSERT INTO provider_media_tasks
                 (task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                  idempotency_key,created_at,updated_at,expires_at,api_key_id)
                 VALUES (?1,?2,?3,?4,'queued',?5,?6,?7,?8,?8,?9,?10)",
                params![input.task_id, input.provider_id, input.account_id, input.media_kind,
                    input.request_json, input.request_digest, input.idempotency_key, input.now, input.expires_at, input.api_key_id],
            ).map_err(|e| e.to_string())?;
            let task = read_by_id(&tx, &input.task_id)?.ok_or("媒体任务写入后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(task)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    pub fn get(&self, provider: &str, account: &str, task_id: &str) -> Result<Option<Task>, String> {
        self.db.with(|conn| {
            conn.query_row(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks WHERE task_id=?1 AND provider_id=?2 AND account_id=?3",
                params![task_id, provider, account], row_to_task,
            ).optional().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Looks up a public task using the authenticated gateway API Key identity.
    /// Provider/account values are deliberately not accepted from the caller.
    pub fn get_by_api_key(&self, api_key_id: &str, task_id: &str) -> Result<Option<Task>, String> {
        if api_key_id.is_empty() || api_key_id.len() > 128 {
            return Err("网关 API Key 身份无效".into());
        }
        self.db.with(|conn| {
            conn.query_row(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks WHERE task_id=?1 AND api_key_id=?2 AND media_kind='video'",
                params![task_id, api_key_id], row_to_task,
            ).optional().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Resolves an existing public task by API Key + provider + media kind + idempotency key.
    /// This lookup intentionally ignores the currently selected account: retries must return
    /// the original task even if account ordering or health-based routing has changed.
    pub fn get_by_api_key_and_idempotency(
        &self, api_key_id: &str, provider: &str, media_kind: &str, key: &str,
    ) -> Result<Option<Task>, String> {
        if api_key_id.is_empty() || api_key_id.len() > 128
            || provider.is_empty() || provider.len() > 128
            || !matches!(media_kind, "image" | "video")
            || key.is_empty() || key.len() > 256
        {
            return Err("媒体任务幂等查询参数无效".into());
        }
        self.db.with(|conn| {
            conn.query_row(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks
                 WHERE api_key_id=?1 AND provider_id=?2 AND media_kind=?3 AND idempotency_key=?4
                 ORDER BY created_at ASC,task_id ASC LIMIT 1",
                params![api_key_id, provider, media_kind, key], row_to_task,
            ).optional().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Atomically verifies API Key ownership and persists cancellation intent.
    pub fn request_cancel_by_api_key(
        &self, api_key_id: &str, task_id: &str, now: i64,
    ) -> Result<Task, String> {
        if api_key_id.is_empty() || api_key_id.len() > 128 {
            return Err("网关 API Key 身份无效".into());
        }
        self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let current = tx.query_row(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks WHERE task_id=?1 AND api_key_id=?2 AND media_kind='video'",
                params![task_id, api_key_id], row_to_task,
            ).optional().map_err(|e| e.to_string())?
                .ok_or("媒体任务不存在或无权访问")?;
            if current.status.terminal() || current.status == Status::CancelPending {
                tx.commit().map_err(|e| e.to_string())?;
                return Ok(current);
            }
            // Queued tasks have not crossed the dispatch boundary; Submitting
            // tasks may already have an upstream job, so they need confirmation.
            let next_status = if current.status == Status::Queued {
                Status::Canceled
            } else {
                Status::CancelPending
            };
            tx.execute(
                "UPDATE provider_media_tasks SET status=?1,cancel_requested=1,
                 revision=revision+1,updated_at=?2 WHERE task_id=?3 AND api_key_id=?4 AND revision=?5",
                params![next_status.as_str(), now, task_id, api_key_id, current.revision as i64],
            ).map_err(|e| e.to_string())?;
            let updated = read_by_id(&tx, task_id)?.ok_or("媒体任务更新后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(updated)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Lists account-scoped task history newest-first. The composite cursor avoids
    /// skipping tasks created in the same millisecond.
    pub fn list(
        &self, provider: &str, account: &str, limit: usize,
        before: Option<i64>, before_id: Option<&str>,
    ) -> Result<Vec<Task>, String> {
        if limit == 0 || limit > 201
            || before_id.is_some_and(|id| id.is_empty() || id.len() > 128)
            || (before.is_none() && before_id.is_some())
        {
            return Err("媒体任务列表分页参数无效".into());
        }
        self.db.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks
                 WHERE provider_id=?1 AND account_id=?2
                   AND (?3 IS NULL OR created_at < ?3 OR (created_at = ?3 AND (?4 IS NULL OR task_id < ?4)))
                 ORDER BY created_at DESC,task_id DESC LIMIT ?5",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(
                params![provider, account, before, before_id, limit as i64], row_to_task,
            ).map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Records a provider poll result with compare-and-swap. Terminal states
    /// cannot regress, and completion requires a sealed resource for this task.
    pub fn advance(
        &self, provider: &str, account: &str, task_id: &str, expected_revision: u64,
        next: Status, upstream_task_id: Option<&str>, resource_id: Option<&str>,
        error_code: Option<&str>, error_message: Option<&str>, now: i64,
    ) -> Result<Task, String> {
        self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let current = read_scoped(&tx, provider, account, task_id)?
                .ok_or("媒体任务不存在或无权访问")?;
            if current.revision != expected_revision {
                return Err("媒体任务版本冲突，请重新读取".into());
            }
            if current.status.terminal() {
                return Err("媒体任务已进入终态，不能再次更新".into());
            }
            if !current.status.may_advance_to(&next) {
                return Err("媒体任务状态不能回退".into());
            }
            // Cancellation is a durable intent, not merely a revision bump.
            // Even a provider that rereads the newest revision must not publish
            // a late success after cancellation has been requested.
            if (current.cancel_requested || current.status == Status::CancelPending)
                && next == Status::Completed
            {
                return Err("媒体任务已请求取消，不能再标记为完成".into());
            }
            if next == Status::Completed {
                let resource = resource_id.or(current.resource_id.as_deref())
                    .ok_or("媒体任务完成时缺少输出资源")?;
                let sealed: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM provider_media_resources
                     WHERE resource_id=?1 AND task_id=?2 AND state='sealed')",
                    params![resource, task_id], |row| row.get(0),
                ).map_err(|e| e.to_string())?;
                if !sealed { return Err("媒体任务输出资源尚未封存".into()); }
            }
            tx.execute(
                "UPDATE provider_media_tasks SET status=?1,
                 upstream_task_id=COALESCE(?2,upstream_task_id),
                 resource_id=COALESCE(?3,resource_id),error_code=?4,error_message=?5,
                 poll_attempts=poll_attempts+1,revision=revision+1,updated_at=?6
                 WHERE task_id=?7 AND provider_id=?8 AND account_id=?9 AND revision=?10",
                params![next.as_str(), upstream_task_id, resource_id, error_code, error_message,
                    now, task_id, provider, account, expected_revision as i64],
            ).map_err(|e| e.to_string())?;
            let updated = read_by_id(&tx, task_id)?.ok_or("媒体任务更新后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(updated)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Claim a queued task for submission. A crash after this point leaves the
    /// task in `submitting` with no upstream ID; startup recovery must fail it
    /// instead of replaying create (which could produce a duplicate upstream job).
    pub fn mark_submitting(
        &self, provider: &str, account: &str, task_id: &str,
        expected_revision: u64, now: i64,
    ) -> Result<Task, String> {
        self.db.with_mut(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            let changed = tx.execute(
                "UPDATE provider_media_tasks SET status='submitting',revision=revision+1,updated_at=?1
                 WHERE task_id=?2 AND provider_id=?3 AND account_id=?4
                   AND status='queued' AND upstream_task_id IS NULL
                   AND cancel_requested=0 AND revision=?5",
                params![now, task_id, provider, account, expected_revision as i64],
            ).map_err(|e| e.to_string())?;
            if changed != 1 {
                return Err("媒体任务提交声明发生并发冲突".into());
            }
            let updated = read_by_id(&tx, task_id)?.ok_or("媒体任务更新后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(updated)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Release an unconfirmed submission after a retryable provider error.
    /// The CAS prevents a stale worker from resurrecting a canceled or already
    /// bound task; permanent errors use `advance` to a terminal failed state.
    pub fn release_submission(
        &self, provider: &str, account: &str, task_id: &str,
        expected_revision: u64, now: i64,
    ) -> Result<Task, String> {
        self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let changed = tx.execute(
                "UPDATE provider_media_tasks SET status='queued',revision=revision+1,updated_at=?1
                 WHERE task_id=?2 AND provider_id=?3 AND account_id=?4
                   AND status='submitting' AND upstream_task_id IS NULL
                   AND cancel_requested=0 AND revision=?5",
                params![now, task_id, provider, account, expected_revision as i64],
            ).map_err(|e| e.to_string())?;
            if changed != 1 {
                return Err("媒体任务提交回退发生并发冲突".into());
            }
            let updated = read_by_id(&tx, task_id)?.ok_or("媒体任务更新后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(updated)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Persist the result of an upstream create operation exactly once.
    ///
    /// Providers must use the host task ID as their idempotency key when
    /// creating the upstream job. This CAS method prevents concurrent host
    /// workers from attaching different upstream IDs to one task, and makes
    /// replaying the same successful response harmless. It cannot by itself
    /// close the network/DB crash window; that requires provider-side idempotency.
    pub fn record_submission(
        &self, provider: &str, account: &str, task_id: &str,
        expected_revision: u64, upstream_task_id: &str, now: i64,
    ) -> Result<Task, String> {
        if upstream_task_id.trim().is_empty()
            || upstream_task_id != upstream_task_id.trim()
            || upstream_task_id.len() > 512
            || upstream_task_id.chars().any(char::is_control) {
            return Err("上游视频任务 ID 无效".into());
        }
        self.db.with_mut(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            let current = read_scoped(&tx, provider, account, task_id)?
                .ok_or("媒体任务不存在或无权访问")?;

            if let Some(existing) = current.upstream_task_id.as_deref() {
                if existing == upstream_task_id {
                    tx.commit().map_err(|e| e.to_string())?;
                    return Ok(current);
                }
                return Err("媒体任务已绑定不同的上游任务 ID".into());
            }
            if current.revision != expected_revision {
                return Err("媒体任务版本冲突，请重新读取".into());
            }
            if !matches!(current.status, Status::Queued | Status::Submitting) || current.cancel_requested {
                return Err("媒体任务已离开可提交状态".into());
            }

            let changed = tx.execute(
                "UPDATE provider_media_tasks
                 SET status='processing',upstream_task_id=?1,
                     revision=revision+1,updated_at=?2
                 WHERE task_id=?3 AND provider_id=?4 AND account_id=?5
                   AND status IN ('queued','submitting') AND upstream_task_id IS NULL
                   AND cancel_requested=0 AND revision=?6",
                params![upstream_task_id, now, task_id, provider, account, expected_revision as i64],
            ).map_err(|e| e.to_string())?;
            if changed != 1 {
                return Err("媒体任务提交结果发生并发冲突".into());
            }
            let updated = read_by_id(&tx, task_id)?.ok_or("媒体任务更新后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(updated)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Account- and media-kind-scoped recovery lookup for provider workers.
    pub fn list_recoverable_for_account_kind(
        &self, provider: &str, account: &str, media_kind: &str, limit: usize,
    ) -> Result<Vec<Task>, String> {
        if limit == 0 || limit > 1000 || !matches!(media_kind, "image" | "video") {
            return Err("媒体任务恢复列表参数无效".into());
        }
        self.db.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks
                 WHERE provider_id=?1 AND account_id=?2 AND media_kind=?3
                   AND status IN ('queued','submitting','processing','cancel_pending')
                 ORDER BY updated_at ASC LIMIT ?4",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![provider, account, media_kind, limit as i64], row_to_task)
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Lists only non-terminal work for startup recovery. The caller must poll
    /// these stored upstream IDs; it must never replay the create operation.
    pub fn list_recoverable(&self, provider: &str, limit: usize) -> Result<Vec<Task>, String> {
        if limit == 0 || limit > 1000 {
            return Err("媒体任务恢复批量大小无效".into());
        }
        self.db.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks
                 WHERE provider_id=?1 AND status IN ('queued','submitting','processing','cancel_pending')
                 ORDER BY updated_at ASC LIMIT ?2",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![provider, limit as i64], row_to_task)
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Account-scoped startup recovery. A provider runtime must never receive
    /// another account's task IDs through a selected-account invocation.
    pub fn list_recoverable_for_account(
        &self, provider: &str, account: &str, limit: usize,
    ) -> Result<Vec<Task>, String> {
        if limit == 0 || limit > 1000 {
            return Err("媒体任务恢复批量大小无效".into());
        }
        self.db.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                        idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                        cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
                 FROM provider_media_tasks
                 WHERE provider_id=?1 AND account_id=?2
                   AND status IN ('queued','submitting','processing','cancel_pending')
                 ORDER BY updated_at ASC LIMIT ?3",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![provider, account, limit as i64], row_to_task)
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Resolve tasks whose in-process worker was lost during a host restart.
    /// Queued tasks remain queued. A task with an upstream ID is left recoverable
    /// for a provider-specific poller; local browser work is never resubmitted.
    pub fn recover_interrupted(&self, provider: &str, now: i64, limit: usize) -> Result<(usize, usize), String> {
        if limit == 0 || limit > 1000 {
            return Err("媒体任务恢复批量大小无效".into());
        }
        self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let mut statement = tx.prepare(
                "SELECT task_id,status,poll_attempts FROM provider_media_tasks
                 WHERE provider_id=?1 AND status IN ('submitting','processing','cancel_pending') AND upstream_task_id IS NULL
                 ORDER BY updated_at ASC LIMIT ?2",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![provider, limit as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, u32>(2)?))
            }).map_err(|e| e.to_string())?;
            let interrupted = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())?;
            drop(statement);
            let mut failed = 0usize;
            let mut canceled = 0usize;
            for (task_id, status, attempts) in interrupted {
                if status == "cancel_pending" && attempts == 0 {
                    let changed = tx.execute(
                        "UPDATE provider_media_tasks SET status='canceled',revision=revision+1,updated_at=?1
                         WHERE task_id=?2 AND provider_id=?3 AND status='cancel_pending' AND poll_attempts=0 AND upstream_task_id IS NULL",
                        params![now, task_id, provider],
                    ).map_err(|e| e.to_string())?;
                    canceled += changed;
                } else {
                    let changed = tx.execute(
                        "UPDATE provider_media_tasks SET status='failed',error_code='worker_interrupted',
                         error_message='宿主重启后无法确认上游任务状态；为避免重复提交，已终止任务',
                         revision=revision+1,updated_at=?1
                         WHERE task_id=?2 AND provider_id=?3
                           AND status IN ('submitting','processing','cancel_pending') AND upstream_task_id IS NULL",
                        params![now, task_id, provider],
                    ).map_err(|e| e.to_string())?;
                    failed += changed;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok((failed, canceled))
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }

    /// Persist cancellation intent before invoking the provider. The provider
    /// must confirm stopping before the task can become canceled.
    pub fn request_cancel(&self, provider: &str, account: &str, task_id: &str, now: i64) -> Result<Task, String> {
        self.db.with_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let current = read_scoped(&tx, provider, account, task_id)?
                .ok_or("媒体任务不存在或无权访问")?;
            if current.status.terminal() || current.status == Status::CancelPending {
                tx.commit().map_err(|e| e.to_string())?;
                return Ok(current);
            }
            // A queued task has not crossed the dispatch boundary: cancel it
            // immediately so a worker racing to claim it cannot start browser work.
            // Once processing has begun, persist intent and let the provider confirm
            // that the in-flight browser operation has actually stopped.
            // Queued tasks have not crossed the dispatch boundary; Submitting
            // tasks may already have an upstream job, so they need confirmation.
            let next_status = if current.status == Status::Queued {
                Status::Canceled
            } else {
                Status::CancelPending
            };
            tx.execute(
                "UPDATE provider_media_tasks SET status=?1,cancel_requested=1,
                 revision=revision+1,updated_at=?2 WHERE task_id=?3 AND revision=?4",
                params![next_status.as_str(), now, task_id, current.revision as i64],
            ).map_err(|e| e.to_string())?;
            let updated = read_by_id(&tx, task_id)?.ok_or("媒体任务更新后无法读取")?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(updated)
        }).ok_or_else(|| "媒体任务数据库暂不可用".to_string())?
    }
}

fn read_by_id(tx: &Transaction<'_>, id: &str) -> Result<Option<Task>, String> {
    tx.query_row(
        "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
         FROM provider_media_tasks WHERE task_id=?1", [id], row_to_task,
    ).optional().map_err(|e| e.to_string())
}

fn read_scoped(tx: &Transaction<'_>, provider: &str, account: &str, id: &str) -> Result<Option<Task>, String> {
    tx.query_row(
        "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
         FROM provider_media_tasks WHERE task_id=?1 AND provider_id=?2 AND account_id=?3",
        params![id, provider, account], row_to_task,
    ).optional().map_err(|e| e.to_string())
}

fn read_by_api_key_idempotency(
    tx: &Transaction<'_>, api_key_id: &str, provider: &str, media_kind: &str, key: &str,
) -> Result<Option<Task>, String> {
    tx.query_row(
        "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
         FROM provider_media_tasks
         WHERE api_key_id=?1 AND provider_id=?2 AND media_kind=?3 AND idempotency_key=?4
         ORDER BY created_at ASC,task_id ASC LIMIT 1",
        params![api_key_id, provider, media_kind, key], row_to_task,
    ).optional().map_err(|e| e.to_string())
}

fn read_by_idempotency(tx: &Transaction<'_>, provider: &str, account: &str, api_key_id: Option<&str>, key: &str) -> Result<Option<Task>, String> {
    tx.query_row(
        "SELECT task_id,provider_id,account_id,media_kind,status,request_json,request_digest,
                idempotency_key,upstream_task_id,resource_id,error_code,error_message,
                cancel_requested,poll_attempts,revision,created_at,updated_at,expires_at,api_key_id
         FROM provider_media_tasks WHERE provider_id=?1 AND account_id=?2 AND api_key_id IS ?3 AND idempotency_key=?4",
        params![provider, account, api_key_id, key], row_to_task,
    ).optional().map_err(|e| e.to_string())
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let status: String = row.get(4)?;
    Ok(Task {
        task_id: row.get(0)?, provider_id: row.get(1)?, account_id: row.get(2)?,
        media_kind: row.get(3)?, status: Status::parse(&status)
            .map_err(|error| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(std::io::Error::other(error))))?,
        request_json: row.get(5)?, request_digest: row.get(6)?, idempotency_key: row.get(7)?,
        upstream_task_id: row.get(8)?, resource_id: row.get(9)?, error_code: row.get(10)?,
        error_message: row.get(11)?, cancel_requested: row.get::<_, i64>(12)? != 0,
        poll_attempts: row.get::<_, i64>(13)?.max(0) as u32,
        revision: row.get::<_, i64>(14)?.max(0) as u64,
        created_at: row.get(15)?, updated_at: row.get(16)?, expires_at: row.get(17)?,
        api_key_id: row.get(18)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn store() -> Store {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("a2a-media-task-{}-{nonce}.db", std::process::id()));
        Store::new(Db::open(&path).unwrap())
    }

    fn input(task_id: &str, key: Option<&str>, digest: &str) -> Create {
        Create {
            task_id: task_id.into(), provider_id: "muse".into(), account_id: "acct-A".into(),
            media_kind: "video".into(), request_json: r#"{"prompt":"hello"}"#.into(),
            request_digest: digest.into(), idempotency_key: key.map(str::to_string),
            api_key_id: None, now: 100, expires_at: None,
        }
    }

    #[test]
    fn restart_recovery_preserves_upstream_jobs_and_never_requeues_local_work() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!(
            "a2a-media-restart-recovery-{}-{nonce}.db", std::process::id()
        ));

        let queued_id;
        let local_id;
        let cancel_id;
        let upstream_id;
        {
            let store = Store::new(Db::open(&path).unwrap());

            let queued = store.create(input("restart-queued", None, "queued-digest")).unwrap();
            queued_id = queued.task_id.clone();

            let mut other_provider_input = input("restart-other-provider", None, "other-provider-digest");
            other_provider_input.provider_id = "other-provider".into();
            let other_provider = store.create(other_provider_input).unwrap();
            let other_provider_processing = store.advance(
                "other-provider", "acct-A", &other_provider.task_id, other_provider.revision,
                Status::Processing, None, None, None, None, 105,
            ).unwrap();
            assert_eq!(other_provider_processing.status, Status::Processing);

            let local = store.create(input("restart-local", None, "local-digest")).unwrap();
            let local_processing = store.advance(
                "muse", "acct-A", &local.task_id, local.revision,
                Status::Processing, None, None, None, None, 110,
            ).unwrap();
            assert_eq!(local_processing.status, Status::Processing);
            local_id = local.task_id.clone();

            let cancel = store.create(input("restart-cancel-pending", None, "cancel-digest")).unwrap();
            let cancel_processing = store.advance(
                "muse", "acct-A", &cancel.task_id, cancel.revision,
                Status::Processing, None, None, None, None, 115,
            ).unwrap();
            assert_eq!(cancel_processing.status, Status::Processing);
            let cancel_pending = store.request_cancel(
                "muse", "acct-A", &cancel.task_id, 116,
            ).unwrap();
            assert_eq!(cancel_pending.status, Status::CancelPending);
            assert!(cancel_pending.cancel_requested);
            cancel_id = cancel_pending.task_id.clone();

            let upstream = store.create(input("restart-upstream", None, "upstream-digest")).unwrap();
            let submitted = store.record_submission(
                "muse", "acct-A", &upstream.task_id, upstream.revision, "remote-job-42", 120,
            ).unwrap();
            assert_eq!(submitted.upstream_task_id.as_deref(), Some("remote-job-42"));
            upstream_id = upstream.task_id.clone();
        }

        // Reopen the same SQLite file to model a fresh host process.
        let reopened = Store::new(Db::open(&path).unwrap());
        let (failed, canceled) = reopened.recover_interrupted("muse", 200, 100).unwrap();
        assert_eq!((failed, canceled), (2, 0));

        let queued = reopened.get("muse", "acct-A", &queued_id).unwrap().unwrap();
        assert_eq!(queued.status, Status::Queued);

        // Recovery is provider-scoped and must not mutate another provider's work.
        let other_provider = reopened.get(
            "other-provider", "acct-A", "restart-other-provider",
        ).unwrap().unwrap();
        assert_eq!(other_provider.status, Status::Processing);

        let local = reopened.get("muse", "acct-A", &local_id).unwrap().unwrap();
        assert_eq!(local.status, Status::Failed);
        assert_eq!(local.error_code.as_deref(), Some("worker_interrupted"));

        // A cancel request that had already entered processing cannot be
        // reported as confirmed after restart; fail closed instead.
        let cancel = reopened.get("muse", "acct-A", &cancel_id).unwrap().unwrap();
        assert_eq!(cancel.status, Status::Failed);
        assert_eq!(cancel.error_code.as_deref(), Some("worker_interrupted"));
        assert!(cancel.cancel_requested);

        let upstream = reopened.get("muse", "acct-A", &upstream_id).unwrap().unwrap();
        assert_eq!(upstream.status, Status::Processing);
        assert_eq!(upstream.upstream_task_id.as_deref(), Some("remote-job-42"));

        let recoverable = reopened.list_recoverable("muse", 100).unwrap();
        assert!(recoverable.iter().any(|task| task.task_id == queued_id));
        assert!(recoverable.iter().any(|task| {
            task.task_id == upstream_id && task.upstream_task_id.as_deref() == Some("remote-job-42")
        }));
        assert!(!recoverable.iter().any(|task| task.task_id == local_id));
        assert!(!recoverable.iter().any(|task| task.task_id == cancel_id));

        drop(reopened);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn submission_binding_is_immutable_and_same_response_is_idempotent() {
        let store = store();
        let queued = store.create(input("submit-task", None, "digest")).unwrap();
        let submitted = store.record_submission(
            "muse", "acct-A", "submit-task", queued.revision, "upstream-1", 200,
        ).unwrap();
        assert_eq!(submitted.status, Status::Processing);
        assert_eq!(submitted.upstream_task_id.as_deref(), Some("upstream-1"));

        // A repeated response from a retrying host worker is a no-op.
        let replay = store.record_submission(
            "muse", "acct-A", "submit-task", queued.revision, "upstream-1", 201,
        ).unwrap();
        assert_eq!(replay.revision, submitted.revision);
        assert_eq!(replay.upstream_task_id, submitted.upstream_task_id);

        // A different upstream job can never replace the original binding.
        assert!(store.record_submission(
            "muse", "acct-A", "submit-task", submitted.revision, "upstream-2", 202,
        ).is_err());
    }

    #[test]
    fn submission_binding_rejects_stale_revision_and_cancelled_queue() {
        let store = store();
        let queued = store.create(input("submit-stale", None, "digest")).unwrap();
        let canceled = store.request_cancel("muse", "acct-A", "submit-stale", 200).unwrap();
        assert_eq!(canceled.status, Status::Canceled);
        assert!(store.record_submission(
            "muse", "acct-A", "submit-stale", queued.revision, "upstream-late", 201,
        ).is_err());

        let second = store.create(input("submit-cas", None, "digest-2")).unwrap();
        let advanced = store.advance(
            "muse", "acct-A", "submit-cas", second.revision,
            Status::Processing, None, None, None, None, 202,
        ).unwrap();
        assert!(store.record_submission(
            "muse", "acct-A", "submit-cas", second.revision, "upstream-stale", 203,
        ).is_err());
        assert_eq!(advanced.upstream_task_id, None);
    }

    #[test]
    fn submission_binding_rejects_malformed_upstream_ids_without_mutating_task() {
        let store = store();
        let queued = store.create(input("submit-invalid-id", None, "digest")).unwrap();

        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, "", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, "   ", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, " upstream-1", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, "upstream-1 ", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, "upstream\n1", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, "upstream\01", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-A", "submit-invalid-id", queued.revision, &"x".repeat(513), 200,
        ).is_err());

        let unchanged = store.get("muse", "acct-A", "submit-invalid-id").unwrap().unwrap();
        assert_eq!(unchanged.status, Status::Queued);
        assert_eq!(unchanged.revision, queued.revision);
        assert!(unchanged.upstream_task_id.is_none());
    }

    #[test]
    fn submission_binding_is_scoped_to_provider_and_account() {
        let store = store();
        let queued = store.create(input("submit-scope", None, "digest")).unwrap();

        assert!(store.record_submission(
            "other-provider", "acct-A", "submit-scope", queued.revision, "upstream-1", 200,
        ).is_err());
        assert!(store.record_submission(
            "muse", "acct-B", "submit-scope", queued.revision, "upstream-1", 200,
        ).is_err());

        let unchanged = store.get("muse", "acct-A", "submit-scope").unwrap().unwrap();
        assert_eq!(unchanged.status, Status::Queued);
        assert_eq!(unchanged.revision, queued.revision);
        assert!(unchanged.upstream_task_id.is_none());
    }

    #[test]
    fn create_rejects_malformed_idempotency_keys_and_api_key_owners() {
        let store = store();
        for (task_id, key) in [
            ("idem-empty", ""),
            ("idem-spaces", "   "),
            ("idem-leading", " key"),
            ("idem-trailing", "key "),
        ] {
            assert!(store.create(input(task_id, Some(key), "digest")).is_err());
            assert!(store.get("muse", "acct-A", task_id).unwrap().is_none());
        }

        let mut empty_owner = input("owner-empty", None, "digest");
        empty_owner.api_key_id = Some("   ".into());
        assert!(store.create(empty_owner).is_err());

        let mut padded_owner = input("owner-padded", None, "digest");
        padded_owner.api_key_id = Some(" owner-a ".into());
        assert!(store.create(padded_owner).is_err());

        let mut valid = input("valid-idem", Some("stable-key"), "digest");
        valid.api_key_id = Some("owner-a".into());
        assert!(store.create(valid).is_ok());
    }

    #[test]
    fn idempotency_is_scoped_and_digest_checked() {
        let store = store();
        let first = store.create(input("task-1", Some("key-1"), "digest-1")).unwrap();
        let same = store.create(input("task-2", Some("key-1"), "digest-1")).unwrap();
        assert_eq!(first.task_id, same.task_id);
        assert!(store.create(input("task-3", Some("key-1"), "different")).is_err());
        assert!(store.get("muse", "acct-B", "task-1").unwrap().is_none());
    }

    #[test]
    fn public_task_lookup_and_cancel_are_owned_by_api_key() {
        let store = store();
        let mut input = input("owned-task", None, "digest");
        input.api_key_id = Some("owner-a".into());
        store.create(input).unwrap();

        assert!(store.get_by_api_key("owner-b", "owned-task").unwrap().is_none());
        assert_eq!(store.get_by_api_key("owner-a", "owned-task").unwrap().unwrap().api_key_id.as_deref(), Some("owner-a"));
        assert!(store.request_cancel_by_api_key("owner-b", "owned-task", 200).is_err());
        let canceled = store.request_cancel_by_api_key("owner-a", "owned-task", 201).unwrap();
        assert_eq!(canceled.status, Status::Canceled);
        assert!(canceled.cancel_requested);
    }

    #[test]
    fn public_video_ownership_and_cancel_are_provider_neutral() {
        let store = store();
        let mut request = input("third-party-video-task", Some("third-party-idem"), "digest");
        request.provider_id = "third-party-video".into();
        request.api_key_id = Some("gateway-owner".into());
        let queued = store.create(request).unwrap();

        let visible = store.get_by_api_key("gateway-owner", &queued.task_id).unwrap().unwrap();
        assert_eq!(visible.provider_id, "third-party-video");
        assert!(store.get_by_api_key("other-owner", &queued.task_id).unwrap().is_none());
        let processing = store.advance(
            "third-party-video", "acct-A", &queued.task_id, queued.revision,
            Status::Processing, None, None, None, None, 200,
        ).unwrap();
        let canceled = store.request_cancel_by_api_key("gateway-owner", &processing.task_id, 300).unwrap();
        assert_eq!(canceled.status, Status::CancelPending);
        assert!(canceled.cancel_requested);
    }

    #[test]
    fn idempotency_is_isolated_between_gateway_api_keys() {
        let store = store();
        let mut key_a = input("task-key-a", Some("same-client-key"), "same-digest");
        key_a.api_key_id = Some("gateway-key-a".into());
        let first_a = store.create(key_a).unwrap();

        let mut key_b = input("task-key-b", Some("same-client-key"), "same-digest");
        key_b.api_key_id = Some("gateway-key-b".into());
        let first_b = store.create(key_b).unwrap();
        assert_ne!(first_a.task_id, first_b.task_id);
        assert_eq!(first_a.api_key_id.as_deref(), Some("gateway-key-a"));
        assert_eq!(first_b.api_key_id.as_deref(), Some("gateway-key-b"));

        let mut retry_a = input("task-key-a-retry", Some("same-client-key"), "same-digest");
        retry_a.api_key_id = Some("gateway-key-a".into());
        let retry = store.create(retry_a).unwrap();
        assert_eq!(retry.task_id, first_a.task_id);
    }

    #[test]
    fn public_idempotency_is_atomic_and_survives_account_rerouting() {
        let store = store();
        let mut original = input("original-task", Some("stable-request-key"), "same-request");
        original.api_key_id = Some("gateway-owner".into());
        original.account_id = "acct-A".into();
        let first = store.create(original).unwrap();

        let mut rerouted = input("rerouted-task", Some("stable-request-key"), "same-request");
        rerouted.api_key_id = Some("gateway-owner".into());
        rerouted.account_id = "acct-B".into();
        let retry = store.create(rerouted).unwrap();
        assert_eq!(retry.task_id, first.task_id);
        assert_eq!(retry.account_id, "acct-A");

        let mut mismatch = input("mismatch-task", Some("stable-request-key"), "different-request");
        mismatch.api_key_id = Some("gateway-owner".into());
        mismatch.account_id = "acct-B".into();
        assert!(store.create(mismatch).is_err());
        assert!(store.get_by_api_key_and_idempotency(
            "other-owner", "muse", "video", "stable-request-key",
        ).unwrap().is_none());
        assert!(store.get_by_api_key_and_idempotency(
            "gateway-owner", "muse", "image", "stable-request-key",
        ).unwrap().is_none());
    }

    #[test]
    fn concurrent_public_retries_on_different_accounts_create_exactly_one_task() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let store = store();
        let barrier = Arc::new(Barrier::new(12));
        let mut workers = Vec::new();
        for index in 0..12 {
            let store = store.clone();
            let barrier = barrier.clone();
            workers.push(thread::spawn(move || {
                let mut request = input(&format!("concurrent-{index}"), Some("shared-idempotency"), "same-digest");
                request.api_key_id = Some("api-key-owner".into());
                request.account_id = format!("account-{index}");
                barrier.wait();
                store.create(request).unwrap()
            }));
        }
        let tasks = workers.into_iter().map(|worker| worker.join().unwrap()).collect::<Vec<_>>();
        let first_id = tasks.first().unwrap().task_id.clone();
        assert!(tasks.iter().all(|task| task.task_id == first_id));
        assert!(tasks.iter().all(|task| task.account_id == tasks[0].account_id));
        assert_eq!(tasks.iter().map(|task| task.task_id.as_str()).collect::<std::collections::HashSet<_>>().len(), 1);
    }

    #[test]
    fn cancel_intent_invalidates_a_stale_provider_completion_revision() {
        let store = store();
        let queued = store.create(input("fake-cancel-race", None, "cancel-race")).unwrap();
        let processing = store.advance("muse", "acct-A", &queued.task_id, queued.revision,
            Status::Processing, Some("fake-upstream-1"), None, None, None, 200).unwrap();
        let cancel = store.request_cancel("muse", "acct-A", &processing.task_id, 210).unwrap();
        assert_eq!(cancel.status, Status::CancelPending);
        // Old in-flight completion is rejected by CAS revision.
        assert!(store.advance("muse", "acct-A", &processing.task_id, processing.revision,
            Status::Completed, None, Some("fake-resource"), None, None, 220).is_err());
        // A buggy provider might reread the cancellation revision and still report
        // success; cancellation intent itself must reject that as well.
        assert!(store.advance("muse", "acct-A", &processing.task_id, cancel.revision,
            Status::Completed, None, Some("fake-resource"), None, None, 221).is_err());
        let after = store.get("muse", "acct-A", &processing.task_id).unwrap().unwrap();
        assert_eq!(after.status, Status::CancelPending);
        assert!(after.resource_id.is_none());
    }

    #[test]
    fn cancellation_wins_when_upstream_finishes_before_stop_confirmation() {
        let store = store();
        let queued = store.create(input("fake-cancel-complete", None, "cancel-complete")).unwrap();
        let processing = store.advance("muse", "acct-A", &queued.task_id, queued.revision,
            Status::Processing, Some("fake-upstream-complete"), None, None, None, 200).unwrap();
        let cancel = store.request_cancel("muse", "acct-A", &processing.task_id, 210).unwrap();
        assert_eq!(cancel.status, Status::CancelPending);

        // Provider reports completion after cancellation was requested. The
        // worker must discard its output and persist Canceled, not leave a
        // permanently recoverable cancel_pending task.
        let canceled = store.advance("muse", "acct-A", &cancel.task_id, cancel.revision,
            Status::Canceled, None, None, Some("canceled"),
            Some("任务已请求取消；上游完成结果已丢弃"), 220).unwrap();
        assert_eq!(canceled.status, Status::Canceled);
        assert!(canceled.resource_id.is_none());
        assert!(canceled.cancel_requested);
        assert!(store.advance("muse", "acct-A", &cancel.task_id, canceled.revision,
            Status::Processing, None, None, None, None, 230).is_err());
    }

    #[test]
    fn rejects_expiry_not_after_creation_time() {
        let store = store();
        let mut same_time = input("task-same-time", None, "digest");
        same_time.expires_at = Some(same_time.now);
        assert!(store.create(same_time).is_err());
        let mut earlier = input("task-earlier", None, "digest");
        earlier.expires_at = Some(earlier.now - 1);
        assert!(store.create(earlier).is_err());
        let mut valid = input("task-valid", None, "digest");
        valid.expires_at = Some(valid.now + 1);
        assert!(store.create(valid).is_ok());
    }

    #[test]
    fn task_history_cursor_keeps_same_millisecond_records_and_scopes_accounts() {
        let store = store();
        for id in ["task-a", "task-b", "task-c"] {
            let mut row = input(id, None, id);
            row.now = 500;
            store.create(row).unwrap();
        }
        let first = store.list("muse", "acct-A", 2, None, None).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].created_at, first[1].created_at);
        let last = first.last().unwrap();
        let second = store.list("muse", "acct-A", 2, Some(last.created_at), Some(&last.task_id)).unwrap();
        assert_eq!(second.len(), 1);
        assert_ne!(first[0].task_id, second[0].task_id);
        assert!(store.list("muse", "acct-B", 10, None, None).unwrap().is_empty());
        assert!(store.list("muse", "acct-A", 10, None, Some("task-a")).is_err());
    }

    #[test]
    fn recoverable_task_lookup_is_scoped_to_the_selected_account() {
        let store = store();
        store.create(input("task-account-a", None, "digest-a")).unwrap();
        let mut image = input("image-account-a", None, "digest-image");
        image.media_kind = "image".into();
        store.create(image).unwrap();
        let mut other = input("task-account-b", None, "digest-b");
        other.account_id = "acct-B".into();
        store.create(other).unwrap();

        let selected = store.list_recoverable_for_account("muse", "acct-A", 10).unwrap();
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().any(|task| task.task_id == "task-account-a"));
        assert!(selected.iter().all(|task| task.account_id == "acct-A"));
        let videos = store.list_recoverable_for_account_kind("muse", "acct-A", "video", 10).unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].task_id, "task-account-a");
        let images = store.list_recoverable_for_account_kind("muse", "acct-A", "image", 10).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].task_id, "image-account-a");
        assert!(store.list_recoverable_for_account("muse", "acct-C", 10).unwrap().is_empty());
    }

    #[test]
    fn startup_recovery_fails_local_interrupted_work_but_preserves_upstream_polling() {
        let store = store();
        let local = store.create(input("local-processing", None, "local")).unwrap();
        store.advance("muse", "acct-A", "local-processing", local.revision,
            Status::Processing, None, None, None, None, 200).unwrap();

        store.create(input("cancel-before-start", None, "cancel-queued")).unwrap();
        let canceled_before_dispatch = store.request_cancel("muse", "acct-A", "cancel-before-start", 210).unwrap();
        assert_eq!(canceled_before_dispatch.status, Status::Canceled);

        let canceled_during_work = store.create(input("cancel-processing", None, "cancel-active")).unwrap();
        store.advance("muse", "acct-A", "cancel-processing", canceled_during_work.revision,
            Status::Processing, None, None, None, None, 220).unwrap();
        store.request_cancel("muse", "acct-A", "cancel-processing", 230).unwrap();

        let upstream = store.create(input("upstream-processing", None, "upstream")).unwrap();
        store.advance("muse", "acct-A", "upstream-processing", upstream.revision,
            Status::Processing, Some("upstream-video-1"), None, None, None, 240).unwrap();
        store.create(input("still-queued", None, "queued")).unwrap();

        let mut other_provider = input("other-provider-processing", None, "other-provider");
        other_provider.provider_id = "other-provider".into();
        let other = store.create(other_provider).unwrap();
        store.advance("other-provider", "acct-A", "other-provider-processing", other.revision,
            Status::Processing, None, None, None, None, 250).unwrap();

        assert_eq!(store.recover_interrupted("muse", 500, 1000).unwrap(), (2, 0));
        assert_eq!(store.get("muse", "acct-A", "local-processing").unwrap().unwrap().status, Status::Failed);
        assert_eq!(store.get("muse", "acct-A", "cancel-before-start").unwrap().unwrap().status, Status::Canceled);
        assert_eq!(store.get("muse", "acct-A", "cancel-processing").unwrap().unwrap().status, Status::Failed);
        let upstream_after = store.get("muse", "acct-A", "upstream-processing").unwrap().unwrap();
        assert_eq!(upstream_after.status, Status::Processing);
        assert_eq!(upstream_after.upstream_task_id.as_deref(), Some("upstream-video-1"));
        assert_eq!(store.get("muse", "acct-A", "still-queued").unwrap().unwrap().status, Status::Queued);
        assert_eq!(store.get("other-provider", "acct-A", "other-provider-processing").unwrap().unwrap().status, Status::Processing);
    }

    #[test]
    fn cancellation_is_persisted_before_provider_confirmation() {
        let store = store();
        store.create(input("task-1", None, "digest-1")).unwrap();
        let canceled = store.request_cancel("muse", "acct-A", "task-1", 200).unwrap();
        assert_eq!(canceled.status, Status::Canceled);
        assert!(canceled.cancel_requested);
        assert_eq!(canceled.revision, 1);
        let repeated = store.request_cancel("muse", "acct-A", "task-1", 300).unwrap();
        assert_eq!(repeated.revision, canceled.revision);
        assert_eq!(repeated.updated_at, canceled.updated_at);
        assert!(store.list_recoverable("muse", 10).unwrap().is_empty());
        assert!(store.list_recoverable("other-provider", 10).unwrap().is_empty());

        let active = store.create(input("task-active", None, "digest-active")).unwrap();
        store.advance("muse", "acct-A", "task-active", active.revision,
            Status::Processing, None, None, None, None, 210).unwrap();
        let pending = store.request_cancel("muse", "acct-A", "task-active", 220).unwrap();
        assert_eq!(pending.status, Status::CancelPending);
        assert!(pending.cancel_requested);
        let repeated_active = store.request_cancel("muse", "acct-A", "task-active", 230).unwrap();
        assert_eq!(repeated_active.revision, pending.revision);
        assert_eq!(repeated_active.updated_at, pending.updated_at);
        assert_eq!(store.list_recoverable("muse", 10).unwrap().len(), 1);
    }

    #[test]
    fn compare_and_swap_rejects_stale_and_terminal_regression() {
        let store = store();
        let created = store.create(input("task-1", None, "digest-1")).unwrap();
        let processing = store.advance("muse", "acct-A", "task-1", created.revision,
            Status::Processing, Some("upstream-1"), None, None, None, 200).unwrap();
        assert!(store.advance("muse", "acct-A", "task-1", created.revision,
            Status::Completed, None, Some("resource-1"), None, None, 300).is_err());
        assert!(store.advance("muse", "acct-A", "task-1", processing.revision,
            Status::Queued, None, None, None, None, 300).is_err());
    }
    #[test]
    fn concurrent_public_cancel_retries_persist_one_owner_scoped_intent() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let store = store();
        let mut request = input("public-cancel-race", None, "cancel-race");
        request.api_key_id = Some("key:owner-a".into());
        let queued = store.create(request).unwrap();
        let processing = store.advance(
            "muse", "acct-A", &queued.task_id, queued.revision,
            Status::Processing, Some("upstream-cancel-race"), None, None, None, 200,
        ).unwrap();

        let barrier = Arc::new(Barrier::new(8));
        let workers = (0..8).map(|_| {
            let store = store.clone();
            let barrier = barrier.clone();
            let task_id = processing.task_id.clone();
            thread::spawn(move || {
                barrier.wait();
                store.request_cancel_by_api_key("key:owner-a", &task_id, 300).unwrap()
            })
        }).collect::<Vec<_>>();
        let results = workers.into_iter().map(|worker| worker.join().unwrap()).collect::<Vec<_>>();

        assert!(results.iter().all(|task| task.status == Status::CancelPending));
        assert!(results.iter().all(|task| task.cancel_requested));
        assert!(results.iter().all(|task| task.revision == results[0].revision));
        assert_eq!(results[0].revision, processing.revision + 1);
        assert!(store.request_cancel_by_api_key("key:owner-b", &processing.task_id, 400).is_err());

        let persisted = store.get_by_api_key("key:owner-a", &processing.task_id).unwrap().unwrap();
        assert_eq!(persisted.status, Status::CancelPending);
        assert!(persisted.cancel_requested);
        assert_eq!(persisted.revision, processing.revision + 1);
        assert!(store.advance(
            "muse", "acct-A", &persisted.task_id, persisted.revision,
            Status::Completed, None, Some("late-resource"), None, None, 500,
        ).is_err());
    }

}
