//! 账号级内存滑动窗口请求速率限制器（RPM）。
//!
//! ── 设计要点 ──────────────────────────────────────────────────
//! - **60 秒滑动窗口**：每个账号仅保留最近 60 秒内已准入发出的请求单调时间戳
//!   （`VecDeque<Instant>`），避免固定整分钟窗口在 00 秒边界出现双倍突发；
//! - **发出前原子占位**：必须在请求发往上游前的准入阶段（`account_admission`
//!   与 `parallel_loop`）通过 [`AccountRateLimiter::try_acquire`] 原子检查并写入，
//!   防止并发请求同时读到未满而瞬间超发；
//! - **客户端取消零损耗**：排队等待期间绝不写入时间戳，仅在真正获准发车时占位；
//! - **纯内存自动回收**：无 SQLite 写放大，窗口过期后自动弹出并清理空闲键。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 默认滑动窗口长度（60 秒 = 1 分钟）。
pub const DEFAULT_RPM_WINDOW: Duration = Duration::from_secs(60);

/// 账号 id → 滑窗内已发请求的单调时间戳队列。
#[derive(Clone)]
pub struct AccountRateLimiter {
    inner: Arc<Mutex<HashMap<String, VecDeque<Instant>>>>,
    window: Duration,
}

impl AccountRateLimiter {
    pub fn new() -> Self {
        Self::with_window(DEFAULT_RPM_WINDOW)
    }

    pub fn with_window(window: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            window: window.max(Duration::from_millis(1)),
        }
    }

    /// 尝试为指定账号占用 1 个 RPM 滑窗配额。
    ///
    /// - `max_rpm == 0` 或 `account_id` 为空：视为不限制，立即返回 `Ok(())`；
    /// - 滑窗内计数小于 `max_rpm`：原子记入当前时刻并返回 `Ok(())`；
    /// - 已达上限：不写入任何记录，返回 `Err(next_available_at)`（最早释放 1 个槽位的时刻）。
    pub fn try_acquire(&self, account_id: &str, max_rpm: u64) -> Result<(), Instant> {
        if account_id.is_empty() || max_rpm == 0 {
            return Ok(());
        }
        let now = Instant::now();
        let mut table = lock_table(&self.inner);
        let limit = max_rpm.min(usize::MAX as u64) as usize;
        let queue = table.entry(account_id.to_string()).or_default();
        prune_queue(queue, now, self.window);
        if queue.len() < limit {
            queue.push_back(now);
            return Ok(());
        }
        let next_available = queue
            .front()
            .copied()
            .map(|oldest| oldest + self.window)
            .unwrap_or(now);
        Err(next_available)
    }

    /// 导出一份当前各活跃账号的滑窗已用计数快照（供选路 `plan_route` 与队列面板使用）。
    /// 顺带清理所有过期条目与空队列，避免长期运行残留空键。
    pub fn used_snapshot(&self) -> HashMap<String, usize> {
        let now = Instant::now();
        let mut table = lock_table(&self.inner);
        let mut snapshot = HashMap::new();
        table.retain(|id, queue| {
            prune_queue(queue, now, self.window);
            if queue.is_empty() {
                false
            } else {
                snapshot.insert(id.clone(), queue.len());
                true
            }
        });
        snapshot
    }

    /// 查询单个账号在 `max_rpm` 限制下最早可释放配额的时刻；未满或未设限时返回 `None`。
    pub fn next_available_for(&self, account_id: &str, max_rpm: u64) -> Option<Instant> {
        if account_id.is_empty() || max_rpm == 0 {
            return None;
        }
        let now = Instant::now();
        let mut table = lock_table(&self.inner);
        let queue = table.get_mut(account_id)?;
        prune_queue(queue, now, self.window);
        if queue.is_empty() {
            table.remove(account_id);
            return None;
        }
        let limit = max_rpm.min(usize::MAX as u64) as usize;
        if queue.len() < limit {
            return None;
        }
        queue.front().copied().map(|oldest| oldest + self.window)
    }

    /// 批量快照每个活跃账号的 `(当前窗口已用数, 最早一条记录过期时刻)`。
    pub fn snapshot_with_expiry(&self) -> HashMap<String, (usize, Instant)> {
        let now = Instant::now();
        let mut table = lock_table(&self.inner);
        let mut out = HashMap::new();
        table.retain(|id, queue| {
            prune_queue(queue, now, self.window);
            if let Some(&oldest) = queue.front() {
                out.insert(id.clone(), (queue.len(), oldest + self.window));
                true
            } else {
                false
            }
        });
        out
    }
}

impl Default for AccountRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

fn prune_queue(queue: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while let Some(&front) = queue.front() {
        if now.saturating_duration_since(front) >= window {
            queue.pop_front();
        } else {
            break;
        }
    }
}

fn lock_table<'a>(
    inner: &'a Mutex<HashMap<String, VecDeque<Instant>>>,
) -> std::sync::MutexGuard<'a, HashMap<String, VecDeque<Instant>>> {
    match inner.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_limit_always_allows_without_recording() {
        let limiter = AccountRateLimiter::with_window(Duration::from_millis(50));
        assert!(limiter.try_acquire("acc-1", 0).is_ok());
        assert!(limiter.try_acquire("acc-1", 0).is_ok());
        assert!(limiter.used_snapshot().is_empty());
    }

    #[test]
    fn sliding_window_blocks_at_limit_and_releases_after_expiry() {
        let limiter = AccountRateLimiter::with_window(Duration::from_millis(80));
        assert!(limiter.try_acquire("acc-1", 2).is_ok());
        assert!(limiter.try_acquire("acc-1", 2).is_ok());
        let err = limiter.try_acquire("acc-1", 2).expect_err("第 3 次应触发滑窗上限");
        assert!(err > Instant::now());
        assert_eq!(limiter.used_snapshot().get("acc-1").copied(), Some(2));
        assert!(limiter.next_available_for("acc-1", 2).is_some());

        std::thread::sleep(Duration::from_millis(95));
        assert!(limiter.next_available_for("acc-1", 2).is_none());
        assert!(limiter.try_acquire("acc-1", 2).is_ok());
        assert_eq!(limiter.used_snapshot().get("acc-1").copied(), Some(1));
    }

    #[test]
    fn accounts_are_isolated_from_each_other() {
        let limiter = AccountRateLimiter::with_window(Duration::from_secs(10));
        assert!(limiter.try_acquire("acc-a", 1).is_ok());
        assert!(limiter.try_acquire("acc-a", 1).is_err());
        assert!(limiter.try_acquire("acc-b", 1).is_ok());
    }
}
