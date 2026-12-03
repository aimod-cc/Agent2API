use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::server::request_stats::{RequestStats, RunningProgress};

const MIN_WRITE_INTERVAL: Duration = Duration::from_secs(1);

/// 一次在途回写里「读侧真会变化」的字段摘要。
///
/// 流式请求每收一帧都会推一次进度，但其中绝大多数帧只带来 `responseAt` /
/// `finishedAt` 这类**同一状态内的计时**（读侧按 `phaseStartedAt` 自己算，
/// 不需要写库）。真正需要落盘的只有：换阶段、换账号/模型、多一次尝试、
/// 尝试定局（状态码 / 错误 / 退避）、命中脱敏、以及 route 第一次出现。
/// 每一条都在这里留一份副本，与上一次写库的摘要比对，相同就整次跳过 ——
/// 否则一条跑了 5 分钟的流就是 300 次「什么都没变」的全行 UPDATE。
#[derive(Default, PartialEq)]
struct ProgressKey {
    provider: String,
    account_id: String,
    account_name: String,
    upstream_model: String,
    upstream_reasoning: String,
    upstream_protocol: String,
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
    route_present: bool,
}

impl ProgressKey {
    fn of(progress: &RunningProgress) -> Self {
        let last = progress.attempt_details.last();
        Self {
            provider: progress.provider.clone(),
            account_id: progress.account_id.clone(),
            account_name: progress.account_name.clone(),
            upstream_model: progress.upstream_model.clone(),
            upstream_reasoning: progress.upstream_reasoning.clone(),
            upstream_protocol: progress.upstream_protocol.clone(),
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
            // route 只在尝试数变化 / 首次选路时随进度带上，内容本身不再逐字段比：
            // 同一份 route 重写没有意义，换没换由 `attempts` 覆盖。
            route_present: progress.route.is_some(),
        }
    }
}

pub(super) fn sink(stats: Arc<RequestStats>, id: String) -> impl Fn(RunningProgress) + Send + Sync {
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<()>(1);
    let pending = Arc::new(Mutex::new(None::<RunningProgress>));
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
            let progress = worker.lock().unwrap_or_else(|error| error.into_inner()).take();
            if let Some(progress) = progress {
                let key = ProgressKey::of(&progress);
                // 和上次写库时没有实质变化：不消耗一次 UPDATE，也不推进
                // `last_write` —— 下一次真变化可以立刻写，不被这一拍拖住。
                if last_key.as_ref() == Some(&key) {
                    continue;
                }
                let stats = stats.clone();
                let id = id.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || stats.update_running(&id, &progress)).await {
                    crate::server::logging::console_line("[Stats]", &format!("在途状态写入任务失败: {error}"));
                }
                last_key = Some(key);
                last_write = Some(Instant::now());
            }
        }
    });
    move |progress| {
        // 正常和异常收尾都另取最终快照；晚到的后台写入不能覆盖终态。
        *pending.lock().unwrap_or_else(|error| error.into_inner()) = Some(progress);
        let _ = sender.try_send(());
    }
}
