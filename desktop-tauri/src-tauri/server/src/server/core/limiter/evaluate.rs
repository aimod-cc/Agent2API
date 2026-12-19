use std::collections::HashMap;

use serde_json::Value;

use super::{counter, groups, schedule, sources, types::*};
use crate::server::core::{custom_providers, providers};

#[cfg(test)]
#[path = "evaluate_tests.rs"]
mod tests;

fn is_legacy_script_window_source_id(id: &str) -> bool {
    id.strip_prefix("window:script-")
        .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()))
}

fn find_quota_source<'a>(record: &'a sources::SourceFacts, condition: &Condition) -> Option<&'a QuotaSource> {
    if let Some(exact) = record.sources.iter().find(|source| source.id == condition.source_id) {
        return Some(exact);
    }
    if !is_legacy_script_window_source_id(&condition.source_id) {
        return None;
    }
    let expected_label = condition
        .source
        .as_ref()
        .map(|source| source.label.trim())
        .filter(|label| !label.is_empty())?;
    let mut matches = record
        .sources
        .iter()
        .filter(|source| source.id.starts_with("window:script:") && source.label.trim().eq_ignore_ascii_case(expected_label));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub fn compare(value: f64, condition: &Condition) -> bool {
    match condition.comparison {
        Comparison::Lt => value < condition.threshold,
        Comparison::Lte => value <= condition.threshold,
        Comparison::Gte => value >= condition.threshold,
    }
}

pub fn read(account: &Value, condition: &Condition, facts: &sources::Facts, counts: &counter::Facts, now: i64) -> Reading {
    if condition.metric == Metric::TimeWindow {
        let mut reading = Reading::default();
        if let Some(eval) = condition.schedule.as_ref().and_then(|s| schedule::evaluate(s, now)) {
            reading.known = true;
            reading.hit = eval.hit;
            reading.resets_at = eval.next_transition_ms;
            reading.reason = eval.reason;
            if reading.hit {
                reading.models = counter::models_for(condition).to_vec();
            }
        } else {
            reading.reason = "时段配置无效".to_string();
        }
        return reading;
    }
    let id = account.get("id").and_then(Value::as_str).unwrap_or("");
    let record = facts.get(id).filter(|facts| sources::current_for(account, facts));
    let source = record.and_then(|record| find_quota_source(record, condition));
    let metadata = source.or(condition.source.as_ref());
    let mut reading = Reading::default();
    if let Some(source) = metadata {
        if !source.channel.is_empty() && source.channel != counter::channel_of(account) {
            reading.reason = "此额度不属于账号当前使用的通道".to_string();
            return reading;
        }
        if source.starts_at > now || (source.ends_at > 0 && now >= source.ends_at) {
            reading.reason = "套餐尚未生效或已经到期".to_string();
            return reading;
        }
        if source.unlimited && !matches!(condition.metric, Metric::Tokens | Metric::Requests) {
            reading.reason = "上游额度无上限".to_string();
            return reading;
        }
    }
    let value = if matches!(condition.metric, Metric::Tokens | Metric::Requests) {
        reading.local = true;
        let Some(window) = counter::window_for(condition) else { return reading };
        if window.starts_at > now || (window.ends_at > 0 && now >= window.ends_at) {
            reading.reason = "统计周期尚未开始或已经结束".to_string();
            return reading;
        }
        let (start, end) = counter::window_bounds(&window, now);
        reading.window_start = start;
        reading.resets_at = if window.reset == Reset::Rolling { 0 } else { end };
        let count = counts.get(&(id.to_string(), counter::key(condition)))
            .filter(|count| window.reset == Reset::Rolling || count.start == start);
        if let Some(count) = count {
            let models = counter::models_for(condition);
            if !models.is_empty() {
                for model in models {
                    let value = count.by_model.get(&model.to_ascii_lowercase())
                        .map(|count| if condition.metric == Metric::Tokens { count.tokens as f64 } else { count.requests as f64 })
                        .unwrap_or(0.0);
                    reading.model_values.insert(model.clone(), value);
                    if compare(value, condition) { reading.models.push(model.clone()); }
                }
                reading.model_values.values().copied().reduce(f64::max)
            } else {
                Some(if condition.metric == Metric::Tokens { count.tokens as f64 } else { count.requests as f64 })
            }
        } else { None }
    } else if condition.source_id.is_empty() || condition.source_id == "account" {
        record.and_then(|record| record.remaining)
    } else {
        source.filter(|source| source.live_at(now)).and_then(|source| {
            reading.resets_at = source.resets_at;
            match condition.metric {
                Metric::Remaining => source.remaining,
                Metric::Used => source.used,
                Metric::RemainingPercent => source.remaining_percent.or_else(|| {
                    Some(source.remaining? / source.total.filter(|total| *total > 0.0)? * 100.0)
                }),
                Metric::UsedPercent => source.remaining_percent.map(|remaining| 100.0 - remaining).or_else(|| {
                    Some(source.used? / source.total.filter(|total| *total > 0.0)? * 100.0)
                }),
                _ => None,
            }
        })
    };
    reading.value = value.filter(|value| value.is_finite());
    reading.known = reading.value.is_some();
    reading.hit = if reading.local && !counter::models_for(condition).is_empty() {
        !reading.models.is_empty()
    } else {
        reading.value.is_some_and(|value| compare(value, condition))
    };
    if !reading.local && reading.hit { reading.models = counter::models_for(condition).to_vec(); }
    if !reading.known { reading.reason = "暂无可判定的额度读数".to_string(); }
    reading
}

struct MatchedBranch {
    account_scope: bool,
    models: Vec<String>,
    balance_only: bool,
    time_reason: Option<(String, i64)>,
}

impl MatchedBranch {
    fn covers(&self, model: &str) -> bool {
        self.account_scope
            || (!model.is_empty() && self.models.iter().any(|wanted| wanted.eq_ignore_ascii_case(model)))
    }
}

fn evaluate_group(
    account: &Value,
    group: &Group,
    facts: &sources::Facts,
    counts: &counter::Facts,
    now: i64,
) -> (GroupState, Vec<MatchedBranch>) {
    let readings: Vec<Reading> = group.conditions.iter().map(|condition| read(account, condition, facts, counts, now)).collect();
    // 与优先于或，只有成立的合取分支才能贡献拦截范围。
    let mut branches: Vec<Vec<usize>> = Vec::new();
    for (index, condition) in group.conditions.iter().enumerate() {
        if index == 0 || condition.join == Join::Or { branches.push(Vec::new()); }
        if let Some(branch) = branches.last_mut() { branch.push(index); }
    }
    let mut hit = false;
    let mut account_hit = false;
    let mut models = Vec::new();
    let mut matched_branches = Vec::new();
    if group.enabled {
        for branch in branches {
            if !branch.iter().all(|index| readings[*index].hit) { continue; }
            hit = true;
            let mut branch_models = Vec::new();
            let mut balance_only = true;
            let mut time_reason: Option<(String, i64)> = None;
            for index in branch {
                if !exemptable_balance_condition(account, &group.conditions[index], facts, &readings[index]) {
                    balance_only = false;
                }
                if group.conditions[index].metric == Metric::TimeWindow && !readings[index].reason.is_empty() {
                    let candidate = (readings[index].reason.clone(), readings[index].resets_at);
                    time_reason = Some(match time_reason {
                        Some((prev_r, prev_t)) if prev_t > 0 && (candidate.1 <= 0 || prev_t <= candidate.1) => (prev_r, prev_t),
                        _ => candidate,
                    });
                }
                for model in &readings[index].models {
                    if !branch_models.iter().any(|existing: &String| existing.eq_ignore_ascii_case(model)) {
                        branch_models.push(model.clone());
                    }
                }
            }
            let account_scope = group.target == Target::Account || branch_models.is_empty();
            if branch_models.is_empty() { account_hit = true; }
            for model in &branch_models {
                if !models.iter().any(|existing: &String| existing.eq_ignore_ascii_case(model)) {
                    models.push(model.clone());
                }
            }
            matched_branches.push(MatchedBranch { account_scope, models: branch_models, balance_only, time_reason });
        }
    }
    let group_state = GroupState {
        hit,
        account: hit && (group.target == Target::Account || account_hit),
        models,
        conditions: readings,
    };
    (group_state, matched_branches)
}

pub fn state(account: &Value, group: &Group, facts: &sources::Facts, counts: &counter::Facts, now: i64) -> GroupState {
    evaluate_group(account, group, facts, counts, now).0
}

fn non_negative_finite(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0 && !value.is_sign_negative()).then_some(value)
}

/// 模型条目里的倍率读数；`None` = 目录没有可判定的有效计费信息。
///
/// 字段优先级：`billingEffectiveMultiplier` > `billingMultiplier` >
/// `pointsMultiplier` > `credits` / `creditMultiplier` 展示串。
/// 仅接受有限且非负的值；遇到明确负数（如上游用 `-1` 表示未知/异常）立即返回 `None`，
/// 不降级猜测低优先级字段，也不把负数当成免费。
fn multiplier_of(model: &Value) -> Option<f64> {
    for key in [
        "billingEffectiveMultiplier",
        "billingMultiplier",
        "pointsMultiplier",
    ] {
        let Some(value) = model.get(key) else { continue };
        if let Some(number) = value.as_f64() {
            return non_negative_finite(number);
        }
    }
    // 展示串形态：`x0.00 credits` / `x0.0` / `x0.5 credits` / `0.7x` / `免费` / `free`。
    // `creditMultiplier` 与 `credits` 为各插件实际输出的倍率字段。
    for key in ["credits", "creditMultiplier"] {
        let Some(value) = model.get(key) else { continue };
        if let Some(number) = value.as_f64() {
            return non_negative_finite(number);
        }
        let Some(text) = value.as_str() else { continue };
        let text = text.trim();
        if text == "免费" || text.eq_ignore_ascii_case("free") {
            return Some(0.0);
        }
        let text = text
            .strip_prefix('x')
            .or_else(|| text.strip_prefix('X'))
            .or_else(|| text.strip_prefix('×'))
            .unwrap_or(text)
            .trim();
        let Some(number) = text.split_whitespace().next() else { continue };
        let number = number
            .strip_suffix('x')
            .or_else(|| number.strip_suffix('X'))
            .or_else(|| number.strip_suffix('×'))
            .unwrap_or(number);
        if let Ok(value) = number.parse::<f64>() {
            return non_negative_finite(value);
        }
    }
    None
}

/// 某家原始模型清单：跳过元数据补齐与能力覆盖，仅读取包含计费倍率的原始目录。
fn raw_manifest(provider: &str) -> Vec<Value> {
    if custom_providers::is_custom_provider_id(provider) {
        custom_providers::models_of(provider)
    } else {
        providers::adapter::adapter_by_id(provider)
            .map(|adapter| adapter.list_models())
            .unwrap_or_default()
    }
}

/// 按 `id` 优先、`name` 兜底查找模型目录条目，避免他模型展示名覆盖精确 ID。
fn find_model_entry<'a>(manifest: &'a [Value], model: &str) -> Option<&'a Value> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    manifest
        .iter()
        .find(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.eq_ignore_ascii_case(model))
        })
        .or_else(|| {
            manifest.iter().find(|entry| {
                entry
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(model))
            })
        })
}

/// 某家上游模型当前的倍率；目录里找不到或读数无效时返回 `None`。
fn model_multiplier(provider: &str, model: &str) -> Option<f64> {
    if provider.is_empty() || model.trim().is_empty() {
        return None;
    }
    let manifest = raw_manifest(provider);
    let entry = find_model_entry(&manifest, model)?;
    multiplier_of(entry)
}

fn is_zero_multiplier(multiplier: f64) -> bool {
    multiplier == 0.0 && !multiplier.is_sign_negative()
}

/// 严格等于 0 的限时免费模型：通用积分/余额限制不应生效。
fn is_free_model(provider: &str, model: &str) -> bool {
    model_multiplier(provider, model).is_some_and(is_zero_multiplier)
}

fn is_credit_balance_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return false;
    }
    matches!(trimmed, "积分" | "点" | "点数" | "魔粒" | "元" | "$" | "¥")
        || trimmed.eq_ignore_ascii_case("credit")
        || trimmed.eq_ignore_ascii_case("credits")
        || trimmed.eq_ignore_ascii_case("point")
        || trimmed.eq_ignore_ascii_case("points")
        || trimmed.eq_ignore_ascii_case("usd")
        || trimmed.eq_ignore_ascii_case("cny")
        || trimmed.eq_ignore_ascii_case("rmb")
}

/// 判断一条命中条件是否属于「可由 0 倍率免费模型豁免的通用积分/余额条件」。
///
/// 不豁免以下情形：
/// - 本地 Token / 请求数保护（`reading.local`）；
/// - 明确绑定到具体模型的条件或额度来源；
/// - 次数（`次`）、时间窗口百分比（`%`）、每日免费 Token（`tokens`）等非积分余额类额度。
fn exemptable_balance_condition(
    account: &Value,
    condition: &Condition,
    facts: &sources::Facts,
    reading: &Reading,
) -> bool {
    if reading.local || condition.metric == Metric::TimeWindow || !counter::models_for(condition).is_empty() {
        return false;
    }
    let id = account.get("id").and_then(Value::as_str).unwrap_or("");
    let record = facts.get(id).filter(|facts| sources::current_for(account, facts));
    let account_primary = condition.source_id.is_empty() || condition.source_id == "account";
    if account_primary {
        let unit = record
            .map(|record| record.unit.trim())
            .filter(|unit| !unit.is_empty())
            .or_else(|| {
                record
                    .and_then(|record| record.sources.iter().find(|source| source.id == "account"))
                    .map(|source| source.unit.trim())
                    .filter(|unit| !unit.is_empty())
            })
            .or_else(|| {
                condition
                    .source
                    .as_ref()
                    .map(|source| source.unit.trim())
                    .filter(|unit| !unit.is_empty())
            })
            .unwrap_or("");
        if unit.is_empty() {
            return !matches!(condition.metric, Metric::RemainingPercent | Metric::UsedPercent);
        }
        return is_credit_balance_unit(unit);
    }
    let source = record.and_then(|record| find_quota_source(record, condition));
    let unit = source
        .map(|source| source.unit.trim())
        .filter(|unit| !unit.is_empty())
        .or_else(|| {
            condition
                .source
                .as_ref()
                .map(|source| source.unit.trim())
                .filter(|unit| !unit.is_empty())
        })
        .unwrap_or("");
    is_credit_balance_unit(unit)
}

/// 单次选号/预览批次共享的免费模型查询缓存，避免遍历多账号时重复构建目录。
#[derive(Default)]
pub struct FreeModelCache {
    entries: HashMap<(String, String), bool>,
}

impl FreeModelCache {
    fn is_free_with(&mut self, provider: &str, model: &str, lookup: impl FnOnce(&str, &str) -> bool) -> bool {
        let model = model.trim();
        if provider.is_empty() || model.is_empty() {
            return false;
        }
        let key = (provider.to_ascii_lowercase(), model.to_ascii_lowercase());
        if let Some(&cached) = self.entries.get(&key) {
            return cached;
        }
        let free = lookup(provider, model);
        self.entries.insert(key, free);
        free
    }

    fn is_free(&mut self, provider: &str, model: &str) -> bool {
        self.is_free_with(provider, model, is_free_model)
    }
}

fn merge_or_time_reason(slot: &mut Option<(String, i64)>, candidate: &(String, i64)) {
    let replace = match slot.as_ref() {
        None => true,
        Some((_, prev_t)) => {
            if *prev_t <= 0 {
                false
            } else if candidate.1 <= 0 {
                true
            } else {
                candidate.1 > *prev_t
            }
        }
    };
    if replace {
        *slot = Some(candidate.clone());
    }
}

fn action_info_with_lookup(
    account: &Value,
    model: &str,
    target_action: Action,
    facts: &sources::Facts,
    counts: &counter::Facts,
    now: i64,
    mut lookup_free: impl FnMut(&str, &str) -> bool,
) -> Option<(String, i64)> {
    let model = model.trim();
    let mut free: Option<bool> = None;
    let mut matched = false;
    let mut best_reason: Option<(String, i64)> = None;
    for group in groups::effective_groups(account) {
        if group.action != target_action || !group.enabled { continue; }
        let (_, branches) = evaluate_group(account, &group, facts, counts, now);
        let mut covered = false;
        let mut all_balance_only = true;
        let mut group_time_reason: Option<(String, i64)> = None;
        for branch in &branches {
            if !branch.covers(model) { continue; }
            covered = true;
            if !branch.balance_only {
                all_balance_only = false;
            }
            if let Some(ref tr) = branch.time_reason {
                merge_or_time_reason(&mut group_time_reason, tr);
            }
        }
        if !covered { continue; }
        // 倍率严格为 0 的限时免费模型不消耗账号积分：仅当覆盖当前模型的全部成立分支
        // 均为通用积分/余额条件时才豁免；任意本地保护、非积分额度、周期时段或模型限定条件命中仍照常拦截。
        if all_balance_only && !model.is_empty() {
            let is_free = *free.get_or_insert_with(|| {
                let provider = crate::server::core::routing::provider_of(account);
                lookup_free(provider, model)
            });
            if is_free { continue; }
        }
        matched = true;
        if let Some(tr) = group_time_reason {
            merge_or_time_reason(&mut best_reason, &tr);
        }
    }
    matched.then(|| best_reason.unwrap_or_else(|| (String::new(), 0)))
}

fn blocked_with_lookup(
    account: &Value,
    model: &str,
    facts: &sources::Facts,
    counts: &counter::Facts,
    now: i64,
    lookup_free: impl FnMut(&str, &str) -> bool,
) -> bool {
    action_info_with_lookup(account, model, Action::Skip, facts, counts, now, lookup_free).is_some()
}

pub fn block_info_cached(
    account: &Value,
    model: &str,
    facts: &sources::Facts,
    counts: &counter::Facts,
    now: i64,
    cache: &mut FreeModelCache,
) -> Option<(String, i64)> {
    action_info_with_lookup(account, model, Action::Skip, facts, counts, now, |provider, model| {
        cache.is_free(provider, model)
    })
}

pub fn deprioritized_info_cached(
    account: &Value,
    model: &str,
    facts: &sources::Facts,
    counts: &counter::Facts,
    now: i64,
    cache: &mut FreeModelCache,
) -> Option<(String, i64)> {
    action_info_with_lookup(account, model, Action::Deprioritize, facts, counts, now, |provider, model| {
        cache.is_free(provider, model)
    })
}

pub fn blocked_cached(
    account: &Value,
    model: &str,
    facts: &sources::Facts,
    counts: &counter::Facts,
    now: i64,
    cache: &mut FreeModelCache,
) -> bool {
    block_info_cached(account, model, facts, counts, now, cache).is_some()
}

pub fn blocked(account: &Value, model: &str, facts: &sources::Facts, counts: &counter::Facts, now: i64) -> bool {
    let mut cache = FreeModelCache::default();
    blocked_cached(account, model, facts, counts, now, &mut cache)
}

pub fn disable_hit(account: &Value, facts: &sources::Facts, counts: &counter::Facts, now: i64) -> bool {
    groups::effective_groups(account).iter().any(|group| {
        group.action == Action::Disable && state(account, group, facts, counts, now).hit
    })
}

pub fn states(account: &Value, facts: &sources::Facts, counts: &counter::Facts, now: i64) -> Vec<GroupState> {
    groups::effective_groups(account).iter().map(|group| state(account, group, facts, counts, now)).collect()
}

#[cfg(test)]
mod merge_reason_tests {
    use super::*;

    #[test]
    fn or_time_reason_picks_latest_recovery_and_keeps_permanent_window() {
        let mut slot: Option<(String, i64)> = None;
        merge_or_time_reason(&mut slot, &("12:00 恢复".into(), 100));
        merge_or_time_reason(&mut slot, &("18:00 恢复".into(), 300));
        merge_or_time_reason(&mut slot, &("14:00 恢复".into(), 200));
        assert_eq!(slot, Some(("18:00 恢复".into(), 300)));

        // 全时段限制（resets_at = 0）优先于有期限窗口，且不被后续较短窗口覆盖
        merge_or_time_reason(&mut slot, &("全时段限制".into(), 0));
        merge_or_time_reason(&mut slot, &("20:00 恢复".into(), 500));
        assert_eq!(slot, Some(("全时段限制".into(), 0)));
    }
}
