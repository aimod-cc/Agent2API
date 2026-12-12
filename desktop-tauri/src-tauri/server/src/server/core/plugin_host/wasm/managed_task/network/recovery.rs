//! 10811 名额占用时的僵尸任务排查与清理：仅使用同会话的冻结出口，在原创建期限内执行。
//! 只自动清理已确认离线的僵尸任务（VM offline 且未完成，或长期卡在无 VM 的 pending 状态），
//! 绝不中断正在在线运行的任务；剩余占用任务会以只读摘要形式提示编号与状态。

use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tokio::time::Instant;

use super::super::{
    policy,
    receipt::{self, StopOutcome},
    strict_json,
    types::{self, NonZeroUuid},
};
use super::{BufferedResponse, Session};

const LIST_TIMEOUT: Duration = Duration::from_secs(8);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLEANUP_TASKS: usize = 5;
const STALE_PENDING_SECS: i64 = 5 * 60;

pub(super) struct BlockingTask {
    pub(super) id: String,
    pub(super) status: String,
    pub(super) vm_status: Option<String>,
}

pub(super) struct RecoveryOutcome {
    pub(super) cleaned: usize,
    pub(super) failed_zombies: Vec<String>,
    pub(super) blocking: Vec<BlockingTask>,
}

impl RecoveryOutcome {
    pub(super) fn format_summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.cleaned > 0 {
            parts.push(format!("已自动清理 {} 个离线僵尸任务", self.cleaned));
        }
        if !self.failed_zombies.is_empty() {
            parts.push(format!(
                "僵尸任务清理失败（{}）",
                self.failed_zombies.join(", ")
            ));
        }
        if !self.blocking.is_empty() {
            let desc: Vec<String> = self
                .blocking
                .iter()
                .take(3)
                .map(|task| match task.vm_status.as_deref() {
                    Some(vm) => format!("{}（status={}，vm={}）", task.id, task.status, vm),
                    None => format!("{}（status={}）", task.id, task.status),
                })
                .collect();
            parts.push(format!(
                "当前占用任务：{}，请到官网停止或删除后再试",
                desc.join("；")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("；"))
    }
}

struct TaskCandidates {
    zombies: Vec<NonZeroUuid>,
    blocking: Vec<BlockingTask>,
}

pub(super) async fn inspect_and_clean(session: &Session, deadline: Instant) -> RecoveryOutcome {
    let mut outcome = RecoveryOutcome {
        cleaned: 0,
        failed_zombies: Vec::new(),
        blocking: Vec::new(),
    };
    let now = Instant::now();
    if now >= deadline {
        return outcome;
    }
    let Ok(route) = policy::list_tasks_route(session.binding.provider()) else {
        return outcome;
    };
    let Ok(mut request) = session.prepare(Method::GET, route, Vec::new()) else {
        return outcome;
    };
    *request.body_mut() = None;
    let list_deadline = deadline.min(now + LIST_TIMEOUT);
    let response = session
        .exchange(request, list_deadline, types::MAX_CREATION_RESPONSE_BYTES)
        .await;
    let BufferedResponse::Complete { status, bytes } = response else {
        return outcome;
    };
    if !(200..300).contains(&status) {
        return outcome;
    }
    let Some(candidates) = parse_candidates(&bytes, Utc::now()) else {
        return outcome;
    };
    outcome.blocking = candidates.blocking;

    for zombie in candidates.zombies.into_iter().take(MAX_CLEANUP_TASKS) {
        if Instant::now() >= deadline {
            outcome.failed_zombies.push(zombie.as_str().to_string());
            break;
        }
        if delete_or_stop(session, &zombie, deadline).await {
            outcome.cleaned += 1;
        } else {
            outcome.failed_zombies.push(zombie.as_str().to_string());
        }
    }
    outcome
}

async fn delete_or_stop(session: &Session, id: &NonZeroUuid, deadline: Instant) -> bool {
    let step_deadline = deadline.min(Instant::now() + CLEANUP_TIMEOUT);
    if let Ok(route) = policy::delete_route(session.binding.provider(), id) {
        if let Ok(mut req) = session.prepare(Method::DELETE, route, Vec::new()) {
            *req.body_mut() = None;
            let resp = session
                .exchange(req, step_deadline, types::MAX_STOP_RESPONSE_BYTES)
                .await;
            if matches!(
                receipt::parse_delete(resp.input()),
                StopOutcome::Acknowledged { .. }
            ) {
                return true;
            }
        }
    }
    if Instant::now() >= deadline {
        return false;
    }
    let stop_deadline = deadline.min(Instant::now() + CLEANUP_TIMEOUT);
    if let Ok(route) = policy::stop_route(session.binding.provider()) {
        if let Ok(body) = serde_json::to_vec(&json!({ "id": id.as_str() })) {
            if let Ok(req) = session.prepare(Method::PUT, route, body) {
                let resp = session
                    .exchange(req, stop_deadline, types::MAX_STOP_RESPONSE_BYTES)
                    .await;
                if matches!(
                    receipt::parse_stop(resp.input()),
                    StopOutcome::Acknowledged { .. }
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_candidates(bytes: &[u8], now: DateTime<Utc>) -> Option<TaskCandidates> {
    strict_json::validate(bytes, types::MAX_CREATION_RESPONSE_BYTES).ok()?;
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if value.get("code").and_then(Value::as_i64) != Some(0) {
        return None;
    }
    let data = value.get("data")?;
    let rows = data
        .get("tasks")
        .or_else(|| data.get("list"))
        .or_else(|| data.get("items"))
        .or(Some(data))
        .and_then(Value::as_array)?;
    let mut zombies = Vec::new();
    let mut blocking = Vec::new();
    for row in rows.iter().take(64) {
        let Some(status_raw) = row.get("status").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let status = status_raw.to_ascii_lowercase();
        if !matches!(status.as_str(), "processing" | "pending") {
            continue;
        }
        let Some(id_raw) = row.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(id) = NonZeroUuid::parse(id_raw) else {
            continue;
        };
        let vm_status = row
            .pointer("/virtualmachine/status")
            .and_then(Value::as_str)
            .map(|text| text.trim().to_ascii_lowercase())
            .filter(|text| !text.is_empty());
        let completed_zero = is_zero_timestamp(row.get("completed_at"));
        let vm_offline = vm_status.as_deref() == Some("offline");
        let stale_pending_without_vm = status == "pending"
            && (vm_status.is_none() || vm_offline)
            && is_older_than(
                row.get("last_active_at").or_else(|| row.get("created_at")),
                now,
                STALE_PENDING_SECS,
            );
        if (completed_zero && vm_offline) || stale_pending_without_vm {
            zombies.push(id);
        } else {
            blocking.push(BlockingTask {
                id: id.as_str().to_string(),
                status,
                vm_status,
            });
        }
    }
    Some(TaskCandidates { zombies, blocking })
}

fn is_zero_timestamp(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Number(num)) => num.as_i64() == Some(0),
        Some(Value::String(text)) => {
            let text = text.trim();
            text.is_empty() || text.starts_with("0001-01-01") || text == "0"
        }
        _ => false,
    }
}

fn is_older_than(value: Option<&Value>, now: DateTime<Utc>, min_age_secs: i64) -> bool {
    let Some(raw) = value.and_then(Value::as_str).map(str::trim) else {
        return false;
    };
    if raw.is_empty() || raw.starts_with("0001-01-01") {
        return false;
    }
    let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
        return false;
    };
    now.signed_duration_since(parsed.with_timezone(&Utc))
        .num_seconds()
        >= min_age_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_ZOMBIE: &str = "11111111-1111-1111-1111-111111111111";
    const ID_ONLINE: &str = "22222222-2222-2222-2222-222222222222";
    const ID_STALE_PENDING: &str = "33333333-3333-3333-3333-333333333333";
    const ID_FRESH_PENDING: &str = "44444444-4444-4444-4444-444444444444";
    const ID_FINISHED: &str = "55555555-5555-5555-5555-555555555555";

    #[test]
    fn classifies_offline_zombies_stale_pending_and_active_tasks() {
        let now = DateTime::parse_from_rfc3339("2026-12-12T12:00:00Z")
            .expect("valid test time")
            .with_timezone(&Utc);
        let payload = json!({
            "code": 0,
            "data": {
                "tasks": [
                    {
                        "id": ID_ZOMBIE,
                        "status": "processing",
                        "completed_at": "0001-01-01T00:00:00Z",
                        "last_active_at": "2026-12-12T11:20:00Z",
                        "virtualmachine": { "status": "offline" }
                    },
                    {
                        "id": ID_ONLINE,
                        "status": "processing",
                        "completed_at": "0001-01-01T00:00:00Z",
                        "last_active_at": "2026-12-12T11:59:50Z",
                        "virtualmachine": { "status": "online" }
                    },
                    {
                        "id": ID_STALE_PENDING,
                        "status": "pending",
                        "completed_at": null,
                        "created_at": "2026-12-12T11:40:00Z",
                        "virtualmachine": null
                    },
                    {
                        "id": ID_FRESH_PENDING,
                        "status": "pending",
                        "completed_at": null,
                        "created_at": "2026-12-12T11:59:45Z",
                        "virtualmachine": null
                    },
                    {
                        "id": ID_FINISHED,
                        "status": "finished",
                        "completed_at": "2026-12-12T11:10:00Z",
                        "virtualmachine": { "status": "offline" }
                    }
                ]
            }
        });
        let bytes = serde_json::to_vec(&payload).expect("serialize");
        let parsed = parse_candidates(&bytes, now).expect("should parse");
        let zombie_ids: Vec<&str> = parsed.zombies.iter().map(NonZeroUuid::as_str).collect();
        let blocking_ids: Vec<&str> = parsed.blocking.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(zombie_ids, vec![ID_ZOMBIE, ID_STALE_PENDING]);
        assert_eq!(blocking_ids, vec![ID_ONLINE, ID_FRESH_PENDING]);
    }
}
