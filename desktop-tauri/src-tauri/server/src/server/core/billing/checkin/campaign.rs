//! 定时计划中的「限时活动（campaigns）」执行体与多目标调度入口。
//!
//! ── 边界约束 ────────────────────────────────────────────────
//! 1. 只查询 `claim.status` 并逐项领取当前处于活动期且状态为 `claimable` 的活动；
//!    绝不触发需要用户输入兑换码/订单号的 `benefits.redeem`。
//! 2. 限时活动不修改账号的每日签到 `checkinAt` / `dailyCheckin`，但结果行与
//!    `checkin_for` 同构，统一写入签到记录台账（`checkin_records`）与失败通知。
//! 3. 同一账号同时参与每日签到与限时活动时，通过 `entryKey`（`account_id` vs
//!    `campaign:<account_id>`）隔离逐账号计划、补签与窗口重试记账。

use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

use serde_json::{json, Value};

use super::{
    activity_report_ok, checkin_completed_today, checkin_for, day_completed, failure_of,
    is_available, is_checkin_enabled, provider_of, spawn_streak_bonus, supports_checkin,
    web_conversation_ok, CheckinError,
};
use crate::server::core::account_store::AccountStore;
use crate::server::core::beijing;
use crate::server::core::billing::BillingService;
use crate::server::core::checkin_schedules::target::{self, TargetKind};
use crate::server::core::plugin_host;
use crate::server::core::providers::adapter::adapter_by_id;
use crate::server::logging;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClaimableCampaign {
    id: String,
    title: String,
    amount_text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PreviewInspection {
    claimable: Vec<ClaimableCampaign>,
    claimed_count: usize,
    confirming_count: usize,
    ineligible_count: usize,
    inactive_count: usize,
    next_start_today: Option<i64>,
    risk_note: Option<String>,
}

#[derive(Clone, Debug)]
struct CampaignOutcome {
    label: String,
    outcome: String,
    error: Option<String>,
}

fn account_display(account: &Value) -> (String, Value, String) {
    let id = account
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = account
        .get("displayName")
        .filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
        .cloned()
        .or_else(|| account.get("name").cloned())
        .unwrap_or(Value::Null);
    let display = name.as_str().unwrap_or(&id).to_string();
    (id, name, display)
}

fn non_empty_str<'a>(value: Option<&'a Value>) -> Option<&'a str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn amount_text_of(campaign: &Value) -> String {
    let Some(amount) = campaign.get("amount").and_then(|value| {
        value
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| value.as_u64().map(|n| n.to_string()))
            .or_else(|| {
                value
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .map(|n| {
                        if n.fract() == 0.0 {
                            format!("{n:.0}")
                        } else {
                            n.to_string()
                        }
                    })
            })
    }) else {
        return String::new();
    };
    let unit = non_empty_str(campaign.get("unit")).unwrap_or("Credits");
    format!("+{amount} {unit}")
}

fn campaign_title_of(campaign: &Value, id: &str) -> String {
    non_empty_str(campaign.get("title"))
        .or_else(|| non_empty_str(campaign.get("titleEn")))
        .unwrap_or(id)
        .to_string()
}

fn effective_status(campaign: &Value, now_ms: i64) -> &str {
    let raw = campaign
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("inactive");
    if raw == "claimed" || raw == "confirming" {
        return raw;
    }
    let starts_at = campaign
        .get("startsAt")
        .and_then(Value::as_i64)
        .filter(|at| *at > 0);
    let ends_at = campaign
        .get("endsAt")
        .and_then(Value::as_i64)
        .filter(|at| *at > 0);
    if starts_at.is_some_and(|at| at > now_ms) || ends_at.is_some_and(|at| at <= now_ms) {
        return "inactive";
    }
    raw
}

fn inspect_preview(preview: &Value, now_ms: i64) -> Result<PreviewInspection, String> {
    let Some(campaigns) = preview.get("campaigns").and_then(Value::as_array) else {
        return Err("插件未返回有效的限时活动数据".to_string());
    };
    let today = beijing::date_key_of_ms(now_ms).unwrap_or_else(beijing::today_key);
    let mut inspection = PreviewInspection {
        risk_note: non_empty_str(preview.get("riskNote")).map(str::to_string),
        ..Default::default()
    };
    let mut seen_claimable = HashSet::new();
    for campaign in campaigns {
        let status = effective_status(campaign, now_ms);
        match status {
            "claimable" => {
                let Some(id) = non_empty_str(campaign.get("campaignId")) else {
                    continue;
                };
                if seen_claimable.insert(id.to_string()) {
                    inspection.claimable.push(ClaimableCampaign {
                        id: id.to_string(),
                        title: campaign_title_of(campaign, id),
                        amount_text: amount_text_of(campaign),
                    });
                }
            }
            "claimed" => inspection.claimed_count += 1,
            "confirming" => inspection.confirming_count += 1,
            "ineligible" => inspection.ineligible_count += 1,
            _ => {
                inspection.inactive_count += 1;
                let raw_status = campaign
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("inactive");
                if matches!(raw_status, "claimable" | "inactive") {
                    if let Some(starts_at) = campaign
                        .get("startsAt")
                        .and_then(Value::as_i64)
                        .filter(|at| *at > now_ms)
                    {
                        if beijing::date_key_of_ms(starts_at).as_deref() == Some(today.as_str()) {
                            inspection.next_start_today = Some(
                                inspection
                                    .next_start_today
                                    .map_or(starts_at, |current| current.min(starts_at)),
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(inspection)
}

fn append_risk_note(base: String, risk_note: Option<&str>) -> String {
    match risk_note {
        Some(note) if !note.is_empty() => format!("{base}（设备校验未就绪：{note}）"),
        _ => base,
    }
}

fn summarize_no_claimable(inspection: &PreviewInspection) -> Value {
    if inspection.confirming_count > 0 {
        return json!({
            "success": false,
            "alreadyCompleted": false,
            "outcome": "inactive",
            "msg": format!(
                "限时活动：存在 {} 项领取结果待确认的活动，请稍后查询",
                inspection.confirming_count
            ),
        });
    }
    if inspection.claimed_count > 0 {
        return json!({
            "success": false,
            "alreadyCompleted": true,
            "outcome": "done",
            "msg": format!("限时活动：当前 {} 项活动已领取", inspection.claimed_count),
        });
    }
    if inspection.ineligible_count > 0 && inspection.inactive_count == 0 {
        return json!({
            "success": false,
            "alreadyCompleted": false,
            "outcome": "ineligible",
            "msg": append_risk_note(
                "限时活动：当前账号暂不符合活动领取条件".to_string(),
                inspection.risk_note.as_deref(),
            ),
        });
    }
    let mut claim = json!({
        "success": false,
        "alreadyCompleted": false,
        "outcome": "inactive",
        "msg": append_risk_note(
            "限时活动：当前没有可领取的限时活动".to_string(),
            inspection.risk_note.as_deref(),
        ),
    });
    if let Some(starts_at) = inspection.next_start_today {
        claim["retryAt"] = json!(starts_at.saturating_add(60_000));
    }
    claim
}

fn summarize_claim_outcomes(outcomes: &[CampaignOutcome]) -> Value {
    let mut claimed_labels: Vec<String> = Vec::new();
    let mut already_count = 0usize;
    let mut confirming_count = 0usize;
    let mut inactive_count = 0usize;
    let mut ineligible_count = 0usize;
    let mut failed_labels: Vec<String> = Vec::new();

    for item in outcomes {
        match item.outcome.as_str() {
            "claimed" => claimed_labels.push(item.label.clone()),
            "already_claimed" => already_count += 1,
            "confirming" => confirming_count += 1,
            "inactive" => inactive_count += 1,
            "ineligible" => ineligible_count += 1,
            _ => {
                let detail = item
                    .error
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|err| format!("{}：{}", item.label, err))
                    .unwrap_or_else(|| item.label.clone());
                failed_labels.push(detail);
            }
        }
    }

    if !failed_labels.is_empty() {
        let preview = failed_labels
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("；");
        let msg = if !claimed_labels.is_empty() {
            format!(
                "限时活动：已领取 {} 项，{} 项失败（{preview}）",
                claimed_labels.len(),
                failed_labels.len()
            )
        } else {
            format!("限时活动：领取失败（{preview}）")
        };
        return json!({
            "success": false,
            "alreadyCompleted": false,
            "outcome": "failed",
            "msg": msg,
        });
    }

    if confirming_count > 0 {
        let msg = if !claimed_labels.is_empty() {
            format!(
                "限时活动：已领取 {} 项，另有 {} 项领取结果待确认，请稍后查询",
                claimed_labels.len(),
                confirming_count
            )
        } else {
            format!("限时活动：{confirming_count} 项领取结果待确认，请稍后查询")
        };
        return json!({
            "success": false,
            "alreadyCompleted": false,
            "outcome": "inactive",
            "msg": msg,
        });
    }

    if !claimed_labels.is_empty() {
        let names = claimed_labels
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        let skipped = inactive_count + ineligible_count;
        let suffix = if skipped > 0 {
            format!("，另有 {skipped} 项未开放或暂不可领")
        } else {
            String::new()
        };
        return json!({
            "success": true,
            "alreadyCompleted": false,
            "outcome": "claimed",
            "msg": format!("限时活动：成功领取 {} 项（{names}）{suffix}", claimed_labels.len()),
        });
    }

    if already_count > 0 && inactive_count == 0 && ineligible_count == 0 {
        return json!({
            "success": false,
            "alreadyCompleted": true,
            "outcome": "done",
            "msg": format!("限时活动：{already_count} 项活动已领取，无需重复领取"),
        });
    }

    if ineligible_count > 0 && inactive_count == 0 {
        return json!({
            "success": false,
            "alreadyCompleted": false,
            "outcome": "ineligible",
            "msg": "限时活动：当前账号暂不符合活动领取条件",
        });
    }

    json!({
        "success": false,
        "alreadyCompleted": false,
        "outcome": "inactive",
        "msg": "限时活动：活动未开放或已结束",
    })
}

async fn run_for_account(store: &AccountStore, account: &Value) -> Value {
    let (id, name, display) = account_display(account);
    let provider = provider_of(account);
    if !plugin_host::has_campaign_rewards(provider) {
        return json!({
            "id": id,
            "name": name,
            "claim": Value::Null,
            "error": format!(
                "{} 未提供限时活动领取能力或插件未就绪",
                crate::server::core::providers::label_of(provider)
            ),
        });
    }
    let Some(adapter) = adapter_by_id(provider) else {
        return json!({
            "id": id,
            "name": name,
            "claim": Value::Null,
            "error": "提供商插件尚未就绪",
        });
    };

    let preview = match adapter.claim_status(store, &id, true).await {
        Ok(value) => value,
        Err(error) => {
            logging::verbose("[Campaign]", &format!("账号 {display} 限时活动查询失败: {}", error.message));
            return json!({
                "id": id,
                "name": name,
                "claim": Value::Null,
                "error": format!("限时活动查询失败：{}", error.message),
            });
        }
    };

    let inspection = match inspect_preview(&preview, logging::now_ms()) {
        Ok(inspection) => inspection,
        Err(message) => {
            return json!({
                "id": id,
                "name": name,
                "claim": Value::Null,
                "error": message,
            });
        }
    };

    if inspection.claimable.is_empty() {
        let claim = summarize_no_claimable(&inspection);
        let msg = claim.get("msg").and_then(Value::as_str).unwrap_or("");
        logging::log("[Campaign]", &format!("账号 {display}: {msg}"));
        return json!({
            "id": id,
            "name": name,
            "claim": claim,
            "error": Value::Null,
        });
    }

    let mut outcomes = Vec::with_capacity(inspection.claimable.len());
    for (index, item) in inspection.claimable.iter().enumerate() {
        if index > 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let label = if item.amount_text.is_empty() {
            item.title.clone()
        } else {
            format!("{} {}", item.title, item.amount_text)
        };
        match adapter.claim(store, &id, &item.id).await {
            Ok(result) => {
                let outcome = result
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                    .to_string();
                let error = non_empty_str(result.get("message"))
                    .or_else(|| non_empty_str(result.get("error")))
                    .map(str::to_string);
                outcomes.push(CampaignOutcome {
                    label,
                    outcome,
                    error,
                });
            }
            Err(error) => {
                // 请求异常无法证明上游未落账，先按 confirming 处理避免重复提交，
                // 仅当明确为客户端错误（4xx）时才记为失败。
                let outcome = if (400..500).contains(&error.status_code) {
                    "failed"
                } else {
                    "confirming"
                };
                outcomes.push(CampaignOutcome {
                    label,
                    outcome: outcome.to_string(),
                    error: Some(error.message),
                });
            }
        }
    }

    let claim = summarize_claim_outcomes(&outcomes);
    let msg = claim.get("msg").and_then(Value::as_str).unwrap_or("");
    logging::log("[Campaign]", &format!("账号 {display}: {msg}"));
    json!({
        "id": id,
        "name": name,
        "claim": claim,
        "error": Value::Null,
    })
}

/// 按计划目标（每日签到 / 限时活动）解析所有可执行账号，返回 `(target_key, account)`。
pub fn resolve_schedule_targets(
    store: &AccountStore,
    targets: &[String],
) -> Vec<(String, Value)> {
    let snapshot = store.routing_snapshot();
    let available: Vec<&Value> = snapshot
        .public_accounts
        .iter()
        .map(std::sync::Arc::as_ref)
        .filter(|account| is_available(account))
        .collect();
    let mut resolved = Vec::new();
    let mut seen_targets = HashSet::new();
    for target_key in targets {
        if !seen_targets.insert(target_key.as_str()) {
            continue;
        }
        let (kind, provider) = target::parse(target_key);
        match kind {
            TargetKind::Daily => {
                for account in &available {
                    if provider_of(account) == provider
                        && supports_checkin(account)
                        && is_checkin_enabled(account)
                    {
                        resolved.push((target_key.clone(), (*account).clone()));
                    }
                }
            }
            TargetKind::Campaign => {
                if !plugin_host::has_campaign_rewards(provider) {
                    continue;
                }
                for account in &available {
                    if provider_of(account) == provider {
                        resolved.push((target_key.clone(), (*account).clone()));
                    }
                }
            }
        }
    }
    resolved
}

/// 执行定时计划中的一组目标（支持每日签到与限时活动混排，或按 `selected_entry_keys` 精确过滤）。
pub(crate) async fn run_schedule_targets(
    store: &AccountStore,
    billing: &BillingService,
    targets: &[String],
    reason: &str,
    source: &str,
    selected_entry_keys: Option<&[String]>,
) -> Result<Value, CheckinError> {
    let snapshot = store.routing_snapshot();
    let total_available = snapshot
        .public_accounts
        .iter()
        .filter(|account| is_available(account))
        .count();
    let mut scoped = resolve_schedule_targets(store, targets);
    let skipped = if let Some(selected) = selected_entry_keys {
        scoped.retain(|(target_key, account)| {
            let Some(account_id) = account.get("id").and_then(Value::as_str) else {
                return false;
            };
            let entry_key = target::plan_entry_key(target_key, account_id);
            selected.iter().any(|item| item == &entry_key)
        });
        selected.len().saturating_sub(scoped.len())
    } else {
        let matched_accounts: BTreeSet<&str> = scoped
            .iter()
            .filter_map(|(_, account)| account.get("id").and_then(Value::as_str))
            .collect();
        total_available.saturating_sub(matched_accounts.len())
    };

    let manual = matches!(source, "single" | "manual");
    let mut results = Vec::with_capacity(scoped.len());
    let mut daily_targets = Vec::new();
    for (target_key, account) in &scoped {
        let (kind, real_provider) = target::parse(target_key);
        let account_id = account.get("id").and_then(Value::as_str).unwrap_or("");
        let entry_key = target::plan_entry_key(target_key, account_id);

        if !manual && plugin_host::operations::active_for_provider(real_provider) {
            results.push(json!({
                "id": account["id"],
                "name": account["name"],
                "target": target_key,
                "entryKey": entry_key,
                "claim": {
                    "success": false,
                    "outcome": "inactive",
                    "code": "plugin_installing",
                    "msg": "插件正在安装或更新，本次自动执行暂缓，等待重试",
                    "retryAt": logging::now_ms() + 120_000,
                },
                "error": Value::Null,
                "deferred": true,
            }));
            continue;
        }

        let mut row = match kind {
            TargetKind::Daily => {
                daily_targets.push(account.clone());
                let row = checkin_for(store, billing, account, manual).await;
                if let Some(account_id) = row.get("id").and_then(Value::as_str) {
                    if day_completed(&row)
                        && row
                            .get("claim")
                            .and_then(|claim| claim.get("cached"))
                            .and_then(Value::as_bool)
                            != Some(true)
                        && !store.mark_checkin(account_id, logging::now_ms())
                    {
                        logging::verbose(
                            "[Accounts]",
                            &format!("账号 {account_id} 的签到时间未能落盘（账号可能已被删除）"),
                        );
                    }
                }
                crate::server::core::checkin_records::record_row(
                    &row,
                    real_provider,
                    source,
                    reason,
                );
                row
            }
            TargetKind::Campaign => {
                let row = run_for_account(store, account).await;
                let campaign_reason = format!("{reason} · 限时活动");
                crate::server::core::checkin_records::record_row(
                    &row,
                    real_provider,
                    source,
                    &campaign_reason,
                );
                row
            }
        };

        if let Some(object) = row.as_object_mut() {
            object.insert("target".to_string(), Value::String(target_key.clone()));
            object.insert("entryKey".to_string(), Value::String(entry_key));
        }
        results.push(row);
    }

    let succeeded = results
        .iter()
        .filter(|item| {
            day_completed(item)
                && item
                    .get("claim")
                    .map(checkin_completed_today)
                    .unwrap_or(false)
        })
        .count();
    let active = results
        .iter()
        .filter(|item| {
            item.get("activity")
                .and_then(|activity| activity.get("pokeSucceeded"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || activity_report_ok(item)
                || web_conversation_ok(item)
        })
        .count();
    let failures: Vec<String> = results.iter().filter_map(failure_of).collect();
    if !manual {
        let detailed_failures: Vec<String> = scoped
            .iter()
            .zip(results.iter())
            .filter_map(|((target_key, _), item)| {
                let detail = failure_of(item)?;
                let (kind, real_provider) = target::parse(target_key);
                let label = crate::server::core::providers::label_of(real_provider);
                Some(match kind {
                    TargetKind::Daily => format!("[{label}] {detail}"),
                    TargetKind::Campaign => format!("[{label} · 限时活动] {detail}"),
                })
            })
            .collect();
        if !detailed_failures.is_empty() {
            crate::server::core::notifications::notify_checkin_failure(
                source,
                reason,
                &detailed_failures,
            );
        }
    }
    if skipped > 0 {
        logging::log(
            "[Accounts]",
            &format!("已跳过 {skipped} 个账号（不支持签到/活动或不在计划范围内）"),
        );
    }
    logging::log(
        "[Accounts]",
        &format!(
            "计划执行完成: {succeeded}/{} 项成功领取，{active} 项完成活跃保活",
            results.len()
        ),
    );
    crate::server::core::checkin_history::record(
        &json!({
            "succeeded": succeeded,
            "active": active,
            "total": results.len(),
            "skipped": skipped,
            "results": results,
        }),
        reason,
    );
    if !daily_targets.is_empty() {
        spawn_streak_bonus(store.clone(), daily_targets);
    }
    Ok(json!({
        "results": results,
        "succeeded": succeeded,
        "active": active,
        "total": results.len(),
        "skipped": skipped,
        "failed": failures.iter().take(5).cloned().collect::<Vec<_>>(),
        "failedCount": failures.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_preview_filters_expired_and_future_campaigns() {
        let now = 1_760_000_000_000_i64;
        let preview = json!({
            "campaigns": [
                {
                    "campaignId": "c1",
                    "title": "活动一",
                    "amount": 100,
                    "unit": "Credits",
                    "status": "claimable",
                    "startsAt": now - 10_000,
                    "endsAt": now + 60_000
                },
                {
                    "campaignId": "c1",
                    "title": "活动一重复",
                    "status": "claimable"
                },
                {
                    "campaignId": "c2",
                    "title": "已过期活动",
                    "status": "claimable",
                    "endsAt": now - 1_000
                },
                {
                    "campaignId": "c3",
                    "title": "未开始活动",
                    "status": "claimable",
                    "startsAt": now + 300_000
                },
                {
                    "campaignId": "c4",
                    "title": "已领活动",
                    "status": "claimed"
                }
            ]
        });
        let info = inspect_preview(&preview, now).expect("should parse");
        assert_eq!(info.claimable.len(), 1);
        assert_eq!(info.claimable[0].id, "c1");
        assert_eq!(info.claimable[0].amount_text, "+100 Credits");
        assert_eq!(info.claimed_count, 1);
        assert_eq!(info.inactive_count, 2);
        if beijing::date_key_of_ms(now) == beijing::date_key_of_ms(now + 300_000) {
            assert_eq!(info.next_start_today, Some(now + 300_000));
        }
    }

    #[test]
    fn summarize_outcomes_handles_success_already_and_failure() {
        let claimed = summarize_claim_outcomes(&[CampaignOutcome {
            label: "国庆活动 +100 Credits".into(),
            outcome: "claimed".into(),
            error: None,
        }]);
        assert_eq!(claimed["outcome"], "claimed");
        assert_eq!(claimed["success"], true);

        let already = summarize_claim_outcomes(&[CampaignOutcome {
            label: "国庆活动".into(),
            outcome: "already_claimed".into(),
            error: None,
        }]);
        assert_eq!(already["outcome"], "done");
        assert_eq!(already["alreadyCompleted"], true);

        let failed = summarize_claim_outcomes(&[
            CampaignOutcome {
                label: "活动A".into(),
                outcome: "claimed".into(),
                error: None,
            },
            CampaignOutcome {
                label: "活动B".into(),
                outcome: "failed".into(),
                error: Some("风控拦截".into()),
            },
        ]);
        assert_eq!(failed["outcome"], "failed");
        assert!(failed["msg"].as_str().unwrap().contains("活动B：风控拦截"));
    }

    #[test]
    fn summarize_no_claimable_sets_retry_at_for_future_start() {
        let info = PreviewInspection {
            inactive_count: 1,
            next_start_today: Some(1_760_000_000_000),
            ..Default::default()
        };
        let claim = summarize_no_claimable(&info);
        assert_eq!(claim["outcome"], "inactive");
        assert_eq!(claim["retryAt"], 1_760_000_060_000_i64);
    }
}
