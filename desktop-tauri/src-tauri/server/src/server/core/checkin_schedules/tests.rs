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

#[test]
fn preserves_unloaded_plugin_providers_across_upsert_and_list() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::preserves_unloaded_plugin_providers_across_upsert_and_list"
        ),
        || {
            let (_dir, _db) = init_isolated_db();
            let initial_providers: Vec<String> = auto_checkin::CHECKIN_PROVIDERS
                .iter()
                .map(|id| id.to_string())
                .chain(
                    [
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
                    .map(str::to_string),
                )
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

            // 再次 list 仍完整保留，且已补记到 pluginProvidersSeen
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
            let (_dir, db) = init_isolated_db();
            let store = AccountStore::with_db(Some(db));
            let auth = AuthService::new(store.clone());
            let billing = BillingService::new(auth);
            let service = auto_checkin::AutoCheckin::new(store, billing);

            // 先通过兼容入口 /api/auto-checkin 保存：应保留插件，同时过滤无签到的内置/custom/停用身份
            service
                .configure(&json!({
                    "providers": [
                        "workbuddy",
                        "intern-inkstone",
                        "zcode",
                        "catpaw",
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
