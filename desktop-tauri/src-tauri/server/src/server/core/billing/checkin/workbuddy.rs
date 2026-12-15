use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::billing::BillingService;
use crate::server::core::plugin_host;
use crate::server::core::providers::{adapter::adapter_by_id, DEFAULT_PROVIDER_ID};
use crate::server::logging;

use super::{claim_result, provider_of};

const STREAK_TASK_ID: &str = "growth-streak";
const STREAK_ACCOUNT_GAP: Duration = Duration::from_millis(200);

pub(super) async fn checkin(
    store: &AccountStore,
    billing: &BillingService,
    id: String,
    name: Value,
    display: &str,
) -> Value {
    let Some(entry) = store.get_session_by_id(&id) else {
        return json!({
            "id": id,
            "name": name,
            "claim": Value::Null,
            "error": "没有可用凭证",
        });
    };
    let claim = billing
        .claim_daily_checkin(Some(&entry.session))
        .await
        .map_err(|error| error.message);
    let mut row = claim_result(id.clone(), name, display, false, claim);
    attach_growth(store, &id, &entry.session, display, &mut row).await;

    // 一次性运营奖励只保留在旧计费路径，插件签到不在这里重复领取。
    if !is_enterprise_session(&entry.session) {
        let mut rewards: Vec<Value> = Vec::new();
        for reward in [
            billing.claim_gift(&entry.session).await,
            billing.claim_compensation(&entry.session).await,
        ] {
            match reward {
                Ok(reward) => {
                    let credited = reward.get("success").and_then(Value::as_bool) == Some(true)
                        && reward.get("credit").and_then(Value::as_i64).unwrap_or(0) > 0;
                    if credited {
                        let message = reward.get("msg").and_then(Value::as_str).unwrap_or("");
                        logging::log("[Accounts]", &format!("账号 {display}: {message}"));
                    }
                    rewards.push(reward);
                }
                Err(error) => {
                    logging::verbose(
                        "[Accounts]",
                        &format!("账号 {display} 运营奖励未领取: {}", error.message),
                    );
                }
            }
        }
        if !rewards.is_empty() {
            if let Some(object) = row.as_object_mut() {
                object.insert("rewards".to_string(), Value::Array(rewards));
            }
        }
    }
    row
}

fn non_empty_text(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|text| !text.trim().is_empty())
}

/// 企业版没有个人成长 / 补偿体系，空 enterpriseId 仍按个人版处理（兼容公开快照与完整会话两种形态）。
fn is_enterprise_account(account: &Value) -> bool {
    non_empty_text(account.get("enterpriseId"))
        || non_empty_text(account.pointer("/account/enterpriseId"))
}

fn is_enterprise_session(session: &Value) -> bool {
    is_enterprise_account(session)
}

/// 成长中心连登与签到活动连签是两套读数，缺失时不能互相补齐。
pub(super) async fn attach_growth(
    store: &AccountStore,
    id: &str,
    session: &Value,
    display: &str,
    row: &mut Value,
) {
    if is_enterprise_session(session) {
        return;
    }
    let growth = match adapter_by_id(DEFAULT_PROVIDER_ID) {
        Some(adapter) => match adapter
            .admin_action(store, id, "growth.daily", &Value::Null)
            .await
        {
            Ok(growth) => growth,
            Err(error) => json!({
                "reported": false,
                "streakDays": Value::Null,
                "error": error.message,
            }),
        },
        None => json!({
            "reported": false,
            "streakDays": Value::Null,
            "error": "没有可用的 WorkBuddy 适配器（未安装插件？）",
        }),
    };
    if let Some(error) = growth
        .get("error")
        .and_then(Value::as_str)
        .filter(|error| !error.trim().is_empty())
    {
        logging::verbose(
            "[Accounts]",
            &format!("账号 {display} 每日活跃上报失败: {error}"),
        );
    } else {
        // 刚上报后的 0 可能是尚未结算的旧读数，不能覆盖已有连登。
        let days = growth
            .get("streakDays")
            .and_then(Value::as_i64)
            .filter(|days| *days > 0);
        if let Some(days) = days {
            if !store.mark_streak_days(id, days) {
                logging::verbose("[Accounts]", &format!("账号 {id} 的连登天数未能落盘"));
            }
        }
        if growth.get("reported").and_then(Value::as_bool) == Some(true) {
            logging::verbose(
                "[Accounts]",
                &format!(
                    "账号 {display}: 每日活跃已上报{}",
                    days.map(|days| format!("（连登 {days} 天）"))
                        .unwrap_or_default()
                ),
            );
        }
    }
    // `activity` 会被当作签到完成；国内版成长结果必须单独保存在 `growth`。
    if let Some(object) = row.as_object_mut() {
        object.insert("growth".to_string(), growth);
    }
}

#[derive(Default)]
struct StreakQueue {
    running: bool,
    generation: u64,
    pending: VecDeque<String>,
}

impl StreakQueue {
    fn enqueue(&mut self, ids: Vec<String>) -> Option<u64> {
        for id in ids {
            if !self.pending.iter().any(|existing| existing == &id) {
                self.pending.push_back(id);
            }
        }
        if self.running {
            return None;
        }
        self.running = true;
        self.generation = self.generation.wrapping_add(1);
        Some(self.generation)
    }

    fn pop_next(&mut self, generation: u64) -> Option<String> {
        if self.generation != generation {
            return None;
        }
        match self.pending.pop_front() {
            Some(id) => Some(id),
            None => {
                self.running = false;
                None
            }
        }
    }

    fn finish_generation(&mut self, generation: u64) {
        if self.generation == generation {
            self.running = false;
        }
    }
}

fn streak_queue() -> &'static Mutex<StreakQueue> {
    static QUEUE: OnceLock<Mutex<StreakQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(StreakQueue::default()))
}

struct StreakWorkerGuard {
    generation: u64,
}

impl Drop for StreakWorkerGuard {
    fn drop(&mut self) {
        if let Ok(mut queue) = streak_queue().lock() {
            queue.finish_generation(self.generation);
        }
    }
}

fn filter_streak_account_ids(targets: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for account in targets {
        if provider_of(account) != DEFAULT_PROVIDER_ID || is_enterprise_account(account) {
            continue;
        }
        let Some(id) = account
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if seen.insert(id.to_string()) {
            ids.push(id.to_string());
        }
    }
    ids
}

fn enqueue_streak_accounts(ids: Vec<String>) -> Option<u64> {
    streak_queue()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .enqueue(ids)
}

fn pop_next_streak_account(generation: u64) -> Option<String> {
    streak_queue()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .pop_next(generation)
}

fn account_display_label(store: &AccountStore, account_id: &str) -> String {
    store
        .public_account_by_id(account_id)
        .and_then(|account| {
            account
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .or_else(|| {
                    account
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|text| !text.trim().is_empty())
                })
                .map(str::to_string)
        })
        .unwrap_or_else(|| account_id.to_string())
}

fn summarize_streak_report(display: &str, report: &Value) -> (u64, u64) {
    let done = report.get("done").and_then(Value::as_u64).unwrap_or(0);
    let failed = report.get("failed").and_then(Value::as_u64).unwrap_or(0);
    if let Some(steps) = report.get("steps").and_then(Value::as_array) {
        for step in steps {
            let outcome = step.get("outcome").and_then(Value::as_str).unwrap_or("");
            let message = step.get("message").and_then(Value::as_str).unwrap_or("").trim();
            if message.is_empty() {
                continue;
            }
            match outcome {
                "makeup" | "redeem" | "draw" => {
                    logging::log("[Streak]", &format!("{display}: {message}"));
                }
                "failed" => {
                    logging::verbose("[Streak]", &format!("账号 {display} 连登管家失败: {message}"));
                }
                _ => {}
            }
        }
    }
    (done, failed)
}

async fn run_streak_for_account(store: &AccountStore, account_id: &str) -> (u64, u64) {
    if store.account_provider_of(account_id).as_deref() != Some(DEFAULT_PROVIDER_ID) {
        return (0, 0);
    }
    let display = account_display_label(store, account_id);
    // WASM 插件沙箱不允许插件枚举全库账号；必须由主程序按单账号派发 `tasks.run`（具备 600s 超时与背景队列，不会在连抽 20 次时触发 45s 预算耗尽）。
    if plugin_host::wasm::has_capability(DEFAULT_PROVIDER_ID, "tasks.v1")
        && plugin_host::wasm::tasks::has_task(DEFAULT_PROVIDER_ID, STREAK_TASK_ID)
    {
        return match plugin_host::wasm::tasks::run_account(
            store,
            DEFAULT_PROVIDER_ID,
            STREAK_TASK_ID,
            account_id,
        )
        .await
        {
            Ok(value) => {
                if value.get("skipped").and_then(Value::as_bool) == Some(true) {
                    return (0, 0);
                }
                if let Some(report) = value.get("report").filter(|report| report.is_object()) {
                    return summarize_streak_report(&display, report);
                }
                if value.get("success").and_then(Value::as_bool) == Some(false) {
                    let message = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("连登任务执行失败");
                    logging::verbose("[Streak]", &format!("账号 {display} 连登管家失败: {message}"));
                    return (0, 1);
                }
                (0, 0)
            }
            Err(error) => {
                logging::verbose("[Streak]", &format!("账号 {display} 连登管家失败: {error}"));
                (0, 1)
            }
        };
    }
    if !plugin_host::serves_provider(DEFAULT_PROVIDER_ID) {
        return (0, 0);
    }
    let Some(adapter) = adapter_by_id(DEFAULT_PROVIDER_ID) else {
        return (0, 0);
    };
    match adapter
        .admin_action(store, account_id, "growth.streak", &Value::Null)
        .await
    {
        Ok(summary) => summarize_streak_report(&display, &summary),
        Err(error) => {
            logging::verbose(
                "[Streak]",
                &format!("账号 {display} 连登管家失败: {}", error.message),
            );
            (0, 1)
        }
    }
}

/// 连登管家：后台按本次签到的 WorkBuddy 国内版个人账号逐个执行「补签 → 档位兑换 → 抽奖」。
///
/// 使用单工作协程 + 去重队列而不是「忙时丢弃」：区间随机签到会按账号逐个完成并触发这里，
/// 队列可以串行消化背靠背到期的多个账号，同时只保留一次在途调度，避免多轮并发撞锁或刷出重复请求。
pub(crate) fn spawn_streak_bonus(store: AccountStore, targets: Vec<Value>) {
    let ids = filter_streak_account_ids(&targets);
    if ids.is_empty() || !plugin_host::serves_provider(DEFAULT_PROVIDER_ID) {
        return;
    }
    let Some(generation) = enqueue_streak_accounts(ids) else {
        return;
    };
    crate::spawn_task(async move {
        let _guard = StreakWorkerGuard { generation };
        let mut total_done = 0_u64;
        let mut total_failed = 0_u64;
        let mut ran_any = false;
        while let Some(account_id) = pop_next_streak_account(generation) {
            if ran_any {
                tokio::time::sleep(STREAK_ACCOUNT_GAP).await;
            }
            ran_any = true;
            let (done, failed) = run_streak_for_account(&store, &account_id).await;
            total_done += done;
            total_failed += failed;
        }
        if total_done > 0 || total_failed > 0 {
            logging::log(
                "[Streak]",
                &format!(
                    "连登管家完成：{total_done} 项动作{}",
                    if total_failed > 0 {
                        format!("，{total_failed} 项失败")
                    } else {
                        String::new()
                    }
                ),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_streak_account_ids_keeps_unique_workbuddy_personal_accounts() {
        let targets = vec![
            json!({ "id": "q1", "provider": "qoder" }),
            json!({ "id": "wb-intl", "provider": "workbuddy-intl" }),
            json!({ "id": "wb-ent", "provider": "workbuddy", "enterpriseId": "ent-123" }),
            json!({ "id": "wb-ent-nested", "provider": "workbuddy", "account": { "enterpriseId": "ent-456" } }),
            json!({ "id": "", "provider": "workbuddy" }),
            json!({ "id": "wb-1", "provider": "workbuddy" }),
            json!({ "id": "wb-2", "provider": "workbuddy", "enterpriseId": "" }),
            json!({ "id": "wb-1", "provider": "workbuddy" }),
        ];
        assert_eq!(filter_streak_account_ids(&targets), vec!["wb-1", "wb-2"]);
    }

    #[test]
    fn streak_queue_deduplicates_and_clears_running_on_drain() {
        let mut queue = StreakQueue::default();
        let gen = queue
            .enqueue(vec!["a1".into(), "a2".into(), "a1".into()])
            .expect("首次入队应启动工作协程");
        assert!(queue.enqueue(vec!["a2".into(), "a3".into()]).is_none());
        let mut drained = Vec::new();
        while let Some(id) = queue.pop_next(gen) {
            drained.push(id);
        }
        assert_eq!(drained, vec!["a1", "a2", "a3"]);
        let next_gen = queue
            .enqueue(vec!["a4".into()])
            .expect("队列排空后应允许重新启动");
        assert_ne!(next_gen, gen);
        assert_eq!(queue.pop_next(next_gen), Some("a4".to_string()));
        assert_eq!(queue.pop_next(next_gen), None);
        queue.finish_generation(next_gen);
    }

    #[test]
    fn summarize_streak_report_extracts_done_and_failed_counts() {
        let report = json!({
            "done": 3,
            "failed": 1,
            "steps": [
                { "outcome": "redeem", "message": "已兑换7d档" },
                { "outcome": "draw", "message": "抽奖完成" },
                { "outcome": "skip", "message": "昨日漏签但无补签卡" },
                { "outcome": "failed", "message": "抽奖余额查询失败" }
            ]
        });
        assert_eq!(summarize_streak_report("测试号", &report), (3, 1));
    }
}
