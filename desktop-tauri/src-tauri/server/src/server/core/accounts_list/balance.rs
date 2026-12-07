use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};

use crate::server::core::{routing, usage_records::UsageRecord};

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|number| number.is_finite())
}

pub(super) fn summary<'a>(members: impl Iterator<Item = &'a Value>, records: &HashMap<String, UsageRecord>, filtered: bool, now: i64, offset: i32) -> Value {
    let mut total = 0;
    let mut counted = 0;
    let mut failed = 0;
    let mut verification_required = 0;
    let mut pending = 0;
    let mut uncountable = 0;
    let mut partial = 0;
    let mut unlimited = 0;
    let mut sum = 0.0;
    let mut unit = String::new();
    let mut additive = None;
    let mut ratio: Option<Value> = None;
    let mut packs = Vec::new();
    for account in members {
        total += 1;
        if account["isGuest"] == true { pending += 1; continue; }
        let Some(record) = records.get(routing::account_id(account).unwrap_or("")) else { pending += 1; continue; };
        if record.error.is_some() {
            if crate::server::core::usage_query::is_verification_required(record.code.as_deref()) { verification_required += 1; }
            else if crate::server::core::usage_query::is_usage_notice_code(record.code.as_deref()) { uncountable += 1; }
            else { failed += 1; }
            continue;
        }
        let Some(usage) = record.usage.as_ref() else { pending += 1; continue; };
        if usage["statisticsError"].as_str().is_some_and(|value| !value.is_empty())
            || usage["warnings"].as_array().is_some_and(|values| !values.is_empty()) { partial += 1; }
        if crate::server::core::account_order::supports_credit_expiry(routing::provider_of(account)) {
            packs.extend(expiring(usage, now));
        }
        if usage["unlimited"] == true { unlimited += 1; continue; }
        let value = number(usage.get("totalLeft").unwrap_or(&usage["available"]));
        let candidate = ratio_of(usage, value);
        let next_unit = usage["unit"].as_str().filter(|value| !value.trim().is_empty()).unwrap_or("积分").trim();
        let next_additive = next_unit != "%" && value.is_some();
        if value.is_none() && candidate.is_none() { uncountable += 1; continue; }
        if additive.is_some_and(|previous| previous != next_additive)
            || next_additive && !unit.is_empty() && next_unit != unit { uncountable += 1; continue; }
        additive = Some(next_additive);
        if unit.is_empty() { unit = next_unit.to_string(); }
        counted += 1;
        if next_additive { sum += value.unwrap_or(0.0); }
        else if candidate.as_ref().is_some_and(|candidate| ratio.as_ref().is_none_or(|previous| number(&candidate["percent"]) < number(&previous["percent"]))) {
            ratio = candidate;
        }
    }
    let tomorrow = (now + i64::from(offset) * 60_000).div_euclid(86_400_000) * 86_400_000
        + 86_400_000 - i64::from(offset) * 60_000;
    let today = packs.iter().filter(|pack| pack["expireAt"].as_i64().unwrap_or(0) < tomorrow).cloned().collect::<Vec<_>>();
    json!({ "counted": counted, "total": total, "sum": if counted > 0 && additive != Some(false) { Some((sum * 100.0).round() / 100.0) } else { None },
        "unlimited": unlimited, "unit": unit, "failed": failed, "verificationRequired": verification_required,
        "uncountable": uncountable, "pending": pending, "partial": partial,
        "scope": if filtered { "filtered" } else { "group" }, "additive": additive != Some(false), "ratio": ratio,
        "expiring": { "count": packs.len(), "todayCount": today.len(), "amounts": amounts(&packs), "todayAmounts": amounts(&today) } })
}

fn window_order_rank(window: Option<&str>) -> u8 {
    match window.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "5h" => 0,
        "daily" => 1,
        "weekly" => 2,
        "monthly" => 3,
        _ => 4,
    }
}

fn ratio_of(usage: &Value, value: Option<f64>) -> Option<Value> {
    let mut rows = usage["windows"].as_array().into_iter().flatten().filter(|row| row["aside"] != true).collect::<Vec<_>>();
    let mut first_group_index = std::collections::HashMap::<&str, usize>::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(group) = row["group"].as_str().map(str::trim).filter(|group| !group.is_empty()) {
            first_group_index.entry(group).or_insert(index);
        }
    }
    let mut ordered = rows.iter().copied().enumerate().collect::<Vec<_>>();
    ordered.sort_by_key(|(index, row)| {
        let group_slot = row["group"].as_str().map(str::trim).filter(|group| !group.is_empty())
            .and_then(|group| first_group_index.get(group).copied())
            .unwrap_or(*index);
        (group_slot, window_order_rank(row["window"].as_str()), *index)
    });
    rows = ordered.into_iter().map(|(_, row)| row).collect();
    let exhausted = rows.iter().filter(|row| matches!(row["window"].as_str(), Some("weekly" | "monthly"))
        && row["unlimited"] != true && (number(&row["remainingPercent"]).is_some_and(|value| value <= 0.0)
        || number(&row["remaining"]).is_some_and(|value| value <= 0.0)))
        .map(|row| row["group"].as_str().unwrap_or("")).collect::<HashSet<_>>();
    const MODEL_CAP_EPS: f64 = 0.01;
    let mut explicit_model_max = HashMap::<String, f64>::new();
    let mut fallback_model_max = HashMap::<String, f64>::new();
    for item in usage["modelQuotas"].as_array().into_iter().flatten() {
        let Some(group) = item["group"].as_str().map(str::trim).filter(|group| !group.is_empty()) else { continue; };
        let group_key = group.to_ascii_lowercase();
        if let Some(pct) = number(&item["modelPercent"]).map(|value| value.clamp(0.0, 100.0)) {
            explicit_model_max
                .entry(group_key)
                .and_modify(|max| *max = max.max(pct))
                .or_insert(pct);
        } else if let Some(pct) = number(&item["remainingPercent"]).map(|value| value.clamp(0.0, 100.0)) {
            fallback_model_max
                .entry(group_key)
                .and_modify(|max| *max = max.max(pct))
                .or_insert(pct);
        }
    }
    let mut max_model_percent_by_group = fallback_model_max;
    for (group_key, pct) in explicit_model_max {
        max_model_percent_by_group.insert(group_key, pct);
    }
    let mut group_min_window = HashMap::<String, f64>::new();
    let mut group_has_short = HashSet::<String>::new();
    for row in &rows {
        let Some(group) = row["group"].as_str().map(str::trim).filter(|group| !group.is_empty()) else { continue; };
        let group_key = group.to_ascii_lowercase();
        let value = if row["unlimited"] == true { Some(100.0) } else { number(&row["remainingPercent"]).map(|v| v.clamp(0.0, 100.0)) };
        if let Some(value) = value {
            group_min_window
                .entry(group_key.clone())
                .and_modify(|min| *min = min.min(value))
                .or_insert(value);
            if matches!(row["window"].as_str(), Some("daily" | "5h")) {
                group_has_short.insert(group_key);
            }
        }
    }
    let model_cap_by_group: HashMap<String, f64> = max_model_percent_by_group.into_iter()
        .filter(|(group_key, cap)| group_min_window.get(group_key).is_some_and(|min_w| *cap + MODEL_CAP_EPS < *min_w))
        .collect();
    let mut adjusted = false;
    let windows = rows.iter().map(|row| {
        let short = matches!(row["window"].as_str(), Some("daily" | "5h"));
        let group_name = row["group"].as_str().map(str::trim).unwrap_or("");
        let group_key = group_name.to_ascii_lowercase();
        let blocked = short && exhausted.contains(row["group"].as_str().unwrap_or(""));
        let percent = number(&row["remainingPercent"]).map(|value| value.clamp(0.0, 100.0));
        if blocked && (row["unlimited"] == true || percent != Some(0.0)) { adjusted = true; }
        let model_cap = (!blocked).then(|| {
            model_cap_by_group.get(&group_key).copied()
                .filter(|_| short || !group_has_short.contains(&group_key))
        }).flatten();
        let capped = model_cap.filter(|cap| row["unlimited"] == true || percent.is_none_or(|p| *cap + MODEL_CAP_EPS < p));
        let label = [row["group"].as_str().unwrap_or(""), row["window"].as_str().or(row["label"].as_str()).unwrap_or("")]
            .into_iter().filter(|value| !value.is_empty()).collect::<Vec<_>>().join(" · ");
        json!({ "label": label,
            "percent": if blocked { Some(0.0) } else if let Some(cap) = capped { Some(cap) } else { percent },
            "unlimited": !blocked && capped.is_none() && row["unlimited"] == true, "shortWindow": short })
    }).collect::<Vec<_>>();
    let exhausted_without_short = exhausted.iter().any(|group| {
        !rows.iter().any(|row| {
            row["group"].as_str().unwrap_or("") == *group
                && matches!(row["window"].as_str(), Some("daily" | "5h"))
                && (row["unlimited"] == true || number(&row["remainingPercent"]).is_some())
        })
    });
    let short = windows.iter().any(|row| row["shortWindow"] == true && (row["unlimited"] == true || number(&row["percent"]).is_some()));
    let percent = windows.iter().filter(|row| !short || row["shortWindow"] == true)
        .filter_map(|row| if row["unlimited"] == true { Some(100.0) } else { number(&row["percent"]) })
        .chain((short && exhausted_without_short).then_some(0.0))
        .reduce(f64::min);
    if let Some(percent) = percent { return Some(json!({ "percent": percent, "hasShortWindow": short, "adjusted": adjusted, "windows": windows })); }
    value.map(|value| json!({ "percent": value.clamp(0.0, 100.0), "hasShortWindow": false, "adjusted": false,
        "windows": [{ "label": "", "percent": value.clamp(0.0, 100.0), "unlimited": false }] }))
}

fn expiring(usage: &Value, now: i64) -> Vec<Value> {
    let unit = usage["unit"].as_str().unwrap_or(if usage.get("totalLeft").is_some() { "积分" } else { "" });
    usage["credits"].as_array().into_iter().flatten().filter_map(|pack| {
        if ["snapshot", "record", "daily", "rolling", "unlimited"].iter().any(|key| pack[*key] == true) { return None; }
        let remain = number(&pack["remain"]);
        let expiry = number(&pack["expireAt"])? as i64;
        let total = number(&pack["total"]);
        let used = number(&pack["used"]);
        if remain.is_some_and(|value| value <= 0.0) || total == Some(-1.0)
            || remain.is_none() && (number(&pack["remainingPercent"]).is_some_and(|value| value <= 0.0)
                || total.zip(used).is_some_and(|(total, used)| total > 0.0 && used >= total))
            || number(&pack["startAt"]).is_some_and(|value| value > now as f64)
            || expiry <= now || expiry > now + 7 * 86_400_000 { return None; }
        Some(json!({ "expireAt": expiry, "remain": remain, "unit": pack["unit"].as_str().unwrap_or(unit) }))
    }).collect()
}

fn amounts(packs: &[Value]) -> Vec<Value> {
    let mut grouped = BTreeMap::<String, (usize, usize, Option<f64>)>::new();
    for pack in packs {
        let unit = pack["unit"].as_str().unwrap_or("");
        let unit = if matches!(unit.to_ascii_lowercase().as_str(), "credit" | "credits" | "积分") { "积分" } else { unit };
        let item = grouped.entry(unit.to_string()).or_default();
        item.0 += 1;
        let remain = number(&pack["remain"]);
        if remain.is_none() { item.1 += 1; }
        if !unit.is_empty() && unit != "%" { if let Some(remain) = remain { item.2 = Some(item.2.unwrap_or(0.0) + remain); } }
    }
    grouped.into_iter().map(|(unit, (count, unknown_count, sum))| json!({ "unit": unit, "count": count, "unknownCount": unknown_count, "sum": sum })).collect()
}

#[cfg(test)]
mod tests {
    use super::ratio_of;
    use serde_json::json;

    #[test]
    fn ratio_of_orders_short_window_before_weekly_within_each_group() {
        let usage = json!({
            "windows": [
                { "group": "Gemini", "window": "weekly", "remainingPercent": 60.25 },
                { "group": "Gemini", "window": "5h", "remainingPercent": 13.13 },
                { "group": "Claude/GPT", "window": "weekly", "remainingPercent": 100.0 },
                { "group": "Claude/GPT", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Gemini 4 Argon", "window": "weekly", "remainingPercent": 1.06 }
            ]
        });
        let ratio = ratio_of(&usage, None).expect("ratio");
        let labels = ratio["windows"].as_array().unwrap().iter()
            .filter_map(|row| row["label"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, vec![
            "Gemini · 5h",
            "Gemini · weekly",
            "Claude/GPT · 5h",
            "Claude/GPT · weekly",
            "Gemini 4 Argon · weekly",
        ]);
        assert_eq!(ratio["percent"].as_f64(), Some(13.13));
    }

    #[test]
    fn ratio_of_counts_exhausted_group_without_short_window_as_zero() {
        let usage = json!({
            "windows": [
                { "group": "Gemini", "window": "weekly", "remainingPercent": 43.2 },
                { "group": "Gemini", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Claude/GPT", "window": "weekly", "remainingPercent": 0.0 }
            ]
        });
        let ratio = ratio_of(&usage, None).expect("ratio");
        assert_eq!(ratio["percent"].as_f64(), Some(0.0));
    }

    #[test]
    fn ratio_of_clamps_short_window_only_when_all_models_in_group_are_capped() {
        let all_capped = json!({
            "windows": [
                { "group": "Gemini", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Gemini", "window": "weekly", "remainingPercent": 100.0 },
                { "group": "Claude/GPT", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Claude/GPT", "window": "weekly", "remainingPercent": 100.0 }
            ],
            "modelQuotas": [
                { "id": "claude-opus-5-5", "group": "Claude/GPT", "remainingPercent": 0.0 },
                { "id": "claude-sonnet-5-5", "group": "Claude/GPT", "remainingPercent": 0.0 },
                { "id": "gpt-oss-120b", "group": "Claude/GPT", "remainingPercent": 0.0 }
            ]
        });
        let ratio = ratio_of(&all_capped, None).expect("ratio");
        assert_eq!(ratio["percent"].as_f64(), Some(0.0));
        assert_eq!(ratio["windows"][2]["percent"].as_f64(), Some(0.0));
        assert_eq!(ratio["windows"][3]["percent"].as_f64(), Some(100.0));

        let partial_capped = json!({
            "windows": [
                { "group": "Gemini", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Gemini", "window": "weekly", "remainingPercent": 100.0 }
            ],
            "modelQuotas": [
                { "id": "gemini-3.1-flash-image", "group": "Gemini", "remainingPercent": 0.0 },
                { "id": "gemini-4-neon", "group": "Gemini", "remainingPercent": 100.0 }
            ]
        });
        let ratio = ratio_of(&partial_capped, None).expect("ratio");
        assert_eq!(ratio["percent"].as_f64(), Some(100.0));
        assert_eq!(ratio["windows"][0]["percent"].as_f64(), Some(100.0));
    }

    #[test]
    fn ratio_of_ignores_rounding_diff_between_model_and_weekly_window() {
        let with_explicit_model_percent = json!({
            "windows": [
                { "group": "Gemini", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Gemini", "window": "weekly", "remainingPercent": 74.7234 }
            ],
            "modelQuotas": [
                { "id": "gemini-4-neon", "group": "Gemini", "remainingPercent": 74.72, "modelPercent": 100.0 },
                { "id": "gemini-3.1-flash-image", "group": "Gemini", "remainingPercent": 74.72, "modelPercent": 100.0 }
            ]
        });
        let ratio = ratio_of(&with_explicit_model_percent, None).expect("ratio");
        assert_eq!(ratio["percent"].as_f64(), Some(100.0));
        assert_eq!(ratio["windows"][0]["percent"].as_f64(), Some(100.0));

        let legacy_rounded_only = json!({
            "windows": [
                { "group": "Gemini", "window": "5h", "remainingPercent": 100.0 },
                { "group": "Gemini", "window": "weekly", "remainingPercent": 74.7234 }
            ],
            "modelQuotas": [
                { "id": "gemini-4-neon", "group": "Gemini", "remainingPercent": 74.72 }
            ]
        });
        let ratio = ratio_of(&legacy_rounded_only, None).expect("ratio");
        assert_eq!(ratio["percent"].as_f64(), Some(100.0));
        assert_eq!(ratio["windows"][0]["percent"].as_f64(), Some(100.0));
    }

    #[test]
    fn verification_required_accounts_are_not_counted_as_failed() {
        let accounts = vec![
            json!({ "id": "a1", "provider": "antigravity" }),
            json!({ "id": "a2", "provider": "antigravity" }),
            json!({ "id": "a3", "provider": "antigravity" }),
            json!({ "id": "a4", "provider": "antigravity" }),
        ];
        let mut records = std::collections::HashMap::new();
        for (id, code) in [
            ("a1", "usage_verification_required"),
            ("a2", "antigravity_account_action"),
            ("a3", "antigravity_service_restricted"),
            ("a4", "antigravity_eligibility"),
        ] {
            records.insert(id.to_string(), crate::server::core::usage_records::UsageRecord {
                usage: None,
                error: Some("detail".to_string()),
                diagnostics: None,
                code: Some(code.to_string()),
                remaining: None,
                unlimited: false,
                last_success_at: 0,
                last_attempt_at: 1000,
                query_config: String::new(),
                query_request_id: String::new(),
            });
        }
        let result = super::summary(accounts.iter(), &records, false, 1000, 0);
        assert_eq!(result["verificationRequired"].as_u64(), Some(2));
        assert_eq!(result["uncountable"].as_u64(), Some(1));
        assert_eq!(result["failed"].as_u64(), Some(1));
    }
}
