//! 可独立安装的 OpenCode（v1 / v2）/ Pi / Magpie 提供商脚本，共用按需下载的 Bun 宿主。

mod bun;
mod bun_config;
mod catalog;
mod distribution;
mod dependencies;
mod download;
mod website;
pub(crate) mod icons;
pub(crate) mod identities;
mod login_ui;
mod local;
pub(super) mod model_catalog;
pub(crate) mod native;
mod operations;
mod packages;
mod protocol;
pub(super) mod runtime;
mod source;
mod settings;
pub use bun::{configure_runtime, snapshot as runtime_snapshot, test_candidate as test_runtime};
pub use settings::configure;
pub(super) mod storage;
mod trace;
mod transport;
mod updates;
mod usage;
pub use usage::install_stats;
pub(super) use usage::record as record_usage;
mod websocket;

pub(crate) use login_ui::{decorate as decorate_login, remember as remember_login};
pub(super) use websocket::{abort as abort_ws, open as open_ws, open_with_policy as open_ws_with_policy, read as read_ws, send as send_ws};
pub use operations::{
    bind_alias, change, dismiss_error, install, install_archive, operation, preview_archive,
    reconcile_after_restore,
};
pub use packages::MAX_PACKAGE_BYTES;
pub(super) use protocol::{close as close_stream, open as open_stream, push as push_stream};
pub(super) use runtime::{host, observe_concurrency, package_for_provider, registered_label};
pub use runtime::{
    badge_snapshot, concurrency_default, installed_provider, known_provider, provider_icons,
    provider_state, snapshot, snapshot_installed, snapshot_store, start, store_counts,
};
pub use updates::check as check_updates;
pub(crate) use updates::{refresh_outcomes as refresh_update_outcomes, snapshot as updates_snapshot};
pub(crate) use catalog::{refresh_now as refresh_catalog_now, status as catalog_status};
pub(crate) use model_catalog::refresh_if_active as refresh_model_catalog_if_active;
pub fn refresh_catalog() -> serde_json::Value {
    catalog::wake(true);
    catalog::status()
}
pub(crate) fn refresh_catalog_on_page_open() {
    catalog::wake_for_page_open();
}
pub(super) use trace::{
    find as capture_for_trace, note_upstream_request_id as note_upstream_request_id_for_trace,
    register as register_trace,
};
pub(super) use transport::{
    clear as clear_transport, close as close_http, convert as convert_request, open, open_body_with_policy, open_frozen_once, open_pinned,
    open_tracked_body_with_policy, open_tracked_pinned_body, HttpOpenError, HttpOpenFailureStage, RequestBody,
    read as read_http, resolve_proxy, HttpDeadline, HttpHandle,
};

pub const HOST_ID: &str = "agent2api-script-host";
pub const MINIMAX_PACKAGE: &str = "@magpie-community/opencode-minimax-auth";
pub const MINIMAX_VERSION: &str = "0.2.1";

pub fn is_package(id: &str) -> bool {
    id.starts_with("script-")
}

fn root() -> std::path::PathBuf {
    crate::server::config::config_dir().join("script-plugins")
}

fn script_files() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "bunfig.toml",
            "env = false\n[install]\nauto = \"disable\"\n",
        ),
        (
            "package.json",
            "{\"name\":\"agent2api-script-host\",\"private\":true,\"type\":\"module\"}\n",
        ),
        ("main.mjs", include_str!("host/main.mjs")),
        ("wire.mjs", include_str!("host/wire.mjs")),
        ("loader.mjs", include_str!("host/loader.mjs")),
        ("environment.mjs", include_str!("host/environment.mjs")),
        ("entries.mjs", include_str!("host/entries.mjs")),
        ("opencode-v2.mjs", include_str!("host/opencode-v2.mjs")),
        ("pi-protocol.mjs", include_str!("host/pi-protocol.mjs")),
        ("pi-adapter.mjs", include_str!("host/pi-adapter.mjs")),
        ("identity.mjs", include_str!("host/identity.mjs")),
        ("catalog.mjs", include_str!("host/catalog.mjs")),
        ("model-records.mjs", include_str!("host/model-records.mjs")),
        ("local-provider.mjs", include_str!("host/local-provider.mjs")),
        ("local-process.mjs", include_str!("host/local-process.mjs")),
        ("accounts.mjs", include_str!("host/accounts.mjs")),
        ("auth-record.mjs", include_str!("host/auth-record.mjs")),
        ("diagnostics.mjs", include_str!("host/diagnostics.mjs")),
        ("login.mjs", include_str!("host/login.mjs")),
        ("localization.mjs", include_str!("host/localization.mjs")),
        ("login-policy.mjs", include_str!("host/login-policy.mjs")),
        ("login-prompts.mjs", include_str!("host/login-prompts.mjs")),
        ("login-network.mjs", include_str!("host/login-network.mjs")),
        ("models.mjs", include_str!("host/models.mjs")),
        ("images.mjs", include_str!("host/images.mjs")),
    ("provider.mjs", include_str!("host/provider.mjs")),
        ("gemini.mjs", include_str!("host/gemini.mjs")),
        ("request.mjs", include_str!("host/request.mjs")),
        ("errors.mjs", include_str!("host/errors.mjs")),
        ("allowance.mjs", include_str!("host/allowance.mjs")),
        ("reports.mjs", include_str!("host/reports.mjs")),
        ("usage-policy.mjs", include_str!("host/usage-policy.mjs")),
        ("concurrency.mjs", include_str!("host/concurrency.mjs")),
        ("fetch.mjs", include_str!("host/fetch.mjs")),
        ("http2.mjs", include_str!("host/http2.mjs")),
        ("websocket.mjs", include_str!("host/websocket.mjs")),
    ]
}
