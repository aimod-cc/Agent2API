//! 后台任务的**持久化排期**与执行占位（跨重启、跨实例）。
//!
//! ── 这个模块解决什么问题 ─────────────────────────────────────
//! 改造前后台任务的排期只活在内存里（`scheduled_tasks` 的 `RUNS`）：进程一重启
//! 就清零，首轮又被排到「现在」，于是**每次打开软件都会把上游打一遍** ——
//! 一分钟内重开几次，GitHub 的匿名限额（60 次/小时，按出口 IP 计）就被同一台
//! 机器重复消耗；余额查询、模型刷新、凭证维护同理，账号越多代价越大。
//!
//! 本模块把「上次尝试 / 上次成功 / 下次执行 / 失败冷却」落进统一库的 `kv`
//! （键 `backgroundTaskState`，见 `db::schema` 的保留键清单），于是：
//!   - **重启不重置节奏**：10:00 查过更新（间隔 20 分钟），10:05、10:10 反复
//!     重启都不再查，仍等到 10:20；
//!   - **停机期间只补一次**：休眠 / 关机错过的那一轮在启动后跑一次，不补跑
//!     期间的每一轮；
//!   - **失败有冷却**：普通任务按连续失败次数延长等待（上限一天）；更新查询
//!     只保留自动排期，GitHub 限流由请求层按线路保存，不能让一条线路阻塞整轮。
//!
//! ── 硬约束：请求发出**之前**就记一笔尝试 ─────────────────────
//! `claim` 在返回执行权之前就把 `lastAttemptAt` / `nextRunAt` 写进库。理由：
//! 只在成功后记录的话，「请求途中被杀 / 失败 / 上游超时」这几条路径都会留下
//! 一个「没跑过」的状态，下次启动立刻重试 —— 那正是本模块要消灭的行为。
//! 代价是「失败的那一次也占用了本轮排期」，由失败冷却（`retry_at`）另行表达。
//!
//! ── 执行占位（lease）：进程被杀也不会卡死 ────────────────────
//! 同一个任务同时只允许一轮真实请求（占位 + 心跳续租 90 秒）。占位**带过期
//! 时间**而不是一个布尔：进程崩溃 / 强杀后没有人来清标志，只有租约到期才
//! 会释放 —— 布尔形态会让任务永远卡在「执行中」。心跳任务随 `RunGuard` 一起
//! 结束，正常收尾（`finish`）与中途取消（`Drop`）都会释放占位。
//!
//! ── 为什么键名不带任务前缀、值整份存一个对象 ────────────────
//! `kv` 的固定键必须登记进 `db::schema::RESERVED_KV_KEYS`（配置写入靠它排除
//! 「不归我管」的键），一条任务一个键要登记四五项，撞名核对面随之扩大；整份
//! 存一个对象只加一项，且新增任务不必再动 schema 那份清单。写入是「读改写
//! 整份」，但整段在一把写事务内完成（`Db::with_mut` + `IMMEDIATE`），不会丢
//! 别的任务的更新 —— 写入本身也是低频动作（每轮一次，加上 30 秒一次的心跳）。
//!
//! ── 大体积缓存值不进这一行（issue #1226）──────────────────────
//! 「整份存一个对象」的前提是这份对象很小。插件目录（官网 / 社区 / 自定义源，
//! 含整份 base64 图标）曾经也塞在各自任务的 `value` 里，于是这一行涨到 1MB+，
//! 每 30 秒一次的占位心跳都要把整份目录重新序列化、写盘并等 WAL checkpoint ——
//! 在机械盘上唯一的 SQLite 连接锁被拖住几十秒，整个网关随之冻结。现在这类键
//! 的 `value` 由 `storage` 拆到伴生键 `kv.backgroundTaskValues`，且只在目录真的
//! 变化时才写；排期行回到几十 KB。内存形态（`TaskState.value`）不变，调用方无感。
//!
//! ── 双实例共用同一个库 ──────────────────────────────────────
//! 桌面壳允许开发版与正式版并存（端口与 identifier 各自独立），两者共用同一个
//! 配置目录与数据库。因此「判定到期 → 占用」必须在一个写事务里完成
//! （`TransactionBehavior::Immediate` 先拿写锁再读），否则两个进程会在同一
//! 毫秒各发一次请求。
//!
//! ── 硬约束：持锁期间不打日志 ────────────────────────────────
//! 与 `config::sql` / `providers::catalog_cache` 同一条：`Db::with*` 拿的是
//! 全局唯一的连接锁，而 `logging::log` / `verbose` 要往同一个库写 `logs` 表
//! —— `std::sync::Mutex` 不可重入，在闭包里打日志会当场死锁。本模块的日志
//! 一律在闭包之外打（`now_ms` 只读时钟，不算 IO）。

mod storage;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use self::storage::change;
use crate::server::db::Db;
use crate::server::logging;

/// 执行占位的租约时长：心跳每 30 秒续一次，留三倍余量。
///
/// 为什么不是「任务预计最长多久」：一轮凭证维护可能跨十几个账号的网络请求，
/// 几分钟是正常的。租约只需满足「活着的那一轮不会被人抢走」，过期时间由心跳
/// 不断推后；真正的兜底场景是**进程被杀**，那时 90 秒后自动放行。
const LEASE_MS: i64 = 90_000;

/// 失败退避的上限（一天）：上游长期不可用时也要保证每天试一次，
/// 否则「上游恢复了我却还在等」会变成需要重启才能恢复的故障。
const MAX_BACKOFF_MS: i64 = 24 * 60 * 60_000;
static DB: OnceLock<Option<Db>> = OnceLock::new();
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum FailureBackoff {
    #[default]
    Exponential,
    UpstreamOnly,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TaskState {
    pub last_attempt_at: i64,
    pub last_run_at: i64,
    pub last_success_at: i64,
    pub last_result: Option<String>,
    pub last_error: Option<String>,
    pub next_run_at: i64,
    pub retry_at: i64,
    pub failures: u32,
    pub value: Option<Value>,
    failure_backoff: FailureBackoff,
    interval_ms: i64,
    lease_until: i64,
    owner: String,
}

impl TaskState {
    pub fn running(&self) -> bool {
        !self.owner.is_empty() && self.lease_until > logging::now_ms()
    }

    pub fn due_at(&self) -> i64 {
        self.next_run_at.max(self.retry_at).max(self.lease_until)
    }

    pub fn waiting_message(&self) -> String {
        self.describe_wait(false)
    }

    /// 手动触发**越过失败冷却**时用的那一条（见 [`ManualBackoff::Bypass`]）。
    ///
    /// 冷却还在只说明「上一轮为什么没成功」，不构成「现在不能试」—— 这时真正
    /// 挡住这一轮的通常只是在途占位或最短请求间隔。照 [`waiting_message`] 的
    /// 算法会把用户往「几小时后再试」引，而实际一秒后就能再点一次。
    pub fn waiting_message_bypassing(&self) -> String {
        self.describe_wait(true)
    }

    pub(super) fn without_value(&self) -> Self {
        Self {
            last_attempt_at: self.last_attempt_at,
            last_run_at: self.last_run_at,
            last_success_at: self.last_success_at,
            last_result: self.last_result.clone(),
            last_error: self.last_error.clone(),
            next_run_at: self.next_run_at,
            retry_at: self.retry_at,
            failures: self.failures,
            value: None,
            failure_backoff: self.failure_backoff,
            interval_ms: self.interval_ms,
            lease_until: self.lease_until,
            owner: self.owner.clone(),
        }
    }

    pub(super) fn use_source_backoff(&mut self) -> bool {
        let changed = self.failure_backoff != FailureBackoff::UpstreamOnly || self.retry_at != 0;
        self.failure_backoff = FailureBackoff::UpstreamOnly;
        self.retry_at = 0;
        let scheduled_at = self.last_run_at.max(self.last_attempt_at)
            .saturating_add(self.interval_ms.max(0));
        let next_run_at = self.next_run_at.min(scheduled_at);
        let changed = changed || self.next_run_at != next_run_at;
        self.next_run_at = next_run_at;
        changed
    }

    fn describe_wait(&self, backoff_bypassed: bool) -> String {
        if self.running() {
            return "任务正在执行中，请稍候".to_string();
        }
        let seconds = ((self.retry_at - logging::now_ms()).max(0) + 999) / 1000;
        if seconds > 0 && !backoff_bypassed {
            format!("请求处于冷却期，请在 {seconds} 秒后重试")
        } else {
            "刚刚已执行，请稍后重试".to_string()
        }
    }

    fn adjust_clock(&mut self, now: i64) {
        if self.last_attempt_at <= now + 60_000 {
            return;
        }
        // 系统时钟回拨时保留剩余等待量，不能把未来的旧时间当作无限期冷却。
        let shift = self.last_attempt_at - now;
        self.last_attempt_at = now;
        self.last_run_at = (self.last_run_at - shift).max(0);
        self.last_success_at = (self.last_success_at - shift).max(0);
        self.next_run_at = (self.next_run_at - shift).max(now);
        self.retry_at = (self.retry_at - shift).max(0);
        self.lease_until = (self.lease_until - shift).max(0);
    }
}

pub fn install(db: Option<Db>) {
    let _ = DB.set(db);
}

pub fn is_installed() -> bool {
    DB.get().and_then(Option::as_ref).is_some()
}

/// 当状态库已安装时在单次写事务中批量变更任务状态；未初始化时安全跳过。
pub fn mutate_if_ready(mutate: impl FnOnce(&mut HashMap<String, TaskState>) -> bool) -> Result<bool, String> {
    if !is_installed() {
        return Ok(false);
    }
    storage::mutate_all(mutate)
}

fn database() -> Result<&'static Db, String> {
    DB.get()
        .and_then(Option::as_ref)
        .ok_or_else(|| "任务状态数据库不可用，未发送后台请求".to_string())
}

pub fn read(key: &str) -> Result<TaskState, String> {
    Ok(read_all_shared()?.get(key).cloned().unwrap_or_default())
}

pub fn read_all() -> Result<HashMap<String, TaskState>, String> {
    Ok((*read_all_shared()?).clone())
}

pub fn read_all_shared() -> Result<std::sync::Arc<HashMap<String, TaskState>>, String> {
    storage::read_all_shared()
}

pub fn store_value(key: &str, value: Value) -> Result<(), String> {
    change(key, |state| state.value = Some(value)).map(|_| ())
}

pub(crate) fn update_value(key: &str, update: impl FnOnce(&mut Value)) -> Result<Value, String> {
    change(key, |state| update(state.value.get_or_insert(Value::Null)))
        .map(|state| state.value.unwrap_or(Value::Null))
}

/// 记录一次**外部发起**的真实请求（用户手动点的那一轮）：把定时排期顺延一个
/// 间隔，避免「刚点完、到点或重启后又立刻再跑一遍」。
///
/// 正在执行的那一轮（占位仍有效）不动 —— 那正是它自己的排期，由 `RunGuard`
/// 在收尾时统一写。失败也不改冷却：手动动作不该把上游的限流冷却提前解除。
pub fn note_external_run(key: &str, interval_ms: i64) -> Result<(), String> {
    change(key, |state| {
        if state.running() {
            return;
        }
        let now = logging::now_ms();
        state.adjust_clock(now);
        state.last_attempt_at = now;
        state.next_run_at = now.saturating_add(interval_ms).max(state.retry_at);
    })
    .map(|_| ())
}

/// 把排期置为「现在就到期」（用户在界面上刚把任务从关闭拨到开启时调用）。
///
/// 与 `note_external_run` 的区别是**要不要顺延**：那一条是「刚真跑过一轮」，
/// 这一条是「用户明确要求这条任务开始工作」—— 后者保留改造前「开启即跑一次」
/// 的语义，不受上次尝试时间影响（只有失败冷却仍然优先：`due_at` 取两者的较大值）。
pub fn schedule_now(key: &str) -> Result<(), String> {
    change(key, |state| {
        let now = logging::now_ms();
        state.adjust_clock(now);
        state.next_run_at = now;
    })
    .map(|_| ())
}

/// 清除一条任务的**失败冷却**（`retry_at` 归零），不动排期与最近尝试时间。
///
/// 用途：调用方确认上次失败的前提已经改变，例如更新时更换出网代理。
/// 清除等待后即可按任务原有规则重新执行。
///
/// 排期（`next_run_at`）**保持不动**：定时任务仍按自己的间隔跑，这条函数只解开
/// 「现在不让试」的那把锁。`adjust_clock` 与其它入口一样先跑一遍，防系统时钟
/// 回拨把旧时间当成无限期冷却。
pub fn clear_cooldown(key: &str) -> Result<(), String> {
    change(key, |state| {
        let now = logging::now_ms();
        state.adjust_clock(now);
        state.retry_at = 0;
    })
    .map(|_| ())
}

/// 改间隔以最近一次尝试/完成为起点，不因重启或开关切换重新计时。
pub fn reschedule(key: &str, interval_ms: i64) -> Result<(), String> {
    change(key, |state| {
        let now = logging::now_ms();
        state.adjust_clock(now);
        state.interval_ms = interval_ms;
        let anchor = state.last_run_at.max(state.last_attempt_at);
        state.next_run_at = if anchor > 0 { anchor.saturating_add(interval_ms) } else { now };
        state.next_run_at = state.next_run_at.max(state.retry_at);
    })
    .map(|_| ())
}

pub enum Claim {
    Acquired(RunGuard),
    Deferred(TaskState),
}

/// 手动触发**越不越过失败冷却**（[`claim`] 的显式入参）。
///
/// 两种语义在仓库里同时存在，而且各有理由 —— 所以它不藏在 `manual` 里顺带决定：
///   - [`ManualBackoff::Respect`]：冷却记的是**上游配额桶什么时候恢复**
///     （检查更新的 GitHub 限额匿名按出口 IP 计、带令牌按用户计）。提前打一次
///     只会再吃一次 403，还把恢复时刻重新顶到未来，不如如实告诉用户还要等多久；
///   - [`ManualBackoff::Bypass`]：冷却记的是**上一轮为什么没成功**（模型目录按
///     上游逐个 401 / 5xx 退避；凭证维护按账号失败退避）。用户按下
///     「获取模型」/「立即执行」的预期就是「现在真打一次」，而且按按钮往往正是
///     因为刚把那个原因修好（重新导入登录态、换账号、把坏账号删了）—— 继续拿旧
///     结论挡着，界面上只会留着上一次的错误文案，看起来就是按钮坏了。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualBackoff {
    Respect,
    Bypass,
}

/// 判定到期并占位（两种结果都是 `Ok`：Deferred 不是错误，只是这轮不该跑）。
///
/// `manual`（用户主动触发）跳过普通排期；**是否连失败冷却一起跳过**由 `backoff`
/// 决定（见 [`ManualBackoff`]，逐个调用点自选）。
///
/// 在途占位与最短请求间隔**手动也不越过**：前者防同一时刻两个入口（或两个进程）
/// 并排打上游，后者是「同一家一秒内不重复打」的底线 —— 冷却可以商量，并发与连点
/// 不行：用户连点按钮时，真正保护上游的是这两条，而不是那个动辄几小时的冷却。
pub fn claim(
    key: &str,
    interval_ms: i64,
    manual: bool,
    backoff: ManualBackoff,
    min_gap_ms: i64,
) -> Result<Claim, String> {
    let now = logging::now_ms();
    let owner = format!(
        "{}-{now}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let mut acquired = false;
    let state = change(key, |state| {
        state.adjust_clock(now);
        let earliest = state.last_attempt_at.saturating_add(min_gap_ms);
        let cooling = state.retry_at > now && !(manual && backoff == ManualBackoff::Bypass);
        if state.running() || now < earliest || cooling || (!manual && now < state.next_run_at) {
            return;
        }
        acquired = true;
        state.last_attempt_at = now;
        state.interval_ms = interval_ms;
        state.next_run_at = now.saturating_add(interval_ms);
        state.lease_until = now.saturating_add(LEASE_MS);
        state.owner = owner.clone();
    })?;
    if !acquired {
        return Ok(Claim::Deferred(state));
    }
    let heartbeat_key = key.to_string();
    let heartbeat_owner = owner.clone();
    let heartbeat = crate::spawn_task(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let result = change(&heartbeat_key, |state| {
                if state.owner == heartbeat_owner {
                    state.lease_until = logging::now_ms().saturating_add(LEASE_MS);
                }
            });
            if !matches!(result, Ok(state) if state.owner == heartbeat_owner) {
                break;
            }
        }
    });
    Ok(Claim::Acquired(RunGuard {
        key: key.to_string(),
        owner,
        heartbeat,
        finished: false,
    }))
}

pub struct RunGuard {
    key: String,
    owner: String,
    heartbeat: tokio::task::JoinHandle<()>,
    finished: bool,
}

impl RunGuard {
    pub fn finish(
        self,
        success: bool,
        summary: String,
        value: Option<Value>,
        retry_at: i64,
        interval_ms: i64,
    ) -> Result<TaskState, String> {
        self.finish_inner(success, summary, value, retry_at, interval_ms, None)
    }

    /// 固定时刻任务的收尾：`next_run_at` 精确对齐下一轮计划点，失败退避使用短上限以免锁死下一轮排程。
    pub fn finish_scheduled(
        self,
        success: bool,
        summary: String,
        value: Option<Value>,
        next_run_at: i64,
        backoff_base_ms: i64,
    ) -> Result<TaskState, String> {
        self.finish_inner(success, summary, value, 0, backoff_base_ms, Some(next_run_at))
    }

    fn finish_inner(
        mut self,
        success: bool,
        summary: String,
        value: Option<Value>,
        retry_at: i64,
        interval_ms: i64,
        fixed_next_run_at: Option<i64>,
    ) -> Result<TaskState, String> {
        self.heartbeat.abort();
        let result = change(&self.key, |state| {
            if state.owner != self.owner {
                return;
            }
            let now = logging::now_ms();
            state.last_run_at = now;
            state.last_result = Some(summary.clone());
            state.interval_ms = if fixed_next_run_at.is_some() { 0 } else { interval_ms };
            if success {
                state.last_success_at = now;
                state.last_error = None;
                state.failures = 0;
                state.retry_at = retry_at;
            } else {
                state.last_error = Some(summary);
                state.failures = state.failures.saturating_add(1);
                state.retry_at = match state.failure_backoff {
                    FailureBackoff::UpstreamOnly => retry_at,
                    FailureBackoff::Exponential if fixed_next_run_at.is_some() => {
                        let multiplier = 1_i64 << state.failures.saturating_sub(1).min(4);
                        let delay = interval_ms.max(60_000).saturating_mul(multiplier).min(15 * 60_000);
                        retry_at.max(now.saturating_add(delay))
                    }
                    FailureBackoff::Exponential => {
                        let multiplier = 1_i64 << state.failures.saturating_sub(1).min(10);
                        let delay = interval_ms.max(60_000).saturating_mul(multiplier).min(MAX_BACKOFF_MS);
                        retry_at.max(now.saturating_add(delay))
                    }
                };
            }
            if let Some(value) = value {
                state.value = Some(value);
            }
            state.next_run_at = match fixed_next_run_at {
                Some(next) => next,
                None => now.saturating_add(interval_ms).max(state.retry_at),
            };
            state.owner.clear();
            state.lease_until = 0;
        });
        self.finished = result.is_ok();
        result
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.heartbeat.abort();
        if self.finished {
            return;
        }
        let _ = change(&self.key, |state| {
            if state.owner == self.owner {
                state.owner.clear();
                state.lease_until = 0;
                state.last_result = Some("上次执行中断，保留原有排期".to_string());
            }
        });
    }
}
