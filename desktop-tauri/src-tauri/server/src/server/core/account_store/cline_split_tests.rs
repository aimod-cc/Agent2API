use serde_json::{json, Value};

use crate::server::core::account_store::state::{
    AccountState, StoredAccount, PRIORITY_SCOPE_GLOBAL,
};
use crate::server::core::account_store::store::AccountStore;

fn account_from(value: Value) -> StoredAccount {
    StoredAccount::from_value(value).expect("valid account json")
}

#[test]
fn migrate_cline_accounts_skips_plugin_records_and_migrates_legacy_ones() {
    let mut state = AccountState {
        priority_scope: Some(PRIORITY_SCOPE_GLOBAL.to_string()),
        accounts: vec![
            account_from(json!({
                "id": "cline-plugin-1",
                "provider": "cline",
                "pluginSecret": { "refreshToken": "tok" },
                "pluginPublic": { "email": "plugin@example.com" }
            })),
            account_from(json!({
                "id": "cline-usr-free",
                "provider": "cline",
                "pool": "free",
                "refreshToken": "legacy-free"
            })),
            account_from(json!({
                "id": "cline-usr-pass",
                "provider": "cline",
                "refreshToken": "legacy-pass"
            })),
        ],
    };

    let renamed = AccountStore::migrate_cline_accounts(&mut state);
    assert_eq!(renamed, 2);

    assert_eq!(state.accounts[0].provider(), "cline");
    assert_eq!(state.accounts[0].id(), "cline-plugin-1");
    assert!(AccountStore::is_plugin_record(&state.accounts[0]));

    assert_eq!(state.accounts[1].provider(), "cline-free");
    assert_eq!(state.accounts[1].id(), "cline-free-usr-free");
    assert!(state.accounts[1].get("pool").is_none());

    assert_eq!(state.accounts[2].provider(), "cline-pass");
    assert_eq!(state.accounts[2].id(), "cline-pass-usr-pass");
}

#[test]
fn script_plugin_installed_provider_detects_cline_without_accounts() {
    assert!(!crate::server::core::plugin_host::script::installed_provider("cline"));
    let registry_path = crate::server::config::config_dir()
        .join("script-plugins")
        .join("registry.json");
    std::fs::create_dir_all(registry_path.parent().expect("parent")).expect("create script-plugins dir");
    std::fs::write(
        &registry_path,
        serde_json::to_vec(&json!({
            "packages": [{
                "id": "script-cline-demo",
                "name": "opencode-cline-auth",
                "version": "1.0.0",
                "directory": "script-cline-demo/abc",
                "enabled": true,
                "installedAt": 1,
                "providers": ["cline"]
            }]
        }))
        .expect("serialize registry"),
    )
    .expect("write registry.json");

    assert!(crate::server::core::plugin_host::script::installed_provider("cline"));
    assert!(!crate::server::core::plugin_host::script::installed_provider("other-provider"));

    let _ = std::fs::remove_file(&registry_path);
}
