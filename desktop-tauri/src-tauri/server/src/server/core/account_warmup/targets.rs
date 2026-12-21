use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::models::model_id;
use crate::server::core::{custom_providers, providers, routing, usage_records};

use super::config::WarmupWindowTarget;

pub const DEFAULT_GROUP_ID: &str = "default";
pub const DEFAULT_GROUP_NAME: &str = "默认配额";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmupGroupOption {
    pub id: String,
    pub name: String,
    pub default_model: String,
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmupAccountOption {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub has_unstarted_weekly: bool,
    pub has_unstarted_5h: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmupProviderOption {
    pub id: String,
    pub label: String,
    pub accounts: Vec<WarmupAccountOption>,
    pub groups: Vec<WarmupGroupOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowFullness {
    /// 目标窗口存在且满额（>= 100% 未开始倒计时），需要预热
    FullUnstarted,
    /// 目标窗口已在倒计时 / 已消耗，满足跳过条件
    AlreadyActive,
    /// 当前还没有查到该窗口的有效余额读数
    Unknown,
}

fn is_chat_model(provider: &str, model: &str) -> bool {
    if model.trim().is_empty() {
        return false;
    }
    !providers::images::provider_model_is_image(provider, model)
        && !providers::embeddings::provider_model_is_embedding(provider, model)
        && !providers::rerank::provider_model_is_rerank(provider, model)
        && !providers::decisions::provider_model_is_decision(provider, model)
        && !model.to_ascii_lowercase().contains("image")
}

/// 满额（100%）窗口用于区分「未激活滑动满周期」与「已激活但用量 < 1%」的容差（毫秒）。
const SLIDING_RESET_TOLERANCE_MS: i64 = 120_000;

fn light_model_rank(model: &str) -> (u8, usize) {
    let lower = model.to_ascii_lowercase();
    let score = if lower.contains("spark") {
        // 如 GPT-5.3-Codex-Spark 拥有独立额度池，自动预热主周限额时排在最后
        9
    } else if lower.contains("flash-lite") || lower.contains("nano") {
        0
    } else if lower.contains("haiku") || lower.contains("flash") || lower.contains("mini") {
        1
    } else if lower.contains("lite") || lower.contains("small") || lower.contains("fast") {
        2
    } else if lower.contains("sonnet") || lower.contains("codex-mini") {
        3
    } else if lower.contains("opus") || lower.contains("ultra") || lower.contains("pro-max") {
        8
    } else {
        5
    };
    (score, model.len())
}

pub fn pick_lightest_model(models: &[String]) -> String {
    models
        .iter()
        .min_by_key(|m| light_model_rank(m))
        .cloned()
        .unwrap_or_default()
}

/// 该家可用于预热的对话模型 id，按「最轻量」排序。
///
/// 自定义 / API 模板提供商没有 adapter，`manifest_for_provider` 对其恒为空，
/// 需与 `limiter::sources::account_models` 同口径直接读提供商记录里登记的模型。
fn provider_chat_models(provider: &str) -> Vec<String> {
    let manifest: Vec<Value> = if custom_providers::is_custom_provider_id(provider) {
        custom_providers::models_of(provider)
            .into_iter()
            .filter(|model| model.get("enabled").and_then(Value::as_bool).unwrap_or(true))
            .map(|model| custom_providers::enrich_model(&model).0)
            .collect()
    } else {
        providers::catalog::manifest_for_provider(provider)
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in manifest {
        let id = model_id(&item);
        let key = id.to_ascii_lowercase();
        if is_chat_model(provider, &id) && seen.insert(key) {
            out.push(id);
        }
    }
    out.sort_by(|a, b| light_model_rank(a).cmp(&light_model_rank(b)).then_with(|| a.cmp(b)));
    out
}

fn group_matches_model_heuristic(group_name: &str, model: &str) -> bool {
    let g = group_name.to_ascii_lowercase();
    let m = model.to_ascii_lowercase();
    if g == DEFAULT_GROUP_ID || g == DEFAULT_GROUP_NAME {
        return true;
    }
    for token in g.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if token.len() >= 3 && m.contains(token) {
            return true;
        }
    }
    false
}

fn number_of(value: Option<&Value>) -> Option<f64> {
    let v = value?;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .filter(|n| n.is_finite())
}

fn is_short_window(code: &str) -> bool {
    matches!(code, "5h" | "daily")
}

fn is_long_window(code: &str) -> bool {
    matches!(code, "weekly" | "monthly")
}

fn group_matches(row_group: &str, target_group: &str) -> bool {
    if target_group.is_empty() || target_group == DEFAULT_GROUP_ID {
        return true;
    }
    row_group.eq_ignore_ascii_case(target_group)
}

fn inferred_window_duration_ms(obj: &serde_json::Map<String, Value>, code: &str) -> Option<i64> {
    if let Some(secs) = number_of(obj.get("windowSeconds")).filter(|s| *s > 0.0) {
        return Some((secs * 1000.0) as i64);
    }
    match code {
        "5h" => Some(5 * 3_600_000),
        "weekly" => Some(7 * 86_400_000),
        _ => None,
    }
}

/// 判断一个满额（100%）窗口是否其实已进入真实倒计时（如 Codex 预热后用量不足 1%）：
/// - 上游/解析层已显式标记 `countdownActive: true`，或
/// - `resetsAt` 相对采集时刻 `observed_at` 的剩余时长已明显短于完整周期（排除未激活的滑动满周期）。
pub(crate) fn window_has_active_countdown(
    obj: &serde_json::Map<String, Value>,
    code: &str,
    observed_at: i64,
) -> bool {
    if obj.get("countdownActive").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let Some(resets_at) = obj.get("resetsAt").and_then(Value::as_i64) else {
        return false;
    };
    if observed_at <= 0 || resets_at <= observed_at {
        return false;
    }
    let Some(duration_ms) = inferred_window_duration_ms(obj, code) else {
        return false;
    };
    let remaining_ms = resets_at - observed_at;
    remaining_ms > 0 && remaining_ms <= duration_ms.saturating_sub(SLIDING_RESET_TOLERANCE_MS)
}

fn is_auxiliary_unprefixed_row(obj: &serde_json::Map<String, Value>) -> bool {
    let row_group = obj.get("group").and_then(Value::as_str).unwrap_or("").trim();
    if !row_group.is_empty() {
        return false;
    }
    obj.get("key")
        .and_then(Value::as_str)
        .is_some_and(|key| key.contains(':'))
}

/// 判定单个账号的指定配额组在目标窗口（weekly / 5h / either）下的满额状态。
/// 口径与前端 `accounts-usage-windows.tsx` 保持一致：
/// 非 unlimited 且 `remainingPercent >= 100` 且未进入活跃倒计时视为满额未开始倒计时；
/// `< 100` 或虽为 `100%` 但已确认进入真实倒计时视为已在倒计时中。
pub fn inspect_group_fullness(
    usage: Option<&Value>,
    observed_at: i64,
    group_id: &str,
    target: &WarmupWindowTarget,
) -> WindowFullness {
    let Some(usage) = usage.and_then(Value::as_object) else {
        return WindowFullness::Unknown;
    };
    let Some(windows) = usage.get("windows").and_then(Value::as_array) else {
        return WindowFullness::Unknown;
    };

    let has_primary_unprefixed = (group_id.is_empty() || group_id == DEFAULT_GROUP_ID)
        && windows.iter().any(|row| {
            let Some(obj) = row.as_object() else { return false };
            obj.get("aside").and_then(Value::as_bool) != Some(true)
                && obj.get("unlimited").and_then(Value::as_bool) != Some(true)
                && !is_auxiliary_unprefixed_row(obj)
                && number_of(obj.get("remainingPercent")).is_some()
        });

    let mut matched_short: Vec<bool> = Vec::new();
    let mut matched_long: Vec<bool> = Vec::new();
    let mut matched_any: Vec<bool> = Vec::new();

    for row in windows {
        let Some(obj) = row.as_object() else { continue };
        if obj.get("aside").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if obj.get("unlimited").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if has_primary_unprefixed && is_auxiliary_unprefixed_row(obj) {
            continue;
        }
        let row_group = obj.get("group").and_then(Value::as_str).unwrap_or("").trim();
        if !group_matches(row_group, group_id) {
            continue;
        }
        let Some(pct) = number_of(obj.get("remainingPercent")) else {
            continue;
        };
        let code = obj
            .get("window")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let is_full = pct >= 99.99 && !window_has_active_countdown(obj, &code, observed_at);
        matched_any.push(is_full);
        if is_short_window(&code) {
            matched_short.push(is_full);
        } else if is_long_window(&code) {
            matched_long.push(is_full);
        }
    }

    let evaluate = |flags: &[bool]| -> WindowFullness {
        if flags.is_empty() {
            WindowFullness::Unknown
        } else if flags.iter().any(|full| *full) {
            WindowFullness::FullUnstarted
        } else {
            WindowFullness::AlreadyActive
        }
    };

    match target {
        WarmupWindowTarget::Weekly => {
            if !matched_long.is_empty() {
                evaluate(&matched_long)
            } else {
                evaluate(&matched_any)
            }
        }
        WarmupWindowTarget::FiveHour => {
            if !matched_short.is_empty() {
                evaluate(&matched_short)
            } else {
                evaluate(&matched_any)
            }
        }
        WarmupWindowTarget::Either => evaluate(&matched_any),
    }
}

pub fn account_display_name(account: &Value) -> String {
    if account.get("nameCustom").and_then(Value::as_bool) == Some(true) {
        if let Some(name) = account.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return name.to_string();
        }
    }
    for key in ["nickname", "name", "email", "id"] {
        if let Some(val) = account.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return val.to_string();
        }
    }
    String::new()
}

/// 汇总当前所有可见提供商的账号、配额分组和轻量对话模型，供前端配置弹窗和手动预热使用。
pub fn list_provider_options(store: &AccountStore) -> Vec<WarmupProviderOption> {
    let listed = store.list_accounts();
    let accounts = listed
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let usage_map = usage_records::cached_snapshot();

    let mut provider_order: Vec<String> = Vec::new();
    let mut by_provider: HashMap<String, Vec<Value>> = HashMap::new();
    for account in accounts {
        let provider = routing::provider_of(&account).to_string();
        if provider.is_empty()
            || !crate::server::core::account_store::store_view::account_visible(&provider)
        {
            continue;
        }
        if !by_provider.contains_key(&provider) {
            provider_order.push(provider.clone());
        }
        by_provider.entry(provider).or_default().push(account);
    }

    let mut result = Vec::new();
    for provider in provider_order {
        let Some(rows) = by_provider.get(&provider) else { continue };
        let chat_models = provider_chat_models(&provider);

        let mut group_order: Vec<String> = Vec::new();
        let mut group_models_from_usage: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for account in rows {
            let Some(acc_id) = routing::account_id(account) else { continue };
            let Some(usage) = usage_map.get(acc_id).and_then(|rec| rec.usage.as_ref()) else {
                continue;
            };
            if let Some(windows) = usage.get("windows").and_then(Value::as_array) {
                for win in windows {
                    if win.get("aside").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(group) = win.get("group").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                        if !group_order.iter().any(|g| g.eq_ignore_ascii_case(group)) {
                            group_order.push(group.to_string());
                        }
                    }
                }
            }
            if let Some(models) = usage.get("models").and_then(Value::as_array) {
                for m in models {
                    let Some(mid) = m.get("id").or_else(|| m.get("modelId")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    if !is_chat_model(&provider, mid) {
                        continue;
                    }
                    let group = m
                        .get("group")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(DEFAULT_GROUP_ID);
                    if group != DEFAULT_GROUP_ID && !group_order.iter().any(|g| g.eq_ignore_ascii_case(group)) {
                        group_order.push(group.to_string());
                    }
                    let entry = group_models_from_usage.entry(group.to_string()).or_default();
                    if !entry.iter().any(|existing| existing.eq_ignore_ascii_case(mid)) {
                        entry.push(mid.to_string());
                    }
                }
            }
        }

        let groups: Vec<WarmupGroupOption> = if group_order.is_empty() {
            let mut models = group_models_from_usage
                .remove(DEFAULT_GROUP_ID)
                .unwrap_or_default();
            for m in &chat_models {
                if !models.iter().any(|e| e.eq_ignore_ascii_case(m)) {
                    models.push(m.clone());
                }
            }
            models.sort_by(|a, b| light_model_rank(a).cmp(&light_model_rank(b)).then_with(|| a.cmp(b)));
            let default_model = pick_lightest_model(&models);
            vec![WarmupGroupOption {
                id: DEFAULT_GROUP_ID.to_string(),
                name: DEFAULT_GROUP_NAME.to_string(),
                default_model,
                models,
            }]
        } else {
            group_order
                .iter()
                .map(|group| {
                    let mut models = group_models_from_usage
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(group))
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    for m in &chat_models {
                        if group_matches_model_heuristic(group, m)
                            && !models.iter().any(|e| e.eq_ignore_ascii_case(m))
                        {
                            models.push(m.clone());
                        }
                    }
                    if models.is_empty() {
                        models = chat_models.clone();
                    } else {
                        models.sort_by(|a, b| light_model_rank(a).cmp(&light_model_rank(b)).then_with(|| a.cmp(b)));
                    }
                    let default_model = pick_lightest_model(&models);
                    WarmupGroupOption {
                        id: group.clone(),
                        name: group.clone(),
                        default_model,
                        models,
                    }
                })
                .collect()
        };

        let account_options: Vec<WarmupAccountOption> = rows
            .iter()
            .filter_map(|acc| {
                let id = routing::account_id(acc)?.to_string();
                let enabled = acc.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let rec = usage_map.get(&id);
                let usage = rec.and_then(|r| r.usage.as_ref());
                let observed_at = rec.map(|r| r.last_success_at).unwrap_or(0);
                let has_unstarted_weekly = groups.iter().any(|g| {
                    inspect_group_fullness(usage, observed_at, &g.id, &WarmupWindowTarget::Weekly)
                        == WindowFullness::FullUnstarted
                });
                let has_unstarted_5h = groups.iter().any(|g| {
                    inspect_group_fullness(usage, observed_at, &g.id, &WarmupWindowTarget::FiveHour)
                        == WindowFullness::FullUnstarted
                });
                Some(WarmupAccountOption {
                    id,
                    name: account_display_name(acc),
                    enabled,
                    has_unstarted_weekly,
                    has_unstarted_5h,
                })
            })
            .collect();

        result.push(WarmupProviderOption {
            label: providers::label_of(&provider),
            id: provider,
            accounts: account_options,
            groups,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn treats_full_window_with_active_countdown_as_already_active() {
        let now = 1_800_000_000_000_i64;
        // 刚查到的满额滑动周窗（仍约 7 天）-> FullUnstarted
        let sliding = json!({
            "windows": [
                { "key": "secondary", "window": "weekly", "remainingPercent": 100.0, "windowSeconds": 604800.0, "resetsAt": now + 604_790_000 }
            ]
        });
        assert_eq!(
            inspect_group_fullness(Some(&sliding), now, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WindowFullness::FullUnstarted
        );

        // 满额但已明显开始倒计时（剩 6 天 23 小时）-> AlreadyActive
        let ticking = json!({
            "windows": [
                { "key": "secondary", "window": "weekly", "remainingPercent": 100.0, "windowSeconds": 604800.0, "resetsAt": now + 600_000_000 }
            ]
        });
        assert_eq!(
            inspect_group_fullness(Some(&ticking), now, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WindowFullness::AlreadyActive
        );

        // 满额且后端已标记 countdownActive: true -> AlreadyActive
        let flagged = json!({
            "windows": [
                { "key": "secondary", "window": "weekly", "remainingPercent": 100.0, "windowSeconds": 604800.0, "resetsAt": now + 604_795_000, "countdownActive": true }
            ]
        });
        assert_eq!(
            inspect_group_fullness(Some(&flagged), now, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WindowFullness::AlreadyActive
        );
    }

    #[test]
    fn ignores_auxiliary_spark_window_when_main_weekly_is_active() {
        let now = 1_800_000_000_000_i64;
        let usage = json!({
            "windows": [
                { "key": "secondary", "window": "weekly", "remainingPercent": 80.0, "windowSeconds": 604800.0, "resetsAt": now + 500_000_000 },
                { "key": "GPT-5.3-Codex-Spark:secondary", "window": "weekly", "remainingPercent": 100.0, "windowSeconds": 604800.0, "resetsAt": now + 604_800_000 }
            ]
        });
        assert_eq!(
            inspect_group_fullness(Some(&usage), now, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WindowFullness::AlreadyActive
        );
    }

    #[test]
    fn deprioritizes_spark_models_when_picking_lightest_model() {
        let models = vec![
            "gpt-5.3-codex-spark".to_string(),
            "gpt-5.4".to_string(),
            "gpt-5.4-mini".to_string(),
        ];
        assert_eq!(pick_lightest_model(&models), "gpt-5.4-mini");

        let only_standard_and_spark = vec![
            "gpt-5.3-codex-spark".to_string(),
            "gpt-5.4".to_string(),
        ];
        assert_eq!(pick_lightest_model(&only_standard_and_spark), "gpt-5.4");
    }
}
