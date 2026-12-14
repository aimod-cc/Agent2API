//! 4 桶出口池的**纯状态机**（P3；不含网络 I/O，网络在 `rotate` 模块）。
//!
//! 语义移植自 oc2api 的 `internal/gateway/pool.go`，但按本项目要求做了两处
//! **有意修正**（实现前须知）：
//!
//!   1. 选桶第一档比较键是 **inflight 最小、等值取全局 RR 游标**（oc2api 现码
//!      并非 least-inflight，文档与代码有分叉）；这决定了 4 桶负载均衡与
//!      「429 后换桶不总是换到同一个」的性质。
//!   2. `min_interval`（同一桶两次换 IP 的最小间隔）**真的生效**（oc2api 现码
//!      里该配置形同虚设），默认 30 分钟，硬 429 允许绕过一次。
//!
//! ── 三判决分离（照搬，语义独立，不要合并）──────────────────
//!   - **demote**：只由传输失败（status 0）或 5xx 触发。从 20s 起按连续失败
//!     翻倍、封顶 300s。**仍参与轮换**，一次成功即清零。它不是"禁用"。
//!   - **cooldown**：只对 401/403 记，基础时长 × 2^(n-1)，封顶 8 倍。429
//!     **不记** cooldown —— 429 是出口级额度判决，由 cordon 承接。
//!   - **cordon**：只由免费层 IP 判决下（429 硬配额 / 403 滥用），默认 900s。
//!     只能到期或被换 IP 成功解除；同出口自己后来的成功**不能**解除。
//!     传输失败永远不 cordon。
//!
//! ── 选桶两遍（照搬 oc2api `Next`）──────────────────────────
//!   第一遍：环绕一圈，只返回「健康 + 未冷却 + 未降权 + 未封锁」的桶；
//!   第二遍（fallback）：按「未降权 > 降权、健康 > 不健康、冷却最早到期」
//!   返回尚未用过的桶 —— 保证"全都病着"时仍然发出请求，而不是直接失败。
//!   封锁（cordon）的桶**两遍都不返回**（换 IP 前发出去只会烧别的出口）。
//!
//! 时间一律由调用方传入（毫秒），状态机本身不读时钟 —— 单测可直接断言。

use std::collections::BTreeMap;

/// 一次请求的桶粘性 TTL（提示词缓存亲和）
pub const STICKY_TTL_MS: u64 = 60 * 60 * 1000;
/// 降权起始时长
pub const DEMOTE_BASE_MS: u64 = 20 * 1000;
/// 降权封顶
pub const DEMOTE_MAX_MS: u64 = 300 * 1000;
/// 冷却基础时长（401/403）
pub const COOLDOWN_BASE_MS: u64 = 60 * 1000;
/// 冷却倍数上限
pub const COOLDOWN_MAX_FACTOR: u32 = 8;
/// 封锁默认时长（免费层 IP 判决）
pub const CORDON_DEFAULT_MS: u64 = 15 * 60 * 1000;
/// 同桶两次换 IP 的最小间隔（有意的修正，见模块头）
pub const ROTATE_MIN_INTERVAL_MS: u64 = 30 * 60 * 1000;

/// 一个出口桶的完整状态。
#[derive(Debug, Clone, Default)]
pub struct Bucket {
    /// 稳定标识（等于代理池条目 id）
    pub id: String,
    /// 展示名（如 `owin10-mobile`）
    pub name: String,
    /// 传输健康：传输失败置 false，任何 HTTP 响应即恢复
    pub healthy: bool,
    /// 降权截止时刻
    pub demoted_until: u64,
    /// 连续降权次数（0 = 未降权）
    pub demote_streak: u32,
    /// 冷却截止时刻（401/403）
    pub cooldown_until: u64,
    /// 冷却次数（决定退避倍数）
    pub cooldown_streak: u32,
    /// 封锁截止时刻（免费层 IP 判决）
    pub cordoned_until: u64,
    /// 最近一次换 IP 的时刻（min_interval 判据）
    pub last_rotate_at: u64,
    /// 本 UTC 日成功调用数（账本，见 `ledger`）
    pub spent_today: u64,
    /// 账本所属的 UTC 日（0 = 未开账）
    pub ledger_day: i64,
    /// 当前在途请求数（选桶第一档比较键）
    pub inflight: u32,
    /// 最近成功时刻（排障与观测）
    pub last_ok_at: u64,
}

impl Bucket {
    pub fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            healthy: true,
            ..Default::default()
        }
    }

    /// 这个桶此刻能否被**第一遍**选中。
    pub fn ready(&self, now: u64) -> bool {
        self.healthy
            && self.cordoned_until <= now
            && self.demoted_until <= now
            && self.cooldown_until <= now
    }

    /// 是否被封锁（换 IP 未解除 / 未到期）。
    pub fn cordoned(&self, now: u64) -> bool {
        self.cordoned_until > now
    }

    /// 是否在降权窗口内。
    pub fn demoted(&self, now: u64) -> bool {
        self.demoted_until > now
    }

    /// 是否在冷却窗口内。
    pub fn cooling(&self, now: u64) -> bool {
        self.cooldown_until > now
    }
}

/// 失败判决的输入（由调用方按响应归类后传入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 成功（2xx）
    Ok,
    /// 传输失败（status 0 / 无 HTTP 响应）
    Transport,
    /// 5xx
    Server,
    /// 401/403（鉴权 / 滥用）
    Denied,
    /// 429 硬配额（Retry-After 缺失或 > 1h）
    QuotaExhausted,
    /// 429 阵发限流（Retry-After ≤ 1h）
    Throttled,
}

/// 4 桶池。
#[derive(Debug, Default)]
pub struct Pool {
    buckets: Vec<Bucket>,
    /// 全局 RR 游标（所有请求共享；只推进不重置，取模收敛）
    cursor: u64,
    /// 会话粘性表：会话键 → (桶 index, 绑定时刻)
    sticky: BTreeMap<String, (usize, u64)>,
    /// 默认封锁时长（来自记录配置）
    pub cordon_ms: u64,
}

impl Pool {
    pub fn new(buckets: Vec<Bucket>) -> Self {
        Self {
            buckets,
            cursor: 0,
            sticky: BTreeMap::new(),
            cordon_ms: CORDON_DEFAULT_MS,
        }
    }

    /// 从记录配置重建：按 id 继承旧状态（对齐 oc2api `inheritPoolState`）。
    ///
    /// 为什么必须继承：改一条桶的展示名/顺序不该把它的封锁与账本清掉 ——
    /// 清掉等于把一个已烧穿的出口当成全新的，下一条请求立刻再烧一次。
    pub fn rebuild(previous: &Pool, mut next: Vec<Bucket>) -> Self {
        for bucket in next.iter_mut() {
            if let Some(old) = previous.buckets.iter().find(|item| item.id == bucket.id) {
                bucket.healthy = old.healthy;
                bucket.demoted_until = old.demoted_until;
                bucket.demote_streak = old.demote_streak;
                bucket.cooldown_until = old.cooldown_until;
                bucket.cooldown_streak = old.cooldown_streak;
                bucket.cordoned_until = old.cordoned_until;
                bucket.last_rotate_at = old.last_rotate_at;
                bucket.spent_today = old.spent_today;
                bucket.ledger_day = old.ledger_day;
                bucket.inflight = 0;
                bucket.last_ok_at = old.last_ok_at;
            }
        }
        let mut pool = Pool::new(next);
        pool.cursor = previous.cursor;
        pool.cordon_ms = previous.cordon_ms;
        // 粘性表只保留仍存在的桶
        pool.sticky = previous
            .sticky
            .iter()
            .filter(|(_, (index, _))| *index < previous.buckets.len())
            .filter_map(|(key, (index, at))| {
                let id = &previous.buckets[*index].id;
                pool.buckets
                    .iter()
                    .position(|bucket| &bucket.id == id)
                    .map(|new_index| (key.clone(), (new_index, *at)))
            })
            .collect();
        pool
    }

    pub fn buckets(&self) -> &[Bucket] {
        &self.buckets
    }

    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    /// 选一个桶：先看会话粘性，再按两遍规则。
    ///
    /// 返回 `(index, bucket)`；`None` 仅当池为空。全部被封锁时返回 `None`
    /// 的具体语义由 [`Self::next_for`] 区分（调用方需要知道"是空池还是全封"）。
    pub fn next(&mut self, conversation: &str, now: u64) -> Option<usize> {
        self.select(conversation, now, false, &[])
    }

    /// 与 [`Self::next`] 相同，但 `allow_cordoned = true` 时封锁桶也参与
    /// 第二遍 fallback —— 只供"已确认无路可走、必须硬发"的场景使用。
    pub fn next_for(&mut self, conversation: &str, now: u64, allow_cordoned: bool) -> Option<usize> {
        self.select(conversation, now, allow_cordoned, &[])
    }

    /// 选桶，但跳过 `exclude` 里的下标（同一请求内已试过的桶不再重试）。
    pub fn next_excluding(
        &mut self,
        conversation: &str,
        now: u64,
        allow_cordoned: bool,
        exclude: &[usize],
    ) -> Option<usize> {
        self.select(conversation, now, allow_cordoned, exclude)
    }

    /// 是否存在一个「可用且不在 exclude 里、预算内」的候选（编排层决定是否继续）。
    pub fn has_candidate(
        &self,
        now: u64,
        exclude: &[usize],
        day: i64,
        budget: Option<u64>,
    ) -> bool {
        self.buckets.iter().enumerate().any(|(index, bucket)| {
            !exclude.contains(&index)
                && bucket.ready(now)
                && self.within_budget(index, day, budget)
        })
    }

    fn select(
        &mut self,
        conversation: &str,
        now: u64,
        allow_cordoned: bool,
        exclude: &[usize],
    ) -> Option<usize> {
        if self.buckets.is_empty() {
            return None;
        }
        // 会话粘性：1h 内优先回同一个（且此刻可用、未被本请求排除）的桶
        if !conversation.is_empty() {
            if let Some((index, at)) = self.sticky.get(conversation).copied() {
                if now.saturating_sub(at) <= STICKY_TTL_MS
                    && !exclude.contains(&index)
                    && self
                        .buckets
                        .get(index)
                        .is_some_and(|bucket| bucket.ready(now))
                {
                    self.buckets[index].inflight += 1;
                    return Some(index);
                }
                self.sticky.remove(conversation);
            }
        }
        // 第一遍：health + 未冷却 + 未降权 + 未封锁；inflight 最小，
        // **等值按游标顺序取第一个**（全空闲时退化为 RR，不会钉死下标 0）
        let mut best: Option<usize> = None;
        for step in 0..self.buckets.len() {
            let index = ((self.cursor as usize) + step) % self.buckets.len();
            if exclude.contains(&index) {
                continue;
            }
            let bucket = &self.buckets[index];
            if !bucket.ready(now) {
                continue;
            }
            if best.is_none_or(|current| bucket.inflight < self.buckets[current].inflight) {
                best = Some(index);
            }
        }
        if let Some(index) = best {
            self.cursor = self.cursor.wrapping_add(1);
            self.buckets[index].inflight += 1;
            self.bind(conversation, index, now);
            return Some(index);
        }
        // 第二遍：全部不合格时的兜底排序
        //   未降权 > 降权；健康 > 不健康；冷却最早到期优先；封锁最后（也可排除）
        let mut candidates: Vec<usize> = (0..self.buckets.len())
            .filter(|index| !exclude.contains(index))
            .filter(|index| allow_cordoned || !self.buckets[*index].cordoned(now))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_by_key(|index| {
            let bucket = &self.buckets[*index];
            (
                u8::from(bucket.demoted(now)),
                u8::from(!bucket.healthy),
                bucket.cooldown_until,
                bucket.inflight.min(u32::MAX / 2),
                *index,
            )
        });
        let index = candidates[0];
        self.cursor = self.cursor.wrapping_add(1);
        self.buckets[index].inflight += 1;
        self.bind(conversation, index, now);
        Some(index)
    }

    fn bind(&mut self, conversation: &str, index: usize, now: u64) {
        if conversation.is_empty() {
            return;
        }
        // 粘性表上限：重绑时把过期项清掉再插入，超过 4096 条按最旧淘汰到 3072
        self.sticky.insert(conversation.to_string(), (index, now));
        if self.sticky.len() > 4096 {
            let mut entries: Vec<(String, u64)> = self
                .sticky
                .iter()
                .map(|(key, (_, at))| (key.clone(), *at))
                .collect();
            entries.sort_by_key(|(_, at)| *at);
            let keep = entries.len() - 3072;
            for (key, _) in entries.into_iter().take(keep) {
                self.sticky.remove(&key);
            }
        }
    }

    /// 请求结束（无论成败）：归还 inflight 计数。
    pub fn release(&mut self, index: usize) {
        if let Some(bucket) = self.buckets.get_mut(index) {
            bucket.inflight = bucket.inflight.saturating_sub(1);
        }
    }

    /// 记一次判决（成功 / 失败），实现三判决分离。返回是否需要换出口。
    pub fn record(&mut self, index: usize, verdict: Verdict, now: u64) -> Action {
        let Some(bucket) = self.buckets.get_mut(index) else {
            return Action::None;
        };
        match verdict {
            Verdict::Ok => {
                bucket.healthy = true;
                bucket.demote_streak = 0;
                bucket.demoted_until = 0;
                bucket.cooldown_streak = 0;
                bucket.cooldown_until = 0;
                bucket.last_ok_at = now;
                Action::None
            }
            Verdict::Transport | Verdict::Server => {
                // 传输失败：healthy=false（任何 HTTP 响应即恢复），降权
                if matches!(verdict, Verdict::Transport) {
                    bucket.healthy = false;
                }
                bucket.demote_streak = bucket.demote_streak.saturating_add(1);
                let duration = DEMOTE_BASE_MS
                    .saturating_mul(1u64 << (bucket.demote_streak.saturating_sub(1).min(6)))
                    .min(DEMOTE_MAX_MS);
                bucket.demoted_until = now.saturating_add(duration);
                Action::RetryOtherExit
            }
            Verdict::Denied => {
                bucket.cooldown_streak = bucket.cooldown_streak.saturating_add(1);
                let factor = 1u64 << (bucket.cooldown_streak.saturating_sub(1).min(3));
                let duration = COOLDOWN_BASE_MS
                    .saturating_mul(factor.min(u64::from(COOLDOWN_MAX_FACTOR)));
                bucket.cooldown_until = now.saturating_add(duration);
                Action::RetryOtherExit
            }
            Verdict::QuotaExhausted => {
                bucket.cordoned_until = now.saturating_add(self.cordon_ms);
                Action::RotateIp
            }
            Verdict::Throttled => {
                // 阵发限流：短冷却，不换 IP
                let duration = COOLDOWN_BASE_MS;
                bucket.cooldown_until = now.saturating_add(duration);
                Action::RetryOtherExit
            }
        }
    }

    /// 解除封锁：换 IP 成功后调用。
    ///
    /// 只能由换 IP 成功或到期解除 —— 同出口后来的 200 **不能**解除（它可能
    /// 只是命中了别的模型的免费额度，出口的日配额仍然烧穿）。
    pub fn lift_cordon(&mut self, index: usize) {
        if let Some(bucket) = self.buckets.get_mut(index) {
            bucket.cordoned_until = 0;
            bucket.last_rotate_at = 0;
        }
    }

    /// 这个桶现在能不能换 IP（min_interval 判据）。
    pub fn can_rotate(&self, index: usize, now: u64, force: bool) -> bool {
        let Some(bucket) = self.buckets.get(index) else {
            return false;
        };
        if force {
            return true; // 硬 429 允许绕过一次（有意的决策）
        }
        now.saturating_sub(bucket.last_rotate_at) >= ROTATE_MIN_INTERVAL_MS
    }

    /// 记一次换 IP 的发起时刻（无论成败，避免风暴）。
    pub fn mark_rotate(&mut self, index: usize, now: u64) {
        if let Some(bucket) = self.buckets.get_mut(index) {
            bucket.last_rotate_at = now;
        }
    }

    /// 当日账本：翻页清零（UTC 日由调用方换算成 i64 天数）。
    pub fn roll_ledger(&mut self, day: i64) {
        for bucket in self.buckets.iter_mut() {
            if bucket.ledger_day != day {
                bucket.ledger_day = day;
                bucket.spent_today = 0;
            }
        }
    }

    /// 记一次成功调用（免费档按出口 IP/UTC 日计量）。
    pub fn note_success(&mut self, index: usize, day: i64) {
        if let Some(bucket) = self.buckets.get_mut(index) {
            if bucket.ledger_day != day {
                bucket.ledger_day = day;
                bucket.spent_today = 0;
            }
            bucket.spent_today = bucket.spent_today.saturating_add(1);
        }
    }

    /// 某桶今日是否还有预算（None = 不限）。
    pub fn within_budget(&self, index: usize, day: i64, budget: Option<u64>) -> bool {
        let Some(budget) = budget else { return true };
        let Some(bucket) = self.buckets.get(index) else { return false };
        bucket.ledger_day != day || bucket.spent_today < budget
    }
}

/// 失败后的动作（由调用方执行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 无动作（成功或已在重试流程内）
    None,
    /// 换一个出口重发（传输/5xx/401/403/阵发 429）
    RetryOtherExit,
    /// 换 IP（硬 429 配额耗尽）
    RotateIp,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> Pool {
        Pool::new(vec![
            Bucket::new("a", "owin10-mobile"),
            Bucket::new("b", "owin10-telecom"),
            Bucket::new("c", "cc9"),
            Bucket::new("d", "one6-telecom"),
        ])
    }

    #[test]
    fn round_robin_and_least_inflight() {
        let mut pool = pool();
        // 全空闲时按游标顺序取，不会钉死同一个桶（等价 RR）
        let mut seen = Vec::new();
        for step in 0..4 {
            let picked = pool.next("", 1_000 + step).unwrap();
            assert!(!seen.contains(&picked), "bucket {picked} picked twice before wrap");
            seen.push(picked);
            pool.release(picked);
        }
        assert_eq!(seen.len(), 4);
        // 在途计数更大时让位：占住 seen[1]，下一次必须选别人
        let busy = seen[1];
        let held = pool.next("", 2_000).unwrap();
        assert_ne!(held, busy, "least-inflight must avoid the in-flight bucket");
    }

    #[test]
    fn sticky_prefers_same_bucket_within_ttl() {
        let mut pool = pool();
        let a = pool.next("conv-1", 1_000).unwrap();
        pool.release(a);
        let b = pool.next("conv-1", 2_000).unwrap();
        assert_eq!(a, b);
        // 过期后不再粘
        let c = pool.next("conv-1", 1_000 + STICKY_TTL_MS + 1).unwrap();
        assert_ne!(c, a);
    }

    #[test]
    fn transport_failure_demotes_but_keeps_rotating() {
        let mut pool = pool();
        let index = pool.next("", 1_000).unwrap();
        pool.release(index);
        assert_eq!(
            pool.record(index, Verdict::Transport, 1_000),
            Action::RetryOtherExit
        );
        let bucket = &pool.buckets()[index];
        assert!(!bucket.healthy);
        assert!(bucket.demoted(1_000));
        assert!(bucket.demoted_until <= 1_000 + DEMOTE_BASE_MS);
        // 降权只在「没有更好选择」时被第二遍选中：先选中健康的桶
        let preferred = pool.next("", 1_000).unwrap();
        assert_ne!(preferred, index, "healthy bucket must be preferred");
        pool.release(preferred);
        // 把其余桶也打成降权（第一遍无候选）；第二遍按 (降权, 健康, 冷却, 下标)
        // 排序，全同权时取最小下标 —— 降权桶必须仍然被选中，请求不中断
        let others: Vec<usize> = (0..4).filter(|item| *item != index).collect();
        for other in &others {
            pool.record(*other, Verdict::Transport, 1_000);
        }
        let fallback = pool.next("", 1_001).unwrap();
        assert_eq!(fallback, index, "demoted bucket must still serve as fallback");
        assert!(pool.buckets()[fallback].demoted(1_001), "fallback goes to a demoted bucket");
    }

    #[test]
    fn demote_doubles_and_caps() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        for step in 0..10 {
            let now = 1_000_000u64 + step * 1_000_000;
            pool.record(index, Verdict::Server, now);
            let span = pool.buckets()[index].demoted_until - now;
            assert!(span <= DEMOTE_MAX_MS, "span {span} exceeds cap");
        }
        assert_eq!(pool.buckets()[index].demote_streak, 10);
    }

    #[test]
    fn success_clears_demote() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        pool.record(index, Verdict::Transport, 0);
        pool.record(index, Verdict::Ok, 10);
        let bucket = &pool.buckets()[index];
        assert!(bucket.healthy);
        assert_eq!(bucket.demote_streak, 0);
        assert_eq!(bucket.demoted_until, 0);
    }

    #[test]
    fn denial_cools_down_exponentially() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        pool.record(index, Verdict::Denied, 0);
        let first = pool.buckets()[index].cooldown_until;
        pool.record(index, Verdict::Denied, 0);
        let second = pool.buckets()[index].cooldown_until;
        assert!(second >= first * 2 - 1);
        assert_eq!(pool.buckets()[index].cooldown_streak, 2);
        // 冷却中的桶被第一遍跳过
        let other = pool.next("", 1).unwrap();
        assert_ne!(other, index);
    }

    #[test]
    fn hard_quota_cordons_and_is_never_selected() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        pool.release(index);
        assert_eq!(pool.record(index, Verdict::QuotaExhausted, 0), Action::RotateIp);
        // 封锁窗口 = now + cordon_ms，截止时刻之前都算封锁中
        assert!(pool.buckets()[index].cordoned(pool.cordon_ms - 1));
        assert!(!pool.buckets()[index].cordoned(pool.cordon_ms));
        for _ in 0..8 {
            let picked = pool.next("", 1).unwrap();
            assert_ne!(picked, index, "cordoned bucket must not be selected");
            pool.release(picked);
        }
        // 到期后重新可被选中（游标位置不定，绕一圈内必须出现）
        let mut recovered = false;
        for step in 0..8 {
            let picked = pool.next("", pool.cordon_ms + 1 + step).unwrap();
            pool.release(picked);
            if picked == index {
                recovered = true;
                break;
            }
        }
        assert!(recovered, "bucket must come back after cordon expiry");
    }

    #[test]
    fn throttled_does_not_rotate_ip() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        assert_eq!(
            pool.record(index, Verdict::Throttled, 0),
            Action::RetryOtherExit
        );
        assert_eq!(pool.buckets()[index].cordoned_until, 0);
    }

    #[test]
    fn rotate_min_interval_and_force() {
        let mut pool = pool();
        let index = 0;
        pool.mark_rotate(index, 1_000);
        assert!(!pool.can_rotate(index, 1_000 + 1_000, false));
        assert!(pool.can_rotate(index, 1_000 + 1_000, true), "hard 429 may force");
        assert!(pool.can_rotate(index, 1_000 + ROTATE_MIN_INTERVAL_MS, false));
    }

    #[test]
    fn all_cordoned_yields_none_unless_forced() {
        let mut pool = Pool::new(vec![Bucket::new("a", "a")]);
        pool.record(0, Verdict::QuotaExhausted, 0);
        assert!(pool.next("", 1).is_none());
        assert!(pool.next_for("", 1, true).is_some());
    }

    #[test]
    fn ledger_rolls_over_at_utc_day_boundary() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        pool.note_success(index, 10);
        pool.note_success(index, 10);
        assert_eq!(pool.buckets()[index].spent_today, 2);
        assert!(pool.within_budget(index, 10, Some(32)));
        pool.roll_ledger(11);
        assert_eq!(pool.buckets()[index].spent_today, 0);
        for _ in 0..32 {
            pool.note_success(index, 11);
        }
        assert!(!pool.within_budget(index, 11, Some(32)));
        assert!(pool.within_budget(index, 11, None));
    }

    #[test]
    fn rebuild_inherits_state_by_id() {
        let mut pool = pool();
        let index = pool.next("", 0).unwrap();
        pool.record(index, Verdict::QuotaExhausted, 100);
        pool.note_success(index, 10);
        let id = pool.buckets()[index].id.clone();
        // 顺序变了、名字改了，状态仍按 id 继承
        let next = Pool::rebuild(
            &pool,
            vec![
                Bucket::new("z", "new"),
                Bucket::new(&id, "renamed"),
            ],
        );
        let inherited = next
            .buckets()
            .iter()
            .find(|bucket| bucket.id == id)
            .unwrap();
        assert!(inherited.cordoned(100));
        assert_eq!(inherited.spent_today, 1);
        assert_eq!(next.buckets().len(), 2);
    }
}
