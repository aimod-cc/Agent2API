//! 账号并发 / 本地 RPM 准入的严格 FIFO 公平排队调度器。
//!
//! ── 设计目标 ────────────────────────────────────────────────
//! 1. **严格先来后到（FIFO）且无队头阻塞**：
//!    - 每个入队请求按到达顺序获得单调递增序号 `seq`，并登记当前可接受的忙碌候选账号集合；
//!    - 只要队列中存在更早的活跃等待者（`other.seq < my_seq`，新到达请求视为 `my_seq = ∞`）
//!      也在等待账号 `acc`，后续请求就**不得抢占** `acc`（防止新请求空降插队）；
//!    - 若新请求还有其他无人等待的空闲账号，它可以直接使用空闲账号，不会因为别的账号排队而队头阻塞。
//! 2. **精准定向唤醒（消除惊群）**：
//!    - 账号释放连接时只唤醒等待该账号且 `seq` 最小的队首等待者，不再广播唤醒全部等待协程；
//!    - 队首若因客户端断开、手动终止或超时退出，RAII 守卫 `QueueTicket::drop` 立即移出自身并
//!      将唤醒接力转交下一位匹配等待者；
//!    - 队首成功占用槽位后，若该账号仍有剩余并发名额（如多并发槽位同时释放），或队首之前还关联了
//!      其他候选账号，立即接力唤醒相应账号的新队首。
//! 3. **零数据库写放大的实时排位观测**：
//!    - 通过轻量进程级弱引用索引 `live_queue_state(request_id)`，请求日志列表与详情轮询时可直接
//!      读取当前排位（第 N / M 位）与实时排队毫秒数，无需因排位前移反复回写 SQLite。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Instant;

use tokio::sync::Notify;

/// 在途请求处于本地账号队列时的实时观测快照（供请求日志与详情页展示）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveQueueSnapshot {
    /// 1-indexed 当前排位（仅统计与本请求存在候选交集的更早等待者 + 1）
    pub position: usize,
    /// 同候选组当前排队总数（无候选交集时退回总排队数）
    pub total: usize,
    /// 已在本地队列中等待的毫秒数
    pub waited_ms: u64,
    /// 排队原因文案（如「本地并发排队」）
    pub reason: &'static str,
}

struct WaiterEntry {
    seq: u64,
    candidates: HashSet<String>,
    started_at: Instant,
    reason: &'static str,
    notify: Arc<Notify>,
}

#[derive(Default)]
struct QueueInner {
    next_seq: u64,
    waiters: Vec<WaiterEntry>,
}

struct LiveLookupEntry {
    queue: Weak<Mutex<QueueInner>>,
    seq: u64,
}

fn live_registry() -> &'static Mutex<HashMap<String, LiveLookupEntry>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, LiveLookupEntry>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_inner(inner: &Mutex<QueueInner>) -> MutexGuard<'_, QueueInner> {
    match inner.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn lock_live() -> MutexGuard<'static, HashMap<String, LiveLookupEntry>> {
    match live_registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn shares_candidate(left: &HashSet<String>, right: &HashSet<String>) -> bool {
    if left.is_empty() || right.is_empty() {
        return true;
    }
    left.iter().any(|id| right.contains(id))
}

/// 按请求 ID 查询当前是否处于本地账号并发排队中，返回实时排位与等待耗时。
pub fn live_queue_state(request_id: &str) -> Option<LiveQueueSnapshot> {
    let id = request_id.trim();
    if id.is_empty() {
        return None;
    }
    let (queue_arc, seq) = {
        let map = lock_live();
        let entry = map.get(id)?;
        let Some(arc) = entry.queue.upgrade() else {
            return None;
        };
        (arc, entry.seq)
    };
    let guard = lock_inner(&queue_arc);
    let me = guard.waiters.iter().find(|item| item.seq == seq)?;
    let mut earlier = 0usize;
    let mut total = 0usize;
    for other in &guard.waiters {
        if shares_candidate(&me.candidates, &other.candidates) {
            total += 1;
            if other.seq < me.seq {
                earlier += 1;
            }
        }
    }
    Some(LiveQueueSnapshot {
        position: earlier + 1,
        total: total.max(1),
        waited_ms: me.started_at.elapsed().as_millis() as u64,
        reason: me.reason,
    })
}

/// 进程内账号并发排队管理器（浅克隆共享同一底层队列）。
#[derive(Clone)]
pub struct AccountQueue {
    inner: Arc<Mutex<QueueInner>>,
}

impl AccountQueue {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(QueueInner::default())),
        }
    }

    /// 尝试入队：若关闭排队（`max_requests == 0`）或当前队列已满，返回 `Err(当前等待数)`。
    pub(super) fn enqueue(
        &self,
        request_id: String,
        candidates: HashSet<String>,
        reason: &'static str,
        max_requests: usize,
    ) -> Result<QueueTicket, usize> {
        let mut guard = lock_inner(&self.inner);
        if max_requests == 0 || guard.waiters.len() >= max_requests {
            return Err(guard.waiters.len());
        }
        guard.next_seq = guard.next_seq.wrapping_add(1).max(1);
        let seq = guard.next_seq;
        let notify = Arc::new(Notify::new());
        let started_at = Instant::now();
        let trimmed_id = request_id.trim().to_string();
        guard.waiters.push(WaiterEntry {
            seq,
            candidates,
            started_at,
            reason,
            notify: notify.clone(),
        });
        drop(guard);

        if !trimmed_id.is_empty() {
            lock_live().insert(
                trimmed_id.clone(),
                LiveLookupEntry {
                    queue: Arc::downgrade(&self.inner),
                    seq,
                },
            );
        }
        crate::server::core::panel_events::notify_requests();
        Ok(QueueTicket {
            queue: self.clone(),
            seq,
            request_id: trimmed_id,
            started_at,
            notify,
            finished: false,
        })
    }

    /// 检查是否存在更早的活跃等待者正在等待指定账号（防新请求或后排请求插队）。
    pub(super) fn has_earlier_waiter_for(&self, account_id: &str, my_seq: Option<u64>) -> bool {
        if account_id.is_empty() {
            return false;
        }
        let guard = lock_inner(&self.inner);
        guard.waiters.iter().any(|waiter| {
            let earlier = match my_seq {
                Some(seq) => waiter.seq < seq,
                None => true,
            };
            earlier && (waiter.candidates.is_empty() || waiter.candidates.contains(account_id))
        })
    }

    /// 账号释放槽位时，精准唤醒等待该账号且到达最早的一位等待者。
    pub(super) fn notify_account_available(&self, account_id: &str) {
        if account_id.is_empty() {
            return;
        }
        let target = {
            let guard = lock_inner(&self.inner);
            guard
                .waiters
                .iter()
                .find(|waiter| waiter.candidates.is_empty() || waiter.candidates.contains(account_id))
                .map(|waiter| waiter.notify.clone())
        };
        if let Some(notify) = target {
            notify.notify_one();
        }
    }

    /// 唤醒一组账号各自当前最靠前的一位等待者（去重避免重复唤醒同一协程）。
    fn wake_heads_for(&self, account_ids: &HashSet<String>, skip_account: Option<&str>) {
        if account_ids.is_empty() {
            let head = {
                let guard = lock_inner(&self.inner);
                guard.waiters.first().map(|waiter| waiter.notify.clone())
            };
            if let Some(notify) = head {
                notify.notify_one();
            }
            return;
        }
        let targets: Vec<Arc<Notify>> = {
            let guard = lock_inner(&self.inner);
            let mut seen_seqs: HashSet<u64> = HashSet::new();
            let mut out = Vec::new();
            for acc in account_ids {
                if skip_account == Some(acc.as_str()) {
                    continue;
                }
                if let Some(waiter) = guard
                    .waiters
                    .iter()
                    .find(|w| w.candidates.is_empty() || w.candidates.contains(acc))
                {
                    if seen_seqs.insert(waiter.seq) {
                        out.push(waiter.notify.clone());
                    }
                }
            }
            out
        };
        for notify in targets {
            notify.notify_one();
        }
    }

    /// 当前活跃排队人数（测试与诊断用）。
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        lock_inner(&self.inner).waiters.len()
    }

    fn remove_entry(&self, seq: u64, request_id: &str) -> Option<HashSet<String>> {
        let removed = {
            let mut guard = lock_inner(&self.inner);
            guard
                .waiters
                .iter()
                .position(|item| item.seq == seq)
                .map(|idx| guard.waiters.remove(idx))
        };
        if !request_id.is_empty() {
            let mut map = lock_live();
            if map.get(request_id).is_some_and(|entry| entry.seq == seq) {
                map.remove(request_id);
            }
        }
        removed.map(|entry| entry.candidates)
    }
}

impl Default for AccountQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// 单个排队请求的 RAII 凭据：退出作用域（含客户端断连 drop / 取消 / 超时）自动移出队列并接力唤醒。
pub(super) struct QueueTicket {
    queue: AccountQueue,
    seq: u64,
    request_id: String,
    started_at: Instant,
    notify: Arc<Notify>,
    finished: bool,
}

impl QueueTicket {
    pub(super) fn seq(&self) -> u64 {
        self.seq
    }

    pub(super) fn waited_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    pub(super) fn notify_handle(&self) -> Arc<Notify> {
        self.notify.clone()
    }

    /// 更新当前等待者关心的候选账号集合与排队原因；若有不再关心的旧账号，立即放行其后排等待者。
    pub(super) fn update(&self, candidates: &HashSet<String>, reason: &'static str) {
        let released: HashSet<String> = {
            let mut guard = lock_inner(&self.queue.inner);
            let Some(entry) = guard.waiters.iter_mut().find(|item| item.seq == self.seq) else {
                return;
            };
            entry.reason = reason;
            if candidates.is_empty() {
                return;
            }
            let removed: HashSet<String> = entry
                .candidates
                .iter()
                .filter(|id| !candidates.contains(*id))
                .cloned()
                .collect();
            entry.candidates = candidates.clone();
            removed
        };
        if !released.is_empty() {
            self.queue.wake_heads_for(&released, None);
        }
    }

    /// 成功抢到槽位后正常离队：若有剩余槽位或曾关注其他候选账号，立即接力唤醒下一位队首。
    pub(super) fn finish_claimed(
        mut self,
        claimed_account_id: Option<&str>,
        claimed_has_more_slots: bool,
    ) -> u64 {
        self.finished = true;
        let waited_ms = self.waited_ms();
        if let Some(candidates) = self.queue.remove_entry(self.seq, &self.request_id) {
            let skip = if claimed_has_more_slots {
                None
            } else {
                claimed_account_id
            };
            self.queue.wake_heads_for(&candidates, skip);
        }
        crate::server::core::panel_events::notify_requests();
        waited_ms
    }
}

impl Drop for QueueTicket {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(candidates) = self.queue.remove_entry(self.seq, &self.request_id) {
            // 未占用槽位即退出（客户端断连、手动终止、超时等）：立即接力唤醒受影响的队首。
            self.queue.wake_heads_for(&candidates, None);
        }
        crate::server::core::panel_events::notify_requests();
    }
}
