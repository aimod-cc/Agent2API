use super::*;
use serde_json::json;

fn source(id: &str, remaining: f64, models: &[&str]) -> QuotaSource {
    serde_json::from_value(json!({
        "id": id, "label": id, "remaining": remaining, "total": 100,
        "used": 100.0 - remaining, "models": models,
    }))
    .unwrap()
}

fn condition(id: &str, models: &[&str]) -> Condition {
    Condition {
        join: Join::Or,
        source_id: id.into(),
        source: None,
        models: models.iter().map(|model| (*model).into()).collect(),
        metric: Metric::Remaining,
        comparison: Comparison::Lte,
        threshold: 10.0,
        window: None,
        schedule: None,
    }
}

fn facts(sources: Vec<QuotaSource>) -> sources::Facts {
    sources::Facts::from([(
        "account".into(),
        sources::SourceFacts {
            sources,
            ..Default::default()
        },
    )])
}

fn group(conditions: Vec<Condition>) -> Group {
    Group {
        enabled: true,
        action: Action::Skip,
        target: Target::Models,
        conditions,
    }
}

#[test]
fn comparisons_respect_exact_threshold_boundaries() {
    let mut c = condition("daily", &[]);
    for (comparison, expected) in [
        (Comparison::Lt, false),
        (Comparison::Lte, true),
        (Comparison::Gte, true),
    ] {
        c.comparison = comparison;
        assert_eq!(compare(10.0, &c), expected);
    }
}

#[test]
fn missing_nonfinite_expired_and_other_channel_quotas_do_not_block() {
    let account = json!({"id":"account","quotaChannel":"paid"});
    let c = condition("daily", &[]);
    assert!(
        !read(
            &account,
            &c,
            &sources::Facts::new(),
            &counter::Facts::new(),
            1000
        )
        .hit
    );
    for index in 0..4 {
        let mut quota = source("daily", 0.0, &[]);
        match index {
            0 => quota.remaining = Some(f64::NAN),
            1 => quota.ends_at = 1000,
            2 => quota.channel = "free".into(),
            3 => quota.starts_at = 1001,
            _ => unreachable!(),
        }
        let value = read(
            &account,
            &c,
            &facts(vec![quota]),
            &counter::Facts::new(),
            1000,
        );
        assert!(!value.hit, "case={index}");
    }
}

#[test]
fn only_matching_and_branches_contribute_blocked_models() {
    let account = json!({"id":"account"});
    let facts = facts(vec![
        source("a", 0.0, &[]),
        source("b", 90.0, &[]),
        source("c", 0.0, &[]),
    ]);
    let mut second = condition("b", &["model-b"]);
    second.join = Join::And;
    let group = group(vec![
        condition("a", &["model-a"]),
        second,
        condition("c", &["model-c"]),
    ]);
    let result = state(&account, &group, &facts, &counter::Facts::new(), 1000);
    assert!(result.hit);
    assert!(!result.account);
    assert_eq!(result.models, ["model-c"]);
}

#[test]
fn disabled_groups_do_not_block_and_account_targets_block_all_models() {
    let account = json!({"id":"account"});
    let facts = facts(vec![source("daily", 0.0, &[])]);
    let mut group = group(vec![condition("daily", &["model-a"])]);
    group.enabled = false;
    assert!(!state(&account, &group, &facts, &counter::Facts::new(), 1000).hit);
    group.enabled = true;
    group.target = Target::Account;
    assert!(state(&account, &group, &facts, &counter::Facts::new(), 1000).account);
}

#[test]
fn local_counts_from_the_previous_window_do_not_block_the_new_window() {
    let account = json!({"id":"account"});
    let mut c = condition("local", &[]);
    c.metric = Metric::Tokens;
    c.comparison = Comparison::Gte;
    c.window = Some(Window {
        reset: Reset::Fixed,
        seconds: 60,
        ..Default::default()
    });
    let mut count = counter::Count::default();
    count.tokens = 100;
    count.start = 0;
    let counts = counter::Facts::from([(("account".into(), counter::key(&c)), count)]);
    assert!(read(&account, &c, &sources::Facts::new(), &counts, 59_999).hit);
    assert!(!read(&account, &c, &sources::Facts::new(), &counts, 60_000).hit);
}

#[test]
fn invalid_limits_and_out_of_scope_models_are_rejected() {
    let base = json!([{"conditions":[{"sourceId":"local","metric":"tokens","comparison":"gte","threshold":10,"window":{"reset":"fixed","seconds":60}}]}]);
    assert!(groups::normalize_groups(&base).is_ok());
    for threshold in [
        json!(0),
        json!(-1),
        json!(0.5),
        json!(9_007_199_254_740_992u64),
    ] {
        let mut value = base.clone();
        value[0]["conditions"][0]["threshold"] = threshold;
        assert!(groups::normalize_groups(&value).is_err());
    }
    let mut value = base.clone();
    value[0]["conditions"][0]["window"]["seconds"] = json!(59);
    assert!(groups::normalize_groups(&value).is_err());
    value = base;
    value[0]["conditions"][0]["models"] = json!(["outside"]);
    value[0]["conditions"][0]["source"] =
        json!({"id":"local","label":"local","models":["allowed"]});
    assert!(groups::normalize_groups(&value).is_err());
}

fn account_with_groups(groups: Vec<Group>) -> Value {
    json!({
        "id": "account",
        "provider": "raccoon",
        "limiterGroups": json_of(&groups),
    })
}

fn local_condition(metric: Metric, threshold: f64, models: &[&str], join: Join) -> Condition {
    Condition {
        join,
        source_id: "local".into(),
        source: None,
        models: models.iter().map(|model| (*model).into()).collect(),
        metric,
        comparison: Comparison::Gte,
        threshold,
        window: Some(Window { reset: Reset::Fixed, seconds: 60, ..Default::default() }),
        schedule: None,
    }
}

fn balance_condition(source_id: &str, models: &[&str], join: Join) -> Condition {
    Condition {
        join,
        source_id: source_id.into(),
        source: None,
        models: models.iter().map(|model| (*model).into()).collect(),
        metric: Metric::Remaining,
        comparison: Comparison::Lte,
        threshold: 0.0,
        window: None,
        schedule: None,
    }
}

fn account_facts(remaining: f64, unit: &str, sources: Vec<QuotaSource>) -> sources::Facts {
    sources::Facts::from([(
        "account".into(),
        sources::SourceFacts {
            sources,
            remaining: Some(remaining),
            unit: unit.into(),
            ..Default::default()
        },
    )])
}

fn unit_source(id: &str, unit: &str, remaining: f64, models: &[&str]) -> QuotaSource {
    serde_json::from_value(json!({
        "id": id, "label": id, "unit": unit, "remaining": remaining, "total": 100,
        "used": 100.0 - remaining, "models": models,
    }))
    .unwrap()
}

fn token_count_for(account_id: &str, condition: &Condition, tokens: i64, requests: i64, by_model: &[(&str, i64, i64)]) -> ((String, String), counter::Count) {
    let mut count = counter::Count::default();
    count.start = 0;
    count.tokens = tokens;
    count.requests = requests;
    for (model, model_tokens, model_requests) in by_model {
        count.by_model.insert(
            model.to_ascii_lowercase(),
            counter::ModelCount { tokens: *model_tokens, requests: *model_requests },
        );
    }
    ((account_id.into(), counter::key(condition)), count)
}

#[test]
fn free_model_exempts_pure_credit_balance_but_keeps_local_and_and_branch_blocks() {
    let balance = balance_condition("", &[], Join::Or);
    let token = local_condition(Metric::Tokens, 100.0, &[], Join::And);
    let facts = account_facts(0.0, "积分", vec![]);
    let is_free = |_: &str, model: &str| model.eq_ignore_ascii_case("free-a");

    // 纯积分余额命中：免费模型豁免，收费模型与空模型名仍拦截。
    let balance_only = account_with_groups(vec![group(vec![balance.clone()])]);
    assert!(!blocked_with_lookup(&balance_only, "free-a", &facts, &counter::Facts::new(), 1000, is_free));
    assert!(blocked_with_lookup(&balance_only, "paid-b", &facts, &counter::Facts::new(), 1000, is_free));
    assert!(blocked_with_lookup(&balance_only, "", &facts, &counter::Facts::new(), 1000, is_free));

    // 余额 AND Token 同时命中：保留本地保护拦截。
    let and_group = account_with_groups(vec![group(vec![balance, token.clone()])]);
    let counts = counter::Facts::from([token_count_for("account", &token, 120, 1, &[])]);
    assert!(blocked_with_lookup(&and_group, "free-a", &facts, &counts, 1000, is_free));

    // 单独 Token 命中：免费模型也不能豁免。
    let token_only_cond = local_condition(Metric::Tokens, 100.0, &[], Join::Or);
    let token_only = account_with_groups(vec![group(vec![token_only_cond.clone()])]);
    let counts = counter::Facts::from([token_count_for("account", &token_only_cond, 120, 1, &[])]);
    assert!(blocked_with_lookup(&token_only, "free-a", &facts, &counts, 1000, is_free));
}

#[test]
fn unmatched_branch_token_hit_does_not_prevent_free_model_exemption() {
    // 余额 <= 0 OR (Tokens >= 100 AND Requests >= 100)，读数 0、120、5：
    // 仅余额分支成立，未成立分支中的 Token 命中不能阻止免费模型豁免。
    let balance = balance_condition("", &[], Join::Or);
    let tokens = local_condition(Metric::Tokens, 100.0, &[], Join::Or);
    let requests = local_condition(Metric::Requests, 100.0, &[], Join::And);
    let account = account_with_groups(vec![group(vec![balance, tokens.clone(), requests.clone()])]);
    let facts = account_facts(0.0, "积分", vec![]);
    let counts = counter::Facts::from([
        token_count_for("account", &tokens, 120, 5, &[]),
        token_count_for("account", &requests, 120, 5, &[]),
    ]);
    let is_free = |_: &str, model: &str| model.eq_ignore_ascii_case("free-a");

    assert!(!blocked_with_lookup(&account, "free-a", &facts, &counts, 1000, is_free));
    assert!(blocked_with_lookup(&account, "paid-b", &facts, &counts, 1000, is_free));
}

#[test]
fn other_model_token_branch_does_not_block_free_model_in_models_target() {
    // 余额 <= 0 (整号) OR paid-b 的 Tokens >= 100，两个 OR 分支同时成立：
    // Target::Models 下 free-a 仅落入余额分支应豁免，paid-b 仍被拦截；
    // Target::Account 下任意成立分支覆盖整号，free-a 同样应保留拦截。
    let balance = balance_condition("", &[], Join::Or);
    let paid_tokens = local_condition(Metric::Tokens, 100.0, &["paid-b"], Join::Or);
    let facts = account_facts(0.0, "积分", vec![]);
    let counts = counter::Facts::from([token_count_for(
        "account",
        &paid_tokens,
        120,
        1,
        &[("paid-b", 120, 1)],
    )]);
    let is_free = |_: &str, model: &str| model.eq_ignore_ascii_case("free-a");

    let models_target = account_with_groups(vec![group(vec![balance.clone(), paid_tokens.clone()])]);
    assert!(!blocked_with_lookup(&models_target, "free-a", &facts, &counts, 1000, is_free));
    assert!(blocked_with_lookup(&models_target, "paid-b", &facts, &counts, 1000, is_free));
    assert!(blocked_with_lookup(&models_target, "paid-c", &facts, &counts, 1000, is_free));

    let mut whole_account = group(vec![balance, paid_tokens]);
    whole_account.target = Target::Account;
    let account_target = account_with_groups(vec![whole_account]);
    assert!(blocked_with_lookup(&account_target, "free-a", &facts, &counts, 1000, is_free));
    assert!(blocked_with_lookup(&account_target, "paid-b", &facts, &counts, 1000, is_free));
}

#[test]
fn non_credit_and_model_scoped_quotas_are_not_exempted() {
    let is_free = |_: &str, model: &str| model.eq_ignore_ascii_case("free-a");

    // 百分比时间窗、次数、免费 Token 与无单位具名窗口都不是积分余额，绝不豁免。
    for (unit, source_id) in [("%", "window"), ("次", "daily_calls"), ("tokens", "daily_tokens"), ("", "coding:5h")] {
        let cond = balance_condition(source_id, &[], Join::Or);
        let account = account_with_groups(vec![group(vec![cond])]);
        let facts = account_facts(0.0, unit, vec![unit_source(source_id, unit, 0.0, &[])]);
        assert!(
            blocked_with_lookup(&account, "free-a", &facts, &counter::Facts::new(), 1000, is_free),
            "unit={unit} source={source_id}"
        );
    }

    // 账号主额度为百分比或次数单位时也不豁免；传统无单位主余额继续豁免。
    for (unit, expected_blocked) in [("%", true), ("次", true), ("积分", false), ("credits", false), ("", false)] {
        let cond = balance_condition("", &[], Join::Or);
        let account = account_with_groups(vec![group(vec![cond])]);
        let facts = account_facts(0.0, unit, vec![]);
        assert_eq!(
            blocked_with_lookup(&account, "free-a", &facts, &counter::Facts::new(), 1000, is_free),
            expected_blocked,
            "primary unit={unit}"
        );
    }

    // 具名积分钱包（无模型限定）可以豁免；但绑定了具体模型的额度不豁免。
    let wallet_cond = balance_condition("wallet:daily", &[], Join::Or);
    let wallet_account = account_with_groups(vec![group(vec![wallet_cond])]);
    let wallet_facts = account_facts(0.0, "积分", vec![unit_source("wallet:daily", "积分", 0.0, &[])]);
    assert!(!blocked_with_lookup(&wallet_account, "free-a", &wallet_facts, &counter::Facts::new(), 1000, is_free));

    let scoped_cond = balance_condition("wallet:daily", &["free-a"], Join::Or);
    let scoped_account = account_with_groups(vec![group(vec![scoped_cond])]);
    assert!(blocked_with_lookup(&scoped_account, "free-a", &wallet_facts, &counter::Facts::new(), 1000, is_free));
}

#[test]
fn parses_numeric_multipliers_before_credit_strings() {
    // 有效倍率优先：raccoon 的免费模型同时有 0.5 的 billingMultiplier
    // 与 0 的 billingEffectiveMultiplier，实际计费以 effective 为准。
    assert_eq!(
        multiplier_of(&json!({
            "billingEffectiveMultiplier": 0,
            "billingMultiplier": 0.5,
            "pointsMultiplier": 0.5,
            "credits": "x0 credits",
        })),
        Some(0.0)
    );
    assert_eq!(
        multiplier_of(&json!({"billingMultiplier": 1, "credits": "x1 credits"})),
        Some(1.0)
    );
    // 高优先级字段为 null 时向后回退，为明确负数时立即判为无效，不降级成免费。
    assert_eq!(
        multiplier_of(&json!({
            "billingEffectiveMultiplier": null,
            "billingMultiplier": 0,
        })),
        Some(0.0)
    );
    assert_eq!(
        multiplier_of(&json!({
            "billingEffectiveMultiplier": -1,
            "credits": "x0 credits",
        })),
        None
    );
}

#[test]
fn parses_credit_display_strings() {
    assert_eq!(multiplier_of(&json!({"credits": "x0.00 credits"})), Some(0.0));
    assert_eq!(multiplier_of(&json!({"credits": "x0.0"})), Some(0.0));
    assert_eq!(multiplier_of(&json!({"credits": "×0 credits"})), Some(0.0));
    assert_eq!(multiplier_of(&json!({"credits": "x0.5 credits"})), Some(0.5));
    assert_eq!(multiplier_of(&json!({"credits": "x1.33 credits"})), Some(1.33));
    // 非数值展示（autoclaw 的低/中/高）不是计费读数，不做免费判定。
    assert_eq!(multiplier_of(&json!({"credits": "低"})), None);
    assert_eq!(multiplier_of(&json!({"credits": ""})), None);
    assert_eq!(multiplier_of(&json!({})), None);
}

#[test]
fn negative_non_finite_and_generic_fields_are_rejected() {
    assert_eq!(multiplier_of(&json!({"billingMultiplier": "x"})), None);
    assert_eq!(multiplier_of(&json!({"credits": "xNaN credits"})), None);
    // 负数倍率视为上游异常读数，绝不当免费放行。
    assert_eq!(multiplier_of(&json!({"billingEffectiveMultiplier": -1})), None);
    assert_eq!(multiplier_of(&json!({"billingMultiplier": -0.5})), None);
    assert_eq!(multiplier_of(&json!({"credits": -1})), None);
    assert_eq!(multiplier_of(&json!({"credits": "x-1 credits"})), None);
    assert_eq!(multiplier_of(&json!({"credits": "-0"})), None);
    assert!(!is_zero_multiplier(-0.0));
    assert!(is_zero_multiplier(0.0));
    // 宽泛字段名（rate / multiplier）不作为计费倍率，避免与其他语义冲突。
    assert_eq!(multiplier_of(&json!({"rate": 0})), None);
    assert_eq!(multiplier_of(&json!({"multiplier": 0})), None);
}

#[test]
fn parses_alternate_credit_fields_and_free_labels() {
    // LobsterAI 把 0 倍率写成「免费」。
    assert_eq!(multiplier_of(&json!({"credits": "免费"})), Some(0.0));
    assert_eq!(multiplier_of(&json!({"credits": "Free"})), Some(0.0));
    // CodeArts 的展示串是后缀形态。
    assert_eq!(multiplier_of(&json!({"credits": "0.7x"})), Some(0.7));
    assert_eq!(multiplier_of(&json!({"credits": "0x"})), Some(0.0));
    // creditMultiplier 兼容与数字形态的 0。
    assert_eq!(multiplier_of(&json!({"creditMultiplier": "x0"})), Some(0.0));
    assert_eq!(multiplier_of(&json!({"creditMultiplier": "x1"})), Some(1.0));
    assert_eq!(multiplier_of(&json!({"credits": 0})), Some(0.0));
}

#[test]
fn find_model_entry_prefers_id_over_name() {
    let manifest = vec![
        json!({"id": "glm-free", "name": "glm-5", "billingEffectiveMultiplier": 0}),
        json!({"id": "glm-5", "name": "GLM 5 Paid", "billingEffectiveMultiplier": 1}),
    ];
    let matched = find_model_entry(&manifest, "glm-5").unwrap();
    assert_eq!(matched["id"], "glm-5");
    assert_eq!(multiplier_of(matched), Some(1.0));
    let by_name = find_model_entry(&manifest, "GLM 5 Paid").unwrap();
    assert_eq!(by_name["id"], "glm-5");
}

#[test]
fn free_model_cache_reuses_lookup_across_accounts() {
    let mut cache = FreeModelCache::default();
    let mut lookups = 0usize;
    let balance = balance_condition("", &[], Join::Or);
    let account = account_with_groups(vec![group(vec![balance])]);
    let facts = account_facts(0.0, "积分", vec![]);
    for model in ["free-a", "FREE-A", " free-a ", "Free-A"] {
        assert!(!blocked_with_lookup(
            &account,
            model,
            &facts,
            &counter::Facts::new(),
            1000,
            |provider, name| {
                cache.is_free_with(provider, name, |_, target| {
                    lookups += 1;
                    target.eq_ignore_ascii_case("free-a")
                })
            },
        ));
    }
    assert_eq!(lookups, 1);
}

#[test]
fn fallback_remaining_covers_dumate_legacy_shape_without_affecting_explicit_null_or_multi_windows() {
    use crate::server::core::{account_order_balance::AccountSortBalance, usage_records};

    // 旧版 dumate 0.1.1/0.1.2 形态：无 totalLeft/available，只有单一 points 来源和单一主窗口
    let legacy_dumate = json!({
        "provider": "dumate",
        "unit": "积分",
        "quotaSources": [{
            "id": "points", "label": "搭子积分", "provider": "dumate",
            "remaining": 5310.0, "total": 5310.0, "used": 0.0, "unit": "积分", "unlimited": false
        }],
        "windows": [{
            "label": "搭子积分", "name": "搭子积分", "balance": 5310.0, "remaining": 5310.0,
            "total": 5310.0, "used": 0.0, "unit": "积分", "aside": false
        }]
    });
    assert_eq!(usage_records::extract_remaining(&legacy_dumate), (Some(5310.0), false));
    let sort_balance = AccountSortBalance::from_usage(&legacy_dumate);
    assert_eq!(sort_balance.comparable(), Some(5310.0));
    assert_eq!(sort_balance.unit, "积分");

    let parsed = sources::parse(&legacy_dumate);
    assert_eq!(parsed.remaining, Some(5310.0));
    let facts_map = sources::Facts::from([("dumate-1".into(), parsed)]);
    let account = json!({"id": "dumate-1", "provider": "dumate"});
    let default_cond = Condition {
        join: Join::Or, source_id: "account".into(), source: None, models: vec![],
        metric: Metric::Remaining, comparison: Comparison::Lt, threshold: 6000.0, window: None, schedule: None,
    };
    let reading = read(&account, &default_cond, &facts_map, &counter::Facts::new(), 1000);
    assert!(reading.known);
    assert_eq!(reading.value, Some(5310.0));
    assert!(reading.hit);

    // 显式 available: null（如 CodeArts 重叠分项 / 豆包工作）不得误兜底
    let explicit_null = json!({
        "available": null,
        "unit": "积分",
        "quotaSources": [{ "id": "meter:a", "remaining": 100.0, "unit": "积分" }]
    });
    assert_eq!(usage_records::extract_remaining(&explicit_null), (None, false));

    // 多时间窗口 / 百分比窗口（如 Antigravity / Kiro 周期重置）不得误当成主余额
    let rolling_window = json!({
        "unit": "credits",
        "windows": [{
            "label": "Credits", "remaining": 45.0, "limit": 50.0,
            "remainingPercent": 90.0, "resetsAt": 1_800_000_000_000_i64, "unit": "credits"
        }]
    });
    assert_eq!(usage_records::extract_remaining(&rolling_window), (None, false));
}

#[test]
fn time_window_skip_and_deprioritize_work_and_are_not_exempt_on_free_models() {
    // 2026-06-08 is Monday. 10:00 UTC+8 = 02:00 UTC
    let mon_10_00_bj = chrono::DateTime::parse_from_rfc3339("2026-06-08T10:00:00+08:00")
        .unwrap()
        .timestamp_millis();
    let mon_12_00_bj = chrono::DateTime::parse_from_rfc3339("2026-06-08T12:00:00+08:00")
        .unwrap()
        .timestamp_millis();
    let mon_15_00_bj = chrono::DateTime::parse_from_rfc3339("2026-06-08T15:00:00+08:00")
        .unwrap()
        .timestamp_millis();

    let cond = Condition {
        join: Join::Or,
        source_id: "schedule".into(),
        source: None,
        models: vec![],
        metric: Metric::TimeWindow,
        comparison: Comparison::Gte,
        threshold: 0.0,
        window: None,
        schedule: Some(TimeSchedule {
            mode: TimeScheduleMode::Exclude,
            days: vec![1, 2, 3, 4, 5],
            ranges: vec![TimeRange {
                start: "09:00".into(),
                end: "12:00".into(),
            }],
            utc_offset_minutes: Some(480),
        }),
    };

    // Skip action
    let skip_account = account_with_groups(vec![group(vec![cond.clone()])]);
    let is_free = |_: &str, model: &str| model.eq_ignore_ascii_case("free-a");

    // 10:00 hits (even for free models) and returns custom reason + exact 12:00 reset_at
    let info = action_info_with_lookup(
        &skip_account,
        "free-a",
        Action::Skip,
        &sources::Facts::new(),
        &counter::Facts::new(),
        mon_10_00_bj,
        is_free,
    );
    assert!(info.is_some());
    let (reason, reset_at) = info.unwrap();
    assert!(reason.contains("限制时段"), "reason={reason}");
    assert_eq!(reset_at, mon_12_00_bj);

    // 15:00 does not hit
    assert!(action_info_with_lookup(
        &skip_account,
        "paid-b",
        Action::Skip,
        &sources::Facts::new(),
        &counter::Facts::new(),
        mon_15_00_bj,
        is_free,
    )
    .is_none());

    // Deprioritize action does NOT block Skip, only hits Deprioritize
    let mut dep_group = group(vec![cond]);
    dep_group.action = Action::Deprioritize;
    let dep_account = account_with_groups(vec![dep_group]);
    assert!(action_info_with_lookup(
        &dep_account,
        "paid-b",
        Action::Skip,
        &sources::Facts::new(),
        &counter::Facts::new(),
        mon_10_00_bj,
        is_free,
    )
    .is_none());
    let dep_info = action_info_with_lookup(
        &dep_account,
        "paid-b",
        Action::Deprioritize,
        &sources::Facts::new(),
        &counter::Facts::new(),
        mon_10_00_bj,
        is_free,
    );
    assert!(dep_info.is_some());
    assert_eq!(dep_info.unwrap().1, mon_12_00_bj);
}

#[test]
fn time_window_group_normalization_validates_schedule() {
    let valid = json!([{
        "enabled": true,
        "action": "deprioritize",
        "target": "models",
        "conditions": [{
            "sourceId": "schedule",
            "metric": "time_window",
            "schedule": {
                "mode": "exclude",
                "days": [1, 2, 3, 4, 5],
                "ranges": [{"start": "09:00", "end": "18:00"}],
                "utcOffsetMinutes": 480
            }
        }]
    }]);
    let normalized = groups::normalize_groups(&valid).unwrap();
    assert_eq!(normalized.len(), 1);
    assert_eq!(normalized[0].action, Action::Deprioritize);
    assert_eq!(normalized[0].conditions[0].metric, Metric::TimeWindow);

    // Empty ranges must be rejected
    let mut bad = valid.clone();
    bad[0]["conditions"][0]["schedule"]["ranges"] = json!([]);
    assert!(groups::normalize_groups(&bad).is_err());

    // Equal start and end must be rejected
    let mut bad2 = valid;
    bad2[0]["conditions"][0]["schedule"]["ranges"] = json!([{"start": "09:00", "end": "09:00"}]);
    assert!(groups::normalize_groups(&bad2).is_err());
}

#[test]
fn legacy_script_window_source_id_falls_back_by_unique_label() {
    let mut saved = unit_source("window:script-0", "积分", 147.0, &[]);
    saved.label = "Credits".into();
    saved.provider = "raccoon".into();
    let mut cond = balance_condition("window:script-0", &[], Join::Or);
    cond.threshold = 200.0;
    cond.source = Some(saved);

    let mut daily_pool = unit_source("window:script:Daily pool", "积分", 500.0, &[]);
    daily_pool.label = "Daily pool".into();
    let mut credits = unit_source("window:script:Credits", "积分", 147.0, &[]);
    credits.label = "Credits".into();

    let account = account_with_groups(vec![group(vec![cond.clone()])]);
    let facts_with_daily = account_facts(147.0, "积分", vec![daily_pool, credits.clone()]);
    let facts_without_daily = account_facts(147.0, "积分", vec![credits]);

    for facts in [&facts_with_daily, &facts_without_daily] {
        let reading = read(&account, &cond, facts, &counter::Facts::new(), 1_000);
        assert!(reading.known, "legacy script-0 should resolve to window:script:Credits");
        assert_eq!(reading.value, Some(147.0));
        assert!(reading.hit);
        assert!(exemptable_balance_condition(&account, &cond, facts, &reading));
    }
}

#[test]
fn legacy_script_window_fallback_rejects_missing_or_ambiguous_labels_and_non_legacy_ids() {
    let mut credits_a = unit_source("window:script:Credits", "积分", 100.0, &[]);
    credits_a.label = "Credits".into();
    let mut credits_b = unit_source("window:script:Credits-2", "积分", 200.0, &[]);
    credits_b.label = "Credits".into();

    // Missing source snapshot label: must not guess
    let no_label = balance_condition("window:script-0", &[], Join::Or);
    let account = account_with_groups(vec![group(vec![no_label.clone()])]);
    let single_facts = account_facts(100.0, "积分", vec![credits_a.clone()]);
    assert!(!read(&account, &no_label, &single_facts, &counter::Facts::new(), 1_000).known);

    // Ambiguous duplicate label: must not guess
    let mut ambiguous_saved = unit_source("window:script-0", "积分", 100.0, &[]);
    ambiguous_saved.label = "Credits".into();
    let mut ambiguous = balance_condition("window:script-0", &[], Join::Or);
    ambiguous.source = Some(ambiguous_saved);
    let dup_facts = account_facts(100.0, "积分", vec![credits_a.clone(), credits_b]);
    assert!(!read(&account, &ambiguous, &dup_facts, &counter::Facts::new(), 1_000).known);

    // Non-legacy source_id must require exact ID match
    let mut non_legacy_saved = unit_source("window:other:Credits", "积分", 100.0, &[]);
    non_legacy_saved.label = "Credits".into();
    let mut non_legacy = balance_condition("window:other:Credits", &[], Join::Or);
    non_legacy.source = Some(non_legacy_saved);
    assert!(!read(&account, &non_legacy, &single_facts, &counter::Facts::new(), 1_000).known);
}
