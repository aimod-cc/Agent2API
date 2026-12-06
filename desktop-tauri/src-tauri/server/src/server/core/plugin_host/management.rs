use serde_json::{json, Value};

mod provider_docs;

pub fn snapshot() -> Value {
    snapshot_with_packs(&super::list_packs())
}

pub fn provider_docs_snapshot() -> Value {
    json!(provider_docs::snapshot(&super::list_packs()))
}

pub fn snapshot_with_packs(packs: &[super::PackSummary]) -> Value {
    let host = super::runtime::status().map(|status| {
        json!({
            "running": status.running, "ready": status.ready, "providers": status.providers, "crashes": status.crashes,
            "disabled": status.disabled, "lastError": status.last_error,
        })
    });
    let provider_docs = provider_docs::snapshot(packs);
    json!({
        "packs": packs, "host": host, "wasm": super::wasm::contract(),
        "adminPanels": super::admin_panels(), "accountFeatures": super::account_features(),
        "desktopLaunch": super::wasm::desktop_launch::summaries(),
        "desktopLaunchHost": super::wasm::desktop_launch::host_status(),
        "providerDocs": provider_docs,
    })
}
