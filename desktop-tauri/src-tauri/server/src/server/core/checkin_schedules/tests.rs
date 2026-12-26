use serde_json::{json, Value};

use super::*;
use crate::server::core::account_store::AccountStore;
use crate::server::core::auth::AuthService;
use crate::server::core::billing::BillingService;
use crate::server::db::Db;

fn init_isolated_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let db = Db::open(&dir.path().join("agent2api.db")).expect("打开测试库失败");
    config::init(Some(db.clone()));
    (dir, db)
}

fn install_test_plugin(
    store: &AccountStore,
    id: &str,
    kind: crate::server::core::providers::ProviderKind,
    label: &str,
    daily: bool,
    modes: Vec<agent2api_provider_protocol::CheckinMode>,
    admin_panels: Vec<agent2api_provider_protocol::AdminPanel>,
) {
    use std::sync::Arc;
    use agent2api_provider_protocol as proto;
    use crate::server::core::plugin_host::{self, Host, HostOptions, RpcAdapter, StoreCallbacks};

    let info = proto::ProviderInfo {
        id: proto::ProviderId(id.to_string()),
        label: label.to_string(),
        order: 16,
        capabilities: proto::Capabilities {
            checkin: daily && modes.is_empty(),
            claims: !modes.is_empty(),
            ..Default::default()
        },
        login_methods: Vec::new(),
        default_models: Vec::new(),
        needs_proxy: false,
        refusal_finishes: Vec::new(),
        refusal_markers: Vec::new(),
        admin_panels,
        account_features: None,
        checkin: Some(proto::CheckinInfo {
            daily,
            modes,
            ..Default::default()
        }),
        error_classifications: Vec::new(),
        error_rules: Vec::new(),
    };
    let host = Arc::new(Host::new(
        HostOptions::new("dummy-plugin"),
        Arc::new(StoreCallbacks::new(store.clone())),
    ));
    let adapter = Arc::new(RpcAdapter::new(id.to_string(), kind, host, info));
    plugin_host::install_provider(id.to_string(), adapter);
}

struct PluginCleanup(Vec<&'static str>);
impl Drop for PluginCleanup {
    fn drop(&mut self) {
        for id in &self.0 {
            crate::server::core::plugin_host::remove(id);
        }
    }
}

#[test]
fn preserves_unloaded_plugin_providers_across_upsert_and_list() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::preserves_unloaded_plugin_providers_across_upsert_and_list"
        ),
        || {
            let (_dir, _db) = init_isolated_db();
            let initial_providers: Vec<String> = [
                "workbuddy",
                "raccoon",
                "agnes-code",
                "agnes-code-cn",
                "codar",
                "codearts-plugin",
                "dumate",
                "intern-inkstone",
                "monkeycode",
                "monkeycode-intl",
                "officeace-plugin",
                "campaign:doubaowork",
            ]
            .into_iter()
            .map(str::to_string)
            .collect();

            // 模拟 KV 中已存有插件 provider 但尚未写入 pluginProvidersSeen 的存量条目
            auto_checkin::write_state(json!({
                "enabled": true,
                "schedules": [{
                    "id": "default",
                    "enabled": true,
                    "time": "00:01",
                    "timeEnd": "00:10",
                    "providers": initial_providers,
                    "providerTimes": {
                        "intern-inkstone": "08:30",
                        "campaign:doubaowork": "12:00"
                    }
                }]
            }));

            // 读侧 list 应保留全部未加载插件及限时活动，同时保留逐家时刻覆盖
            let before = list();
            assert_eq!(before.len(), 1);
            assert!(before[0].providers.iter().any(|id| id == "intern-inkstone"));
            assert!(before[0].providers.iter().any(|id| id == "codearts-plugin"));
            assert!(before[0].providers.iter().any(|id| id == "monkeycode-intl"));
            assert!(before[0].providers.iter().any(|id| id == "campaign:doubaowork"));
            assert_eq!(
                before[0].provider_times.get("intern-inkstone").map(String::as_str),
                Some("08:30")
            );

            // 模拟 Issue #905：仅去掉 raccoon 后通过 POST /api/checkin-schedules 保存
            let submitted: Vec<String> = before[0]
                .providers
                .iter()
                .filter(|id| id.as_str() != "raccoon")
                .cloned()
                .collect();
            let saved = upsert(&json!({
                "id": "default",
                "enabled": true,
                "time": "00:01",
                "timeEnd": "00:10",
                "providers": submitted,
                "providerTimes": {
                    "intern-inkstone": "08:30",
                    "campaign:doubaowork": "12:00"
                }
            }))
            .expect("保存签到计划应成功");

            assert!(!saved.providers.iter().any(|id| id == "raccoon"));
            for expected in [
                "workbuddy",
                "agnes-code",
                "agnes-code-cn",
                "codar",
                "codearts-plugin",
                "dumate",
                "intern-inkstone",
                "monkeycode",
                "monkeycode-intl",
                "officeace-plugin",
                "campaign:doubaowork",
            ] {
                assert!(
                    saved.providers.iter().any(|id| id == expected),
                    "保存后不应丢失插件目标 {expected}"
                );
            }
            assert_eq!(
                saved.provider_times.get("intern-inkstone").map(String::as_str),
                Some("08:30")
            );

            // 再次 list 仍完整保留，且所有非活动每日签到提供商均已记入 pluginProvidersSeen
            let after = list();
            assert_eq!(after[0].providers, saved.providers);
            let seen: Vec<String> = auto_checkin::raw_object()
                .get("pluginProvidersSeen")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            assert!(seen.iter().any(|id| id == "workbuddy"));
            assert!(seen.iter().any(|id| id == "raccoon"));
            assert!(seen.iter().any(|id| id == "intern-inkstone"));
            assert!(seen.iter().any(|id| id == "monkeycode"));
            assert!(!seen.iter().any(|id| id == "campaign:doubaowork"));
        },
    );
}

#[test]
fn rejects_non_checkin_builtins_and_keeps_explicit_uncheck() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::rejects_non_checkin_builtins_and_keeps_explicit_uncheck"
        ),
        || {
            use crate::server::core::providers::ProviderKind;

            let (_dir, db) = init_isolated_db();
            let store = AccountStore::with_db(Some(db));
            let _cleanup = PluginCleanup(vec!["catpaw-no-daily"]);
            install_test_plugin(
                &store,
                "catpaw-no-daily",
                ProviderKind::CatPaw,
                "无每日签到测试插件",
                false,
                Vec::new(),
                Vec::new(),
            );

            let auth = AuthService::new(store.clone());
            let billing = BillingService::new(auth);
            let service = auto_checkin::AutoCheckin::new(store, billing);

            // 兼容入口 /api/auto-checkin 保存：保留合法未加载插件，过滤 daily:false / 内置订阅 / custom / 停用 / 非法 ID
            service
                .configure(&json!({
                    "providers": [
                        "workbuddy",
                        "intern-inkstone",
                        "catpaw-no-daily",
                        "claude-subscription",
                        "custom-1234",
                        "cline-pass",
                        "bad provider"
                    ]
                }))
                .expect("配置应成功");

            let entries = list();
            assert_eq!(entries[0].providers, vec!["workbuddy", "intern-inkstone"]);

            // 用户显式取消勾选 intern-inkstone 后，应真的从计划中移除，但保留在 pluginProvidersSeen
            let updated = upsert(&json!({
                "id": "default",
                "time": "00:01",
                "providers": ["workbuddy"]
            }))
            .expect("取消勾选应成功");
            assert_eq!(updated.providers, vec!["workbuddy"]);

            let seen: Vec<String> = auto_checkin::raw_object()
                .get("pluginProvidersSeen")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            assert!(seen.iter().any(|id| id == "intern-inkstone"));
        },
    );
}

#[test]
fn switching_daily_activity_plugin_keeps_metadata_and_schedule_providers() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::switching_daily_activity_plugin_keeps_metadata_and_schedule_providers"
        ),
        || {
            use std::sync::Arc;
            use agent2api_provider_protocol as proto;
            use crate::server::core::plugin_host::{self, Host, HostOptions, RpcAdapter, StoreCallbacks};
            use crate::server::core::providers::ProviderKind;

            struct Cleanup(&'static [&'static str]);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    for id in self.0 {
                        plugin_host::remove(id);
                    }
                }
            }

            let (_dir, db) = init_isolated_db();
            let store = AccountStore::with_db(Some(db));
            let _cleanup = Cleanup(&["workbuddy-intl", "partner-daily-activity"]);

            for (id, kind, label) in [
                ("workbuddy-intl", ProviderKind::WorkBuddyIntl, "WorkBuddy 国际版"),
                ("partner-daily-activity", ProviderKind::WorkBuddy, "第三方日活平台"),
            ] {
                let mut info = proto::ProviderInfo {
                    id: proto::ProviderId(id.to_string()),
                    label: label.to_string(),
                    order: 16,
                    capabilities: proto::Capabilities {
                        checkin: false,
                        claims: true,
                        ..Default::default()
                    },
                    login_methods: Vec::new(),
                    default_models: Vec::new(),
                    needs_proxy: false,
                    refusal_finishes: Vec::new(),
                    refusal_markers: Vec::new(),
                    admin_panels: vec![proto::AdminPanel::DailyKeepalive],
                    account_features: None,
                    checkin: Some(proto::CheckinInfo {
                        daily: true,
                        modes: vec![
                            proto::CheckinMode::Keepalive,
                            proto::CheckinMode::Claim,
                            proto::CheckinMode::Full,
                        ],
                        ..Default::default()
                    }),
                    error_classifications: Vec::new(),
                    error_rules: Vec::new(),
                };
                info.capabilities.checkin = false;
                let host = Arc::new(Host::new(
                    HostOptions::new("dummy-plugin"),
                    Arc::new(StoreCallbacks::new(store.clone())),
                ));
                let adapter = Arc::new(RpcAdapter::new(id.to_string(), kind, host, info));
                // 仅登记在 registry（不放入 runtime.hosts），精确复现热更新停旧宿主后的切换空窗期。
                plugin_host::install_provider(id.to_string(), adapter);
            }

            assert!(plugin_host::serves_provider("workbuddy-intl"));
            assert!(plugin_host::checkin_of("workbuddy-intl").is_some_and(|c| c.daily));
            assert!(plugin_host::supports_daily_activity("workbuddy-intl"));
            assert!(plugin_host::supports_daily_activity("partner-daily-activity"));
            assert!(!plugin_host::has_campaign_rewards("workbuddy-intl"));
            assert!(!plugin_host::has_campaign_rewards("partner-daily-activity"));

            let daily_providers = plugin_host::daily_activity_providers();
            assert!(daily_providers.iter().any(|id| id == "workbuddy-intl"));
            assert!(daily_providers.iter().any(|id| id == "partner-daily-activity"));

            let known = auto_checkin::checkin_providers();
            assert!(known.iter().any(|id| id == "workbuddy-intl"));
            assert!(known.iter().any(|id| id == "partner-daily-activity"));

            auto_checkin::write_state(json!({
                "enabled": true,
                "schedules": [{
                    "id": "default",
                    "enabled": true,
                    "time": "00:01",
                    "timeEnd": "00:10",
                    "providers": ["workbuddy", "workbuddy-intl", "partner-daily-activity"],
                    "providerTimes": {
                        "workbuddy-intl": "00:05"
                    }
                }]
            }));

            mark_fired_providers("default", &["workbuddy".to_string()], "2026-12-17");

            let entries = list();
            assert_eq!(entries.len(), 1);
            assert!(entries[0].providers.iter().any(|id| id == "workbuddy-intl"));
            assert!(entries[0].providers.iter().any(|id| id == "partner-daily-activity"));
            assert_eq!(
                entries[0].provider_times.get("workbuddy-intl").map(String::as_str),
                Some("00:05")
            );
        },
    );
}

#[test]
fn patch_entry_updates_runtime_fields_without_overwriting_saved_providers() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::patch_entry_updates_runtime_fields_without_overwriting_saved_providers"
        ),
        || {
            let (_dir, _db) = init_isolated_db();
            auto_checkin::write_state(json!({
                "enabled": true,
                "schedules": [{
                    "id": "default",
                    "enabled": true,
                    "time": "00:01",
                    "timeEnd": "00:10",
                    "providers": ["workbuddy", "workbuddy-intl", "legacy-unloaded-provider"],
                    "providerTimes": {
                        "workbuddy-intl": "00:05",
                        "legacy-unloaded-provider": "09:00"
                    }
                }]
            }));

            mark_fired_providers("default", &["workbuddy".to_string()], "2026-12-17");
            mark_retried_providers("default", &["workbuddy".to_string()], "2026-12-17");
            mark_result("default", Some(json!({ "date": "2026-12-17", "succeeded": 1 })));

            let raw = auto_checkin::raw_object();
            let entry = &raw["schedules"][0];
            assert_eq!(
                entry["providers"],
                json!(["workbuddy", "workbuddy-intl", "legacy-unloaded-provider"])
            );
            assert_eq!(
                entry["providerTimes"],
                json!({
                    "workbuddy-intl": "00:05",
                    "legacy-unloaded-provider": "09:00"
                })
            );
            assert_eq!(entry["lastFiredProviders"]["workbuddy"], json!("2026-12-17"));
            assert_eq!(entry["lastRetriedProviders"]["workbuddy"], json!("2026-12-17"));
            assert_eq!(entry["lastResult"]["succeeded"], json!(1));
        },
    );
}

#[test]
fn rolling_until_within_or_before_window_is_randomized_and_stable() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:00:30+08:00")
        .unwrap()
        .with_timezone(&crate::server::core::beijing::offset());
    let midnight_ms = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:00:00+08:00")
        .unwrap()
        .timestamp_millis();
    let window_start = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:01:00+08:00")
        .unwrap()
        .timestamp_millis();
    let window_end = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:10:00+08:00")
        .unwrap()
        .timestamp_millis();
    let mid_window_until = chrono::DateTime::parse_from_rfc3339("2026-12-18T00:04:00+08:00")
        .unwrap()
        .timestamp_millis();
    let afternoon_until = chrono::DateTime::parse_from_rfc3339("2026-12-18T16:30:00+08:00")
        .unwrap()
        .timestamp_millis();

    let mut schedule = Schedule {
        id: "default".to_string(),
        label: "默认".to_string(),
        enabled: true,
        time: "00:01".to_string(),
        time_end: "00:10".to_string(),
        providers: vec!["lobsterai".to_string()],
        provider_times: Default::default(),
        retry_time: "00:10".to_string(),
        retry_gap_minutes: 10,
        retry_limit: 2,
        last_fired_date: None,
        last_fired_providers: Default::default(),
        last_retried_providers: Default::default(),
        last_result: None,
        account_plan: Default::default(),
    };

    let mut targets = Vec::new();
    for idx in 0..8 {
        targets.push((
            "lobsterai".to_string(),
            json!({
                "id": format!("acc-{idx}"),
                "dailyCheckin": {
                    "kind": "rolling",
                    "at": midnight_ms - 3_600_000,
                    "until": midnight_ms,
                    "completed": true,
                    "completedCount": 1,
                    "totalCount": 1,
                    "sourcesComplete": true,
                }
            }),
        ));
    }
    targets.push((
        "lobsterai".to_string(),
        json!({
            "id": "acc-mid",
            "dailyCheckin": {
                "kind": "rolling",
                "at": mid_window_until - 86_400_000,
                "until": mid_window_until,
                "completed": true,
                "completedCount": 1,
                "totalCount": 1,
                "sourcesComplete": true,
            }
        }),
    ));
    targets.push((
        "lobsterai".to_string(),
        json!({
            "id": "acc-afternoon",
            "dailyCheckin": {
                "kind": "rolling",
                "at": afternoon_until - 86_400_000,
                "until": afternoon_until,
                "completed": true,
                "completedCount": 1,
                "totalCount": 1,
                "sourcesComplete": true,
            }
        }),
    ));

    let plan = account_plan::prepare(&schedule, &targets, now).unwrap();

    let mut midnight_times = std::collections::BTreeSet::new();
    for idx in 0..8 {
        let planned = plan.accounts.get(&format!("acc-{idx}")).unwrap();
        assert!(
            (window_start..=window_end).contains(&planned.at),
            "acc-{idx} planned at {} outside [{window_start}, {window_end}]",
            planned.at
        );
        midnight_times.insert(planned.at);
    }
    assert!(
        midnight_times.len() > 1,
        "expected midnight rolling accounts to be staggered across the window"
    );

    let mid_planned = plan.accounts.get("acc-mid").unwrap();
    assert!(
        (mid_window_until..=window_end).contains(&mid_planned.at),
        "acc-mid planned at {} outside [{mid_window_until}, {window_end}]",
        mid_planned.at
    );

    let afternoon_planned = plan.accounts.get("acc-afternoon").unwrap();
    assert_eq!(afternoon_planned.at, afternoon_until);

    // 重复 prepare 且窗口未变时，已分配的随机时间应保持稳定不重抽。
    schedule.account_plan = plan.clone();
    let second = account_plan::prepare(&schedule, &targets, now).unwrap();
    assert_eq!(second, plan);
}

#[test]
fn extend_plugin_providers_once_unifies_daily_plugins_and_respects_legacy_uncheck() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::extend_plugin_providers_once_unifies_daily_plugins_and_respects_legacy_uncheck"
        ),
        || {
            use crate::server::core::providers::ProviderKind;

            let (_dir, db) = init_isolated_db();
            let store = AccountStore::with_db(Some(db));
            let _cleanup = PluginCleanup(vec![
                "workbuddy",
                "raccoon",
                "brand-new-daily-plugin",
                "daily-off-plugin",
            ]);

            install_test_plugin(
                &store,
                "workbuddy",
                ProviderKind::WorkBuddy,
                "WorkBuddy 国内版",
                true,
                Vec::new(),
                Vec::new(),
            );
            install_test_plugin(
                &store,
                "raccoon",
                ProviderKind::Raccoon,
                "小浣熊",
                true,
                Vec::new(),
                Vec::new(),
            );
            install_test_plugin(
                &store,
                "brand-new-daily-plugin",
                ProviderKind::WorkBuddy,
                "全新签到插件",
                true,
                Vec::new(),
                Vec::new(),
            );
            install_test_plugin(
                &store,
                "daily-off-plugin",
                ProviderKind::CatPaw,
                "无每日签到插件",
                false,
                Vec::new(),
                Vec::new(),
            );

            // 模拟老版本升级：providersVersion == 7 且用户曾主动取消勾选过 raccoon
            auto_checkin::write_state(json!({
                "enabled": true,
                "providersVersion": 7,
                "schedules": [{
                    "id": "default",
                    "enabled": true,
                    "time": "00:01",
                    "timeEnd": "00:10",
                    "retryTime": "00:10",
                    "providers": ["workbuddy", "intern-inkstone"],
                    "providerTimes": {
                        "intern-inkstone": "08:30"
                    }
                }]
            }));

            assert!(extend_plugin_providers_once());
            let entries = list();
            assert_eq!(entries.len(), 1);
            assert!(entries[0].providers.iter().any(|id| id == "workbuddy"));
            assert!(entries[0].providers.iter().any(|id| id == "intern-inkstone"));
            assert!(entries[0].providers.iter().any(|id| id == "brand-new-daily-plugin"));
            assert!(!entries[0].providers.iter().any(|id| id == "raccoon"));
            assert!(!entries[0].providers.iter().any(|id| id == "daily-off-plugin"));
            assert_eq!(
                entries[0].provider_times.get("intern-inkstone").map(String::as_str),
                Some("08:30")
            );
            let raw = auto_checkin::raw_object();
            assert_eq!(raw.get("unifiedPluginSeen").and_then(Value::as_bool), Some(true));
            let seen: Vec<String> = raw
                .get("pluginProvidersSeen")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            for expected in ["workbuddy", "intern-inkstone", "raccoon", "brand-new-daily-plugin"] {
                assert!(seen.iter().any(|id| id == expected), "seen 应包含 {expected}");
            }
            assert!(!seen.iter().any(|id| id == "daily-off-plugin"));

            // 幂等：再次调用不再改动
            assert!(!extend_plugin_providers_once());

            // 用户之后显式取消勾选 brand-new-daily-plugin 应生效且不再被补回
            let updated = upsert(&json!({
                "id": "default",
                "time": "00:01",
                "timeEnd": "00:10",
                "retryTime": "00:10",
                "providers": ["workbuddy", "intern-inkstone"]
            }))
            .expect("取消勾选新插件应成功");
            assert!(!updated.providers.iter().any(|id| id == "brand-new-daily-plugin"));
            assert!(!extend_plugin_providers_once());
            assert!(!list()[0].providers.iter().any(|id| id == "brand-new-daily-plugin"));
        },
    );
}
