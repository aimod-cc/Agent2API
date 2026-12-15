use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::server::config;
use crate::server::core::auto_checkin;
use crate::server::core::checkin_schedules::target;
use crate::server::core::growth_scheduler;
use crate::server::core::task_state;
use crate::server::logging;

#[derive(Clone, Copy)]
enum AccountFilter<'a> {
    Removed(&'a HashSet<String>),
    RetainOnly(&'a HashSet<String>),
}

impl AccountFilter<'_> {
    fn should_remove(self, account_id: &str) -> bool {
        match self {
            Self::Removed(ids) => ids.contains(account_id),
            Self::RetainOnly(existing) => !existing.contains(account_id),
        }
    }
}

pub(super) fn parse_plugin_task_account(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("pluginTask:")?;
    let (provider, rest) = rest.split_once(':')?;
    let (task, account) = rest.split_once(':')?;
    (!provider.is_empty() && !task.is_empty() && !account.is_empty()).then_some(account)
}

fn row_account_id(row: &Value) -> Option<&str> {
    row.get("account")
        .and_then(Value::as_str)
        .or_else(|| row.get("accountId").and_then(Value::as_str))
        .filter(|id| !id.is_empty())
}

fn array_has_match(items: Option<&Value>, filter: AccountFilter<'_>) -> bool {
    items
        .and_then(Value::as_array)
        .is_some_and(|rows| rows.iter().any(|row| row_account_id(row).is_some_and(|id| filter.should_remove(id))))
}

fn prune_array(items: &mut Vec<Value>, filter: AccountFilter<'_>) -> bool {
    let before = items.len();
    items.retain(|row| !row_account_id(row).is_some_and(|id| filter.should_remove(id)));
    items.len() != before
}

fn recalc_summary(object: &mut Map<String, Value>, rows: &[Value], update_success: bool) {
    let failed = rows.iter().filter(|row| row.get("success") == Some(&Value::Bool(false))).count();
    let error = rows
        .iter()
        .find(|row| row.get("success") == Some(&Value::Bool(false)))
        .and_then(|row| row.get("message"))
        .cloned();
    if object.contains_key("accounts") {
        object.insert("accounts".into(), json!(rows.len()));
    }
    if object.contains_key("failed") {
        object.insert("failed".into(), json!(failed));
    }
    if object.contains_key("credit") {
        let credit = (!rows.is_empty())
            .then(|| rows.iter().try_fold(0.0_f64, |sum, row| Some(sum + row.get("credit")?.as_f64()?)))
            .flatten();
        object.insert("credit".into(), credit.map(Value::from).unwrap_or(Value::Null));
    }
    match error {
        Some(message) => {
            object.insert("error".into(), message);
        }
        None => {
            object.remove("error");
        }
    }
    if update_success {
        let success = (!rows.is_empty()).then_some(failed == 0);
        object.insert("success".into(), success.map(Value::from).unwrap_or(Value::Null));
    }
}

fn prune_batch_value(value: Option<&mut Value>, filter: AccountFilter<'_>) -> (bool, Option<String>) {
    let Some(object) = value.and_then(Value::as_object_mut) else {
        return (false, None);
    };
    let mut changed = false;
    for key in ["actions", "results"] {
        if let Some(Value::Array(items)) = object.get_mut(key) {
            changed |= prune_array(items, filter);
        }
    }
    if !changed {
        return (false, None);
    }
    let snapshot_rows = object
        .get("results")
        .and_then(Value::as_array)
        .or_else(|| object.get("actions").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let update_success = object.contains_key("success");
    recalc_summary(object, &snapshot_rows, update_success);
    let next_error = object.get("error").and_then(Value::as_str).map(str::to_string);
    (true, next_error)
}

fn prune_task_states(filter: AccountFilter<'_>) {
    let result = task_state::mutate_if_ready(|states| {
        let before = states.len();
        states.retain(|key, _| !parse_plugin_task_account(key).is_some_and(|id| filter.should_remove(id)));
        let mut changed = states.len() != before;
        for (key, state) in states.iter_mut() {
            if !key.starts_with("pluginTaskBatch:") || state.running() {
                continue;
            }
            let (updated, next_error) = prune_batch_value(state.value.as_mut(), filter);
            if updated {
                changed = true;
                if let Some(error) = next_error {
                    state.last_error = Some(error);
                } else {
                    state.last_error = None;
                    state.retry_at = 0;
                    state.failures = 0;
                }
            }
        }
        changed
    });
    if let Err(error) = result {
        logging::verbose("[PluginTask]", &format!("清理已删除账号任务状态失败: {error}"));
    }
}

fn prune_growth_schedule(filter: AccountFilter<'_>) {
    let needs = config::with_raw(|raw| {
        let Some(last) = raw.get(growth_scheduler::CONFIG_KEY).and_then(|v| v.get("lastResult")) else {
            return false;
        };
        array_has_match(last.get("actions"), filter) || array_has_match(last.get("results"), filter)
    })
    .unwrap_or(false);
    if !needs {
        return;
    }
    config::update_raw_field_with(growth_scheduler::CONFIG_KEY, |value| {
        let Some(object) = value.as_object_mut() else { return };
        let _ = prune_batch_value(object.get_mut("lastResult"), filter);
    });
}

fn map_has_match(value: Option<&Value>, filter: AccountFilter<'_>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(|map| {
            map.keys()
                .any(|key| filter.should_remove(target::parse_plan_entry_key(key).1))
        })
}

fn prune_map(value: Option<&mut Value>, filter: AccountFilter<'_>) -> bool {
    let Some(map) = value.and_then(Value::as_object_mut) else {
        return false;
    };
    let before = map.len();
    map.retain(|key, _| !filter.should_remove(target::parse_plan_entry_key(key).1));
    map.len() != before
}

fn last_result_has_match(last: Option<&Value>, filter: AccountFilter<'_>) -> bool {
    let Some(last) = last else { return false };
    map_has_match(last.get("retryAccounts"), filter) || map_has_match(last.get("retryAttempts"), filter)
}

fn prune_last_result(last: Option<&mut Value>, filter: AccountFilter<'_>) -> bool {
    let Some(object) = last.and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    changed |= prune_map(object.get_mut("retryAccounts"), filter);
    changed |= prune_map(object.get_mut("retryAttempts"), filter);
    changed
}

fn prune_auto_checkin(filter: AccountFilter<'_>) {
    let needs = config::with_raw(|raw| {
        let Some(root) = raw.get(auto_checkin::CONFIG_KEY) else {
            return false;
        };
        if last_result_has_match(root.get("lastResult"), filter) {
            return true;
        }
        root.get("schedules")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    map_has_match(item.pointer("/accountPlan/accounts"), filter)
                        || last_result_has_match(item.get("lastResult"), filter)
                })
            })
    })
    .unwrap_or(false);
    if !needs {
        return;
    }
    auto_checkin::update_state(|root| {
        prune_last_result(root.get_mut("lastResult"), filter);
        if let Some(Value::Array(items)) = root.get_mut("schedules") {
            for item in items {
                let Some(object) = item.as_object_mut() else { continue };
                if let Some(Value::Object(plan)) = object.get_mut("accountPlan") {
                    prune_map(plan.get_mut("accounts"), filter);
                }
                prune_last_result(object.get_mut("lastResult"), filter);
            }
        }
    });
}

fn prune_with(filter: AccountFilter<'_>) {
    prune_task_states(filter);
    prune_growth_schedule(filter);
    prune_auto_checkin(filter);
}

pub(crate) fn prune_accounts(ids: &[String]) {
    let set: HashSet<String> = ids
        .iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    if set.is_empty() {
        return;
    }
    prune_with(AccountFilter::Removed(&set));
}

pub(crate) fn retain_accounts(existing: &HashSet<String>) {
    prune_with(AccountFilter::RetainOnly(existing));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plugin_task_account_keys_strictly() {
        assert_eq!(
            parse_plugin_task_account("pluginTask:workbuddy:travel:workbuddy-account-1"),
            Some("workbuddy-account-1")
        );
        assert_eq!(
            parse_plugin_task_account("pluginTask:custom:task_1:acc:with:colon"),
            Some("acc:with:colon")
        );
        assert_eq!(parse_plugin_task_account("pluginTaskBatch:workbuddy:travel"), None);
        assert_eq!(parse_plugin_task_account("pluginTask:workbuddy::acc1"), None);
        assert_eq!(parse_plugin_task_account("pluginTask:workbuddy:travel:"), None);
    }

    #[test]
    fn prunes_deleted_account_from_batch_summary_and_clears_resolved_error() {
        let deleted: HashSet<String> = ["acc-deleted".to_string()].into_iter().collect();
        let mut batch = json!({
            "active": false,
            "accounts": 2,
            "failed": 1,
            "credit": 5.0,
            "error": "WorkBuddy未返回合法JSON",
            "success": false,
            "actions": [
                { "account": "acc-deleted", "accountId": "acc-deleted", "success": false, "message": "WorkBuddy未返回合法JSON", "credit": null },
                { "account": "acc-alive", "accountId": "acc-alive", "success": true, "message": "ok", "credit": 5.0 }
            ],
            "results": [
                { "account": "acc-deleted", "accountId": "acc-deleted", "success": false, "message": "WorkBuddy未返回合法JSON", "credit": null },
                { "account": "acc-alive", "accountId": "acc-alive", "success": true, "message": "ok", "credit": 5.0 }
            ]
        });

        let (changed, next_error) = prune_batch_value(Some(&mut batch), AccountFilter::Removed(&deleted));
        assert!(changed);
        assert_eq!(next_error, None);
        assert_eq!(batch["accounts"], json!(1));
        assert_eq!(batch["failed"], json!(0));
        assert_eq!(batch["success"], json!(true));
        assert!(batch.get("error").is_none());
        assert_eq!(batch["results"].as_array().unwrap().len(), 1);
        assert_eq!(batch["results"][0]["account"], json!("acc-alive"));
    }

    #[test]
    fn prunes_daily_and_campaign_keys_from_checkin_maps() {
        let deleted: HashSet<String> = ["acc-1".to_string()].into_iter().collect();
        let mut last = json!({
            "retryAccounts": { "acc-1": 100, "campaign:acc-1": 200, "acc-2": 300 },
            "retryAttempts": { "acc-1": 2, "campaign:acc-1": 1, "acc-2": 1 }
        });

        assert!(prune_last_result(Some(&mut last), AccountFilter::Removed(&deleted)));
        assert_eq!(last["retryAccounts"], json!({ "acc-2": 300 }));
        assert_eq!(last["retryAttempts"], json!({ "acc-2": 1 }));
    }
}
