//! 视频异步任务登记表：记录公开任务 id 到提供商/账号/上游 task_id 的映射。
//! 表用 `CREATE TABLE IF NOT EXISTS` 幂等自建，并入 schema v54。
use serde_json::Value;
use crate::server::ServerState;

#[derive(Clone, Debug)]
pub struct VideoTask {
    pub id: String,
    pub provider: String,
    pub account_id: String,
    pub upstream_id: String,
    pub model: String,
    pub created_at: i64,
    pub seconds: Option<String>,
    pub resolution: Option<String>,
    pub key_id: String,
}

pub fn insert(state: &ServerState, task: &VideoTask) -> bool {
    let Some(db) = state.db() else { return false };
    db.with(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO video_tasks (id, provider, account_id, upstream_id, model, created_at, seconds, resolution, key_id, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                task.id,
                task.provider,
                task.account_id,
                task.upstream_id,
                task.model,
                task.created_at,
                task.seconds,
                task.resolution,
                task.key_id,
                crate::server::logging::now_ms() / 1000,
            ],
        ).is_ok()
    }).unwrap_or(false)
}

pub fn get(state: &ServerState, id: &str) -> Option<VideoTask> {
    let db = state.db()?;
    db.with(|conn| {
        conn.query_row(
            "SELECT id, provider, account_id, upstream_id, model, created_at, seconds, resolution, key_id FROM video_tasks WHERE id = ?1",
            rusqlite::params![id],
            |row| {
                Ok(VideoTask {
                    id: row.get(0)?,
                    provider: row.get(1)?,
                    account_id: row.get(2)?,
                    upstream_id: row.get(3)?,
                    model: row.get(4)?,
                    created_at: row.get(5)?,
                    seconds: row.get(6)?,
                    resolution: row.get(7)?,
                    key_id: row.get(8)?,
                })
            },
        ).ok()
    }).flatten()
}

/// 供接口层合并任务行与插件返回；未使用的通用字段保持在值对象里。
pub fn merge_task(mut body: Value, task: &VideoTask) -> Value {
    if !body.is_object() {
        body = serde_json::json!({});
    }
    body["id"] = serde_json::json!(task.id);
    body["object"] = serde_json::json!("video");
    if body.get("model").and_then(Value::as_str).is_none_or(|s| s.is_empty()) {
        body["model"] = serde_json::json!(task.model);
    }
    if body.get("created_at").is_none() {
        body["created_at"] = serde_json::json!(task.created_at);
    }
    if let Some(seconds) = &task.seconds {
        if body.get("seconds").is_none() {
            body["seconds"] = serde_json::json!(seconds);
        }
    }
    if let Some(resolution) = &task.resolution {
        if body.get("resolution").is_none() {
            body["resolution"] = serde_json::json!(resolution);
        }
    }
    body
}
