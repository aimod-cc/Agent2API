use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::server::request_stats::{RequestStats, RunningProgress};

const MIN_WRITE_INTERVAL: Duration = Duration::from_secs(1);

struct PendingUpdate {
    progress: RunningProgress,
    route_revision: u64,
}

/// 一次在途回写里读侧会真正变化的字段摘要。
///
/// 长流式请求在状态不变时不需要每秒重写数据库；只有阶段、目标账号/模型、
/// 尝试进度、脱敏命中或路由快照版本发生变化时才执行 UPDATE。
#[derive(Debug, Default, PartialEq)]
struct ProgressKey {
    provider: String,
    account_id: String,
    account_name: String,
    upstream_model: String,
    upstream_reasoning: String,
    upstream_protocol: String,
    downstream_request_id: String,
    upstream_request_id: String,
    attempts: i64,
    first_response_ms: Option<i64>,
    phase: String,
    phase_started_at: Option<i64>,
    details: usize,
    last_status: Option<i64>,
    last_error: Option<String>,
    last_finished_at: Option<i64>,
    last_response_at: Option<i64>,
    last_retries: usize,
    sensitive: usize,
    privacy: usize,
    route_revision: u64,
    route_present: bool,
}

impl ProgressKey {
    fn of(progress: &RunningProgress, route_revision: u64) -> Self {
        let last = progress.attempt_details.last();
        Self {
            provider: progress.provider.clone(),
            account_id: progress.account_id.clone(),
            account_name: progress.account_name.clone(),
            upstream_model: progress.upstream_model.clone(),
            upstream_reasoning: progress.upstream_reasoning.clone(),
            upstream_protocol: progress.upstream_protocol.clone(),
            downstream_request_id: progress.downstream_request_id.clone(),
            upstream_request_id: progress.upstream_request_id.clone(),
            attempts: progress.attempts,
            first_response_ms: progress.first_response_ms,
            phase: progress.phase.clone(),
            phase_started_at: progress.phase_started_at,
            details: progress.attempt_details.len(),
            last_status: last.and_then(|detail| detail.status),
            last_error: last.and_then(|detail| detail.error.clone()),
            last_finished_at: last.and_then(|detail| detail.finished_at),
            last_response_at: last.and_then(|detail| detail.response_at),
            last_retries: last.map(|detail| detail.retries.len()).unwrap_or(0),
            sensitive: progress.sensitive_hits.len(),
            privacy: progress.privacy_hits.len(),
            route_revision,
            route_present: progress.route.is_some(),
        }
    }
}

fn merge_pending(slot: &mut Option<PendingUpdate>, mut progress: RunningProgress, mut route_revision: u64) {
    // 若上一条尚未写盘的快照带有新路由，而新进来的进度未重复携带 route，
    // 必须把未写盘的 route 继承下来，避免 1 秒节流窗口内覆盖丢路由。
    if progress.route.is_none() {
        if let Some(prev) = slot.as_mut() {
            if let Some(unwritten_route) = prev.progress.route.take() {
                progress.route = Some(unwritten_route);
                route_revision = route_revision.max(prev.route_revision);
            }
        }
    }
    *slot = Some(PendingUpdate { progress, route_revision });
}

pub(super) fn sink(stats: Arc<RequestStats>, id: String) -> impl Fn(RunningProgress, u64) + Send + Sync {
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<()>(1);
    let pending = Arc::new(Mutex::new(None::<PendingUpdate>));
    let worker = pending.clone();
    crate::spawn_task(async move {
        let mut last_write: Option<Instant> = None;
        let mut last_key: Option<ProgressKey> = None;
        while receiver.recv().await.is_some() {
            if let Some(last) = last_write {
                let wait = MIN_WRITE_INTERVAL.saturating_sub(last.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            // 等窗口结束后再取最新快照，容量为一的信号不累积历史状态。
            while receiver.try_recv().is_ok() {}
            let update = worker.lock().unwrap_or_else(|error| error.into_inner()).take();
            if let Some(PendingUpdate { progress, route_revision }) = update {
                let key = ProgressKey::of(&progress, route_revision);
                // 没有实质变化，或已关闭明细记录且该请求无在途行时不写库，也不切换阻塞线程。
                if last_key.as_ref() == Some(&key) || !stats.should_update_running(&id) {
                    continue;
                }
                let stats = stats.clone();
                let id = id.clone();
                match tokio::task::spawn_blocking(move || {
                    let ok = stats.update_running(&id, &progress);
                    (ok, progress)
                })
                .await
                {
                    Ok((true, _)) => {
                        last_key = Some(key);
                    }
                    Ok((false, mut failed_progress)) => {
                        // 写库失败时不推进 last_key，并保留尚未落盘的路由，待下次进度顺带补写。
                        if let Some(unwritten_route) = failed_progress.route.take() {
                            let mut slot = worker.lock().unwrap_or_else(|error| error.into_inner());
                            if let Some(next) = slot.as_mut() {
                                if next.progress.route.is_none() {
                                    next.progress.route = Some(unwritten_route);
                                    next.route_revision = next.route_revision.max(route_revision);
                                }
                            } else {
                                failed_progress.route = Some(unwritten_route);
                                *slot = Some(PendingUpdate { progress: failed_progress, route_revision });
                            }
                        }
                    }
                    Err(error) => {
                        crate::server::logging::console_line("[Stats]", &format!("在途状态写入任务失败: {error}"));
                    }
                }
                last_write = Some(Instant::now());
            }
        }
    });
    move |progress, route_revision| {
        // 正常和异常收尾都另取最终快照；晚到的后台写入不能覆盖终态。
        let mut slot = pending.lock().unwrap_or_else(|error| error.into_inner());
        merge_pending(&mut slot, progress, route_revision);
        let _ = sender.try_send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_progress(phase: &str, route: Option<serde_json::Value>) -> RunningProgress {
        RunningProgress {
            provider: "demo".into(),
            account_id: "acct-1".into(),
            account_name: "A1".into(),
            upstream_model: "m1".into(),
            upstream_reasoning: String::new(),
            upstream_protocol: "chat".into(),
            downstream_request_id: String::new(),
            upstream_request_id: String::new(),
            attempts: 1,
            first_response_ms: None,
            phase: phase.into(),
            phase_started_at: Some(100),
            attempt_details: Vec::new(),
            route,
            sensitive_hits: Vec::new(),
            privacy_hits: Vec::new(),
        }
    }

    #[test]
    fn coalescing_preserves_unwritten_route_when_newer_update_omits_it() {
        let mut slot = None;
        merge_pending(&mut slot, sample_progress("connecting", Some(json!({"picked": "acct-1"}))), 2);
        merge_pending(&mut slot, sample_progress("streaming", None), 2);
        let pending = slot.expect("pending update");
        assert_eq!(pending.progress.phase, "streaming");
        assert_eq!(pending.progress.route, Some(json!({"picked": "acct-1"})));
        assert_eq!(pending.route_revision, 2);
    }

    #[test]
    fn progress_key_distinguishes_route_revision_even_when_attempts_match() {
        let placeholder = sample_progress("connecting", Some(json!({"ordered": []})));
        let real_pick = sample_progress("connecting", Some(json!({"picked": "acct-1"})));
        assert_ne!(ProgressKey::of(&placeholder, 1), ProgressKey::of(&real_pick, 2));
        assert_eq!(ProgressKey::of(&real_pick, 2), ProgressKey::of(&real_pick, 2));
    }
}
