//! 批量签到「什么时候不再开新账号」：到时间预算，或者被叫停。
//!
//! 「签一个账号」在父模块的 `checkin_for`，这里不碰；这里只管在两个账号之间看一眼
//! 该不该停，以及停下来之后把「还有多少没轮到」如实带回给调用方。
//!
//! 定时签到那一侧不设预算、也不可叫停（`BatchControl::default()`），形态与以前一致：
//! 它本来就在自己的调度任务里，不受管理请求超时的约束。

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use super::failure_of;
use crate::server::core::account_store::checkin_state::checked_in_today;

/// 手动批量一轮的时间预算。
///
/// 桌面壳转发管理请求的上限是 60 秒（`gateway::REQUEST_TIMEOUT_MS`），账号多、上游慢的
/// 时候一整轮会超过它：请求被掐断，这一轮半途而废，也不留汇总。留 15 秒给最后一个
/// 账号收尾，其余时间一到就不再开新账号，带着已有的结果先回来。
pub const MANUAL_BATCH_BUDGET: Duration = Duration::from_secs(45);

/// 这一轮为什么没签完。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StopReason {
    /// 时间预算用完
    Deadline,
    /// 被叫停
    Cancelled,
}

/// 叫停标志：`POST /api/accounts/checkin/cancel` 置位，执行体在两个账号之间看一眼。
#[derive(Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn is_same(&self, other: &CancelFlag) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// 一轮批量的进度，给界面看「走到哪了」：`step_through` 开头记下总数，每签完一个账号走一格。
#[derive(Debug, Default)]
pub struct Progress {
    total: AtomicUsize,
    done: AtomicUsize,
    failed: AtomicUsize,
}

impl Progress {
    fn begin(&self, total: usize) {
        self.total.store(total, Ordering::SeqCst);
    }

    fn advance(&self, row: &Value) {
        self.done.fetch_add(1, Ordering::SeqCst);
        if failure_of(row).is_some() {
            self.failed.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// `(这一轮的账号总数, 已处理的, 其中失败的)`
    pub fn snapshot(&self) -> (usize, usize, usize) {
        (
            self.total.load(Ordering::SeqCst),
            self.done.load(Ordering::SeqCst),
            self.failed.load(Ordering::SeqCst),
        )
    }
}

/// 一轮批量的「什么时候停」与「走到哪了」。停的条件与进度都可选；停的条件都不给 = 一路签到底。
#[derive(Clone, Default)]
pub struct BatchControl {
    deadline: Option<Instant>,
    cancel: Option<CancelFlag>,
    progress: Option<Arc<Progress>>,
}

impl BatchControl {
    /// 到时间就停：从现在起 `budget` 之后不再开新账号。
    pub fn within(budget: Duration) -> Self {
        Self {
            deadline: Some(Instant::now() + budget),
            cancel: None,
            progress: None,
        }
    }

    /// 可被叫停：`flag` 置位之后不再开新账号。
    pub fn cancellable(mut self, flag: CancelFlag) -> Self {
        self.cancel = Some(flag);
        self
    }

    /// 报进度：`step_through` 把总数与每个账号的结果记到 `progress` 上。
    pub fn reporting(mut self, progress: Arc<Progress>) -> Self {
        self.progress = Some(progress);
        self
    }

    /// 只给用例看：这一轮有没有带时间预算
    #[cfg(test)]
    pub(crate) fn has_deadline(&self) -> bool {
        self.deadline.is_some()
    }

    /// 现在该不该停。
    pub fn stop_reason(&self) -> Option<StopReason> {
        if self.cancel.as_ref().is_some_and(CancelFlag::is_cancelled) {
            return Some(StopReason::Cancelled);
        }
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            .then_some(StopReason::Deadline)
    }
}

/// 一轮批量的结果：处理过的账号与它们的结果行、没轮到的账号、为什么停。
#[derive(Default)]
pub(crate) struct BatchRun {
    /// 处理过的账号（含暂缓的），按原顺序，与 `rows` 一一对应
    pub done: Vec<Value>,
    pub rows: Vec<Value>,
    pub remaining: Vec<Value>,
    pub stopped: Option<StopReason>,
}

fn is_deferred(row: &Value) -> bool {
    row.get("deferred").and_then(Value::as_bool) == Some(true)
}

impl BatchRun {
    /// 真正打出去的账号：处理过的里面去掉暂缓的行（插件正在安装、自动签到暂缓）。
    pub(crate) fn executed(&self) -> Vec<Value> {
        self.done
            .iter()
            .zip(&self.rows)
            .filter(|(_, row)| !is_deferred(row))
            .map(|(account, _)| account.clone())
            .collect()
    }

    /// 没签完时的两个说明字段（`stopped` / `remaining`）；签完了是空对象 ——
    /// 应答与签到历史台账都不多出键。
    pub(crate) fn stop_fields(&self) -> Value {
        match self.stopped {
            Some(reason) => serde_json::json!({
                "stopped": reason,
                "remaining": self.remaining.len(),
            }),
            None => serde_json::json!({}),
        }
    }
}

/// 逐个处理 `targets`：每开一个之前看一眼 `control`，该停就停，剩下的原样交回。
///
/// `step` 是「签一个账号」：返回它的结果行。带 `deferred: true` 的行没有真的打出去。
pub(crate) async fn step_through<F, Fut>(
    targets: Vec<Value>,
    control: &BatchControl,
    mut step: F,
) -> BatchRun
where
    F: FnMut(Value) -> Fut,
    Fut: Future<Output = Value>,
{
    let mut run = BatchRun {
        done: Vec::with_capacity(targets.len()),
        rows: Vec::with_capacity(targets.len()),
        ..BatchRun::default()
    };
    if let Some(progress) = &control.progress {
        progress.begin(targets.len());
    }
    let mut pending = targets.into_iter();
    for account in pending.by_ref() {
        if let Some(reason) = control.stop_reason() {
            run.stopped = Some(reason);
            run.remaining.push(account);
            break;
        }
        let row = step(account.clone()).await;
        if let Some(progress) = &control.progress {
            progress.advance(&row);
        }
        run.done.push(account);
        run.rows.push(row);
    }
    run.remaining.extend(pending);
    run
}

/// 把「没签完」的说明字段并进 `value`（应答或台账记录）；签完了原样返回。
pub(crate) fn with_stop_fields(mut value: Value, fields: &Value) -> Value {
    if let Some(fields) = fields.as_object() {
        if let Some(object) = value.as_object_mut() {
            for (key, field) in fields {
                object.insert(key.clone(), field.clone());
            }
        }
    }
    value
}

/// 今天还没签的排前面（组内保持原顺序）：一轮被预算或叫停截断之后再点一次，先轮到
/// 剩下的，不会每次都从头把签过的再走一遍。判据与补签同一份（`checked_in_today`）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn unfinished_first(targets: &mut [Value]) {
    targets.sort_by_key(checked_in_today);
}

/// 批量签到排序（组内保持原顺序）：
///   1. 今天还没签的排前面（`checked_in_today == false`），与 [`unfinished_first`] 同一口径；
///   2. 同一完成度分组内，无需人工人机验证的提供商排前面，声明了 `claim_verification`
///      （如小浣熊、ZCode）的提供商集中排在后面；
///   3. 同一提供商分组内，没有历史 `captcha` 标记的账号排前面，已知需要人工滑块的账号
///      集中排在后面连续处理。
///
/// 这样整批签到时，无需滑块或无感可过的账号先快速完成，不会被中间的人机验证弹窗卡住；
/// 需要手动滑块的账号集中在末尾连续出现，减少中途反复等待。
pub(crate) fn prioritize_targets<F>(
    targets: &mut [Value],
    interactive_providers: &[String],
    mut defer_captcha: F,
) where
    F: FnMut(&Value) -> bool,
{
    targets.sort_by_key(|account| {
        let done_today = checked_in_today(account);
        let provider = super::provider_of(account);
        let interactive = interactive_providers
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(provider));
        let prior_captcha = defer_captcha(account);
        (done_today, interactive, prior_captcha)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn targets(count: usize) -> Vec<Value> {
        (0..count)
            .map(|index| json!({ "id": format!("a{index}") }))
            .collect()
    }

    fn ids(accounts: &[Value]) -> Vec<&str> {
        accounts
            .iter()
            .filter_map(|account| account["id"].as_str())
            .collect()
    }

    async fn sign(account: Value) -> Value {
        json!({ "id": account["id"], "claim": { "success": true } })
    }

    /// 不设预算、不可叫停：一路签到底。
    #[test]
    fn an_unbounded_batch_signs_every_target() {
        crate::test_support::runtime().block_on(async {
            let run = step_through(targets(3), &BatchControl::default(), sign).await;
            assert_eq!(run.stopped, None);
            assert_eq!(run.rows.len(), 3);
            assert_eq!(ids(&run.executed()), ["a0", "a1", "a2"]);
            assert!(run.remaining.is_empty());
            assert_eq!(run.stop_fields(), json!({}), "签完了不多出说明字段");
        });
    }

    /// 时间预算用完就不再开新账号，没轮到的原样交回；预算还没到就照常签完。
    #[test]
    fn a_batch_stops_at_its_deadline_and_hands_back_what_is_left() {
        crate::test_support::runtime().block_on(async {
            let run = step_through(targets(3), &BatchControl::within(Duration::ZERO), sign).await;
            assert_eq!(run.stopped, Some(StopReason::Deadline));
            assert!(run.rows.is_empty(), "预算已经用完，不该再开新账号");
            assert_eq!(ids(&run.remaining), ["a0", "a1", "a2"]);
            assert_eq!(
                run.stop_fields(),
                json!({ "stopped": "deadline", "remaining": 3 })
            );

            let run = step_through(
                targets(3),
                &BatchControl::within(Duration::from_secs(60)),
                sign,
            )
            .await;
            assert_eq!(run.stopped, None);
            assert_eq!(run.rows.len(), 3);
            assert!(run.remaining.is_empty());
        });
    }

    /// 叫停之后不再开新账号；叫停之前已经签了的照常留在结果里。
    #[test]
    fn a_cancelled_batch_stops_before_the_next_account() {
        crate::test_support::runtime().block_on(async {
            let flag = CancelFlag::new();
            let control = BatchControl::within(Duration::from_secs(60)).cancellable(flag.clone());
            // 第一个账号签完的当下被叫停
            let run = step_through(targets(3), &control, |account| {
                flag.cancel();
                sign(account)
            })
            .await;
            assert_eq!(run.stopped, Some(StopReason::Cancelled));
            assert_eq!(ids(&run.rows), ["a0"]);
            assert_eq!(ids(&run.remaining), ["a1", "a2"]);
            assert_eq!(
                run.stop_fields(),
                json!({ "stopped": "cancelled", "remaining": 2 })
            );
        });
    }

    /// 没有真的打出去的行（暂缓）不算进「打出去的账号」。
    #[test]
    fn a_deferred_row_is_not_counted_as_executed() {
        crate::test_support::runtime().block_on(async {
            let run = step_through(targets(3), &BatchControl::default(), |account| async move {
                if account["id"] == "a1" {
                    json!({ "id": account["id"], "deferred": true })
                } else {
                    json!({ "id": account["id"] })
                }
            })
            .await;
            assert_eq!(run.rows.len(), 3);
            assert_eq!(ids(&run.done), ["a0", "a1", "a2"], "暂缓的账号也算处理过");
            assert_eq!(ids(&run.executed()), ["a0", "a2"]);
        });
    }

    /// 说明字段并进应答 / 台账记录；签完了不多出键。
    #[test]
    fn stop_fields_merge_into_the_summary_only_when_stopped() {
        let stopped = BatchRun {
            stopped: Some(StopReason::Deadline),
            remaining: targets(4),
            ..BatchRun::default()
        };
        let merged = with_stop_fields(json!({ "total": 1, "results": [] }), &stopped.stop_fields());
        assert_eq!(merged["stopped"], "deadline");
        assert_eq!(merged["remaining"], 4);
        assert_eq!(merged["total"], 1, "原有的键不动");

        let finished = BatchRun::default();
        let untouched = with_stop_fields(json!({ "total": 3 }), &finished.stop_fields());
        assert_eq!(untouched, json!({ "total": 3 }), "签完了不多出键");
    }

    /// 今天还没签的排前面，组内保持原顺序：一轮被预算或叫停截断之后再点一次，
    /// 先轮到剩下的，不会每次都从头把签过的再走一遍。
    #[test]
    fn unfinished_accounts_go_first_and_keep_their_order() {
        let now = crate::server::logging::now_ms();
        let day: i64 = 86_400_000;
        let mut targets = vec![
            json!({ "id": "done-today", "checkinAt": now }),
            json!({ "id": "never" }),
            json!({ "id": "done-yesterday", "checkinAt": now - day }),
            json!({ "id": "done-today-2", "checkedInToday": true }),
            json!({ "id": "never-2" }),
        ];
        unfinished_first(&mut targets);
        assert_eq!(
            ids(&targets),
            ["never", "done-yesterday", "never-2", "done-today", "done-today-2"]
        );
    }

    fn success(account: Value) -> Value {
        json!({ "id": account["id"], "claim": { "success": true } })
    }

    /// 带进度的控制项：开头记下总数，每签完一个账号走一格，失败的单独计；
    /// 停下来的时候只算真签过的。
    #[test]
    fn progress_advances_after_each_account() {
        crate::test_support::runtime().block_on(async {
            let progress = Arc::new(Progress::default());
            let control = BatchControl::default().reporting(progress.clone());
            step_through(targets(3), &control, |account| async move {
                if account["id"] == "a1" {
                    json!({ "id": account["id"], "error": "boom" })
                } else {
                    success(account)
                }
            })
            .await;
            assert_eq!(progress.snapshot(), (3, 3, 1));

            let stopped = Arc::new(Progress::default());
            let control = BatchControl::within(Duration::ZERO).reporting(stopped.clone());
            step_through(targets(3), &control, |account| async move { success(account) }).await;
            assert_eq!(stopped.snapshot(), (3, 0, 0), "预算已经用完，一个都没签");
        });
    }

    /// 批量排序：未签优先于已签；同组内非人机验证提供商先跑，需人机验证提供商集中排后；
    /// 同一提供商内上次触发滑块（captcha）的账号排在无标记账号之后，各组内保持原顺序。
    #[test]
    fn prioritize_targets_runs_fast_accounts_before_interactive_and_captcha_accounts() {
        let now = crate::server::logging::now_ms();
        let interactive = vec!["raccoon".to_string(), "zcode".to_string()];
        let mut targets = vec![
            json!({ "id": "rc-done", "provider": "raccoon", "checkinAt": now }),
            json!({ "id": "rc-captcha-1", "provider": "raccoon" }),
            json!({ "id": "wb-1", "provider": "workbuddy" }),
            json!({ "id": "rc-normal-1", "provider": "raccoon" }),
            json!({ "id": "wb-done", "provider": "workbuddy", "checkedInToday": true }),
            json!({ "id": "ca-1", "provider": "codearts" }),
            json!({ "id": "rc-captcha-2", "provider": "raccoon" }),
            json!({ "id": "rc-normal-2", "provider": "raccoon" }),
        ];
        prioritize_targets(&mut targets, &interactive, |account| {
            account["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("rc-captcha"))
        });
        assert_eq!(
            ids(&targets),
            [
                "wb-1",
                "ca-1",
                "rc-normal-1",
                "rc-normal-2",
                "rc-captcha-1",
                "rc-captcha-2",
                "wb-done",
                "rc-done",
            ]
        );
    }
}
