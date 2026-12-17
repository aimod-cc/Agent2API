use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{patch_entry, target, Schedule};
use crate::server::core::{auto_checkin::times, beijing};
use crate::server::logging;

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AccountPlan {
    pub date: String,
    pub accounts: BTreeMap<String, PlannedAccount>,
    pub windows: BTreeMap<String, (i64, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlannedAccount {
    pub provider: String,
    pub at: i64,
    pub attempted_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
}

impl AccountPlan {
    pub(super) fn from_value(value: Option<&Value>) -> Self {
        value
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    pub fn due(&self, now: i64) -> Vec<String> {
        if self.date != beijing::today_key() {
            return Vec::new();
        }
        let mut due: Vec<_> = self
            .accounts
            .iter()
            .filter(|(_, account)| {
                let real_provider = target::provider_id(&account.provider);
                account.at <= now
                    && account.attempted_at.is_none()
                    && crate::server::core::plugin_host::serves_provider(real_provider)
                    && !crate::server::core::plugin_host::operations::active_for_provider(real_provider)
            })
            .map(|(id, account)| (account.at, id.clone()))
            .collect();
        due.sort();
        due.into_iter().map(|(_, id)| id).collect()
    }

    pub fn pending_for(&self, provider: &str) -> bool {
        self.accounts
            .values()
            .any(|account| account.provider == provider && account.attempted_at.is_none())
    }

    pub fn next_at(&self) -> Option<i64> {
        self.accounts
            .values()
            .filter(|account| {
                let real_provider = target::provider_id(&account.provider);
                account.attempted_at.is_none()
                    && crate::server::core::plugin_host::serves_provider(real_provider)
                    && !crate::server::core::plugin_host::operations::active_for_provider(real_provider)
            })
            .map(|account| account.at)
            .min()
    }
}

pub fn prepare(
    schedule: &Schedule,
    targets: &[(String, Value)],
    now: DateTime<FixedOffset>,
) -> Result<AccountPlan, String> {
    let date = beijing::date_key(now);
    let mut plan = if schedule.account_plan.date == date {
        schedule.account_plan.clone()
    } else {
        AccountPlan {
            date: date.clone(),
            ..Default::default()
        }
    };
    let windows: BTreeMap<String, (i64, i64)> = schedule
        .providers
        .iter()
        .filter_map(|provider| {
            times::provider_window(schedule, provider, now).map(|window| (provider.clone(), window))
        })
        .collect();
    let changed: BTreeSet<String> = windows
        .iter()
        .filter(|(provider, window)| {
            plan.windows
                .get(*provider)
                .is_some_and(|previous| previous != *window)
        })
        .map(|(provider, _)| provider.clone())
        .collect();
    let mut entry_keys: BTreeSet<String> = BTreeSet::new();
    for (target_key, account) in targets {
        let Some(id) = account.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(&(start, end)) = windows.get(target_key) else {
            continue;
        };
        let entry_key = target::plan_entry_key(target_key, id);
        entry_keys.insert(entry_key.clone());
        let is_campaign = target::is_campaign(target_key);
        if !is_campaign {
            if let Some(until) = account
                .get("dailyCheckin")
                .and_then(crate::server::core::account_store::checkin_state::rolling_until)
            {
                let existing = plan
                    .accounts
                    .get(&entry_key)
                    .filter(|existing| existing.provider == *target_key);
                let attempted_at = existing
                    .and_then(|existing| existing.attempted_at)
                    .filter(|attempted| *attempted >= until);
                let completed_at = existing
                    .and_then(|existing| existing.completed_at)
                    .filter(|completed| *completed >= until);
                let at = if until <= end {
                    let window_start = until.max(start);
                    if attempted_at.is_some() {
                        existing.map(|existing| existing.at).unwrap_or(window_start)
                    } else if let Some(existing) = existing.filter(|existing| {
                        !changed.contains(target_key)
                            && (window_start..=end).contains(&existing.at)
                    }) {
                        existing.at
                    } else {
                        let lower = window_start.max(now.timestamp_millis().min(end));
                        random_time(lower, end)?
                    }
                } else {
                    until
                };
                plan.accounts.insert(
                    entry_key,
                    PlannedAccount {
                        provider: target_key.clone(),
                        at,
                        attempted_at,
                        completed_at,
                    },
                );
                continue;
            }
        }
        let completed = if is_campaign {
            schedule.account_plan.date != date && times::main_fired(schedule, target_key, &date)
        } else {
            (schedule.account_plan.date != date && times::main_fired(schedule, target_key, &date))
                || crate::server::core::account_store::checkin_state::checked_in_today(account)
        };
        if let Some(existing) = plan.accounts.get_mut(&entry_key) {
            if existing.provider == *target_key {
                if completed && existing.attempted_at.is_none() {
                    existing.attempted_at = Some(now.timestamp_millis());
                }
                if !is_campaign && completed && existing.completed_at.is_none() {
                    existing.completed_at = Some(now.timestamp_millis());
                }
                if existing.attempted_at.is_some()
                    || (!changed.contains(target_key) && (start..=end).contains(&existing.at))
                {
                    continue;
                }
            }
        }
        // 区间内首次启用或新加入的账号，分配到剩余区间，避免启动时集中执行。
        let lower = start.max(now.timestamp_millis().min(end));
        let at = if completed {
            start
        } else {
            random_time(lower, end)?
        };
        plan.accounts.insert(
            entry_key,
            PlannedAccount {
                provider: target_key.clone(),
                at,
                attempted_at: completed.then_some(now.timestamp_millis()),
                completed_at: (!is_campaign && completed).then_some(now.timestamp_millis()),
            },
        );
    }
    plan.accounts.retain(|key, account| {
        let real_provider = target::provider_id(&account.provider);
        (entry_keys.contains(key) && windows.contains_key(&account.provider))
            || account.attempted_at.is_some()
            || (windows.contains_key(&account.provider)
                && !crate::server::core::plugin_host::serves_provider(real_provider))
    });
    plan.windows = windows;
    Ok(plan)
}

fn random_time(start: i64, end: i64) -> Result<i64, String> {
    let slots = (end - start).max(0) as u64 + 1;
    let mut bytes = [0u8; 8];
    getrandom::getrandom(&mut bytes).map_err(|_| "无法生成随机签到时间".to_string())?;
    Ok(start + (u64::from_le_bytes(bytes) % slots) as i64)
}

pub fn prepare_saved(
    id: &str,
    targets: &[(String, Value)],
    now: DateTime<FixedOffset>,
) -> Result<(), String> {
    let mut outcome = Ok(());
    patch_entry(id, |schedule| match prepare(schedule, targets, now) {
        Ok(plan) if plan != schedule.account_plan => schedule.account_plan = plan,
        Ok(_) => {}
        Err(error) => outcome = Err(error),
    });
    outcome
}

pub fn take_due(id: &str, entry_key: &str, date: &str) -> Option<String> {
    let mut provider = None;
    patch_entry(id, |schedule| {
        let now = beijing::now();
        if !schedule.enabled
            || schedule.account_plan.date != date
            || beijing::date_key(now) != date
            || !crate::server::core::auto_checkin::master_enabled()
        {
            return;
        }
        let Some(account) = schedule.account_plan.accounts.get(entry_key) else {
            return;
        };
        let real_provider = target::provider_id(&account.provider);
        if account.attempted_at.is_some()
            || account.at > now.timestamp_millis()
            || !schedule.providers.contains(&account.provider)
            || !crate::server::core::plugin_host::serves_provider(real_provider)
            || crate::server::core::plugin_host::operations::active_for_provider(real_provider)
            || schedule
                .account_plan
                .windows
                .get(&account.provider)
                .copied()
                != times::provider_window(schedule, &account.provider, now)
        {
            return;
        }
        provider = Some(account.provider.clone());
        if let Some(account) = schedule.account_plan.accounts.get_mut(entry_key) {
            account.attempted_at = Some(now.timestamp_millis());
        }
    });
    provider
}

pub fn mark_attempted(id: &str, entry_keys: &[String], date: &str) {
    patch_entry(id, |schedule| {
        if schedule.account_plan.date != date || beijing::today_key() != date {
            return;
        }
        for key in entry_keys {
            if let Some(account) = schedule.account_plan.accounts.get_mut(key) {
                account.attempted_at = Some(logging::now_ms());
            }
        }
    });
}

pub fn mark_result(id: &str, result: &Value, date: &str) {
    let rows = result
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if rows.is_empty() {
        return;
    }
    patch_entry(id, |schedule| {
        if schedule.account_plan.date != date || beijing::today_key() != date {
            return;
        }
        let now = logging::now_ms();
        for row in &rows {
            let Some(key) = row
                .get("entryKey")
                .and_then(Value::as_str)
                .or_else(|| row.get("id").and_then(Value::as_str))
            else {
                continue;
            };
            if let Some(account) = schedule.account_plan.accounts.get_mut(key) {
                account.attempted_at = Some(now);
                if crate::server::core::billing::checkin::day_completed(row) {
                    account.completed_at = Some(now);
                }
            }
        }
    });
}

/// 当天已完成（含限时活动）的 entry key 集合，供补签轮跳过已领完账号。
pub fn completed_entry_keys(schedule: &Schedule, today: &str) -> BTreeSet<String> {
    if schedule.account_plan.date != today {
        return BTreeSet::new();
    }
    schedule
        .account_plan
        .accounts
        .iter()
        .filter(|(_, account)| account.completed_at.is_some())
        .map(|(key, _)| key.clone())
        .collect()
}

pub fn finish_providers(id: &str, providers: &[String], date: &str) {
    patch_entry(id, |schedule| {
        if schedule.account_plan.date != date {
            return;
        }
        for provider in providers {
            if !schedule.account_plan.pending_for(provider) {
                schedule
                    .last_fired_providers
                    .insert(provider.clone(), date.to_string());
            }
        }
        schedule.last_fired_date = Some(date.to_string());
    });
}

pub fn row_state(schedule: &Schedule, provider: &str, now: i64) -> Value {
    let accounts: Vec<_> = schedule
        .account_plan
        .accounts
        .values()
        .filter(|account| account.provider == provider)
        .collect();
    let pending: Vec<_> = accounts
        .iter()
        .filter(|account| account.attempted_at.is_none())
        .collect();
    serde_json::json!({
        "accountCount": accounts.len(),
        "attemptedCount": accounts.len() - pending.len(),
        "pendingCount": pending.len(),
        "overdue": pending.iter().any(|account| account.at <= now),
        "nextAccountAt": pending.iter().map(|account| account.at).min(),
    })
}
