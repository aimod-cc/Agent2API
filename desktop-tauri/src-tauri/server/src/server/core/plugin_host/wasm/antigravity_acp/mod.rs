//! Antigravity 官方 `agy` CLI / ACP 受控宿主能力（`antigravity.acp.v1`）。
//! 仅允许 `provider == "antigravity"` 的 WASM 插件调用，彻底替代高风控的直接 CloudCode HTTP 反代。

mod acp_proto;
mod binary;
mod cli;
mod cloak;
mod debug_capture;
mod history_gc;
mod local_active;
mod login;
mod mcp;
mod mcp_shim;
mod output_guard;
mod pool;
mod profile;
mod prompt;
mod prompt_guard;
mod scope_check;
mod step_usage;
mod tool_gate;
mod turn;
mod usage_cli;

use std::sync::Arc;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};

use super::context::{Context, Shared};
pub(crate) use local_active::detect_active_accounts as detect_local_active_accounts;
pub use local_active::detect_active_emails as detect_local_active_emails;
pub use mcp::{run_mcp_stdio_bridge, INTERNAL_BRIDGE_ARG};
pub use mcp_shim::should_run_mcp_stdio_bridge;
pub(crate) use pool::AgyPool;
pub(crate) use scope_check::check_launch_warnings;
pub use tool_gate::{run_tool_gate, INTERNAL_TOOL_GATE_ARG};

pub const CAPABILITY: &str = "antigravity.acp.v1";

pub(crate) fn managed_binary_path() -> std::path::PathBuf {
    binary::managed_path()
}

pub(crate) fn auto_discovered_path() -> Option<String> {
    binary::discover(None)
        .ok()
        .map(|found| found.path.display().to_string())
}

pub(crate) fn close_logins_for_shared(shared: &Arc<Shared>) {
    login::close_for_shared(shared);
}

pub(crate) fn cancel_login_sync(flow: &str) {
    login::cancel_sync(flow);
}

pub(crate) fn contract() -> Value {
    json!({
        "capability": CAPABILITY,
        "provider": "antigravity",
        "methods": [
            "agy.acp.status",
            "agy.acp.install",
            "agy.acp.models",
            "agy.acp.usage",
            "agy.acp.refresh",
            "agy.acp.verify_import",
            "agy.acp.login.start",
            "agy.acp.login.callback",
            "agy.acp.login.cancel",
            "agy.acp.chat"
        ],
        "officialBinaryOnly": true,
        "perAccountIsolation": true,
        "builtinMcpToolBridge": true,
        "legacyCredentialsCompatible": true
    })
}

pub(super) async fn invoke(
    context: &mut Context,
    method: &str,
    params: &Value,
) -> Result<Value, proto::WireError> {
    context.permission(CAPABILITY)?;
    if context.shared.options.provider != "antigravity" {
        return Err(proto::WireError::with_code(
            "Antigravity ACP 能力不能跨提供商使用",
            "forbidden",
        ));
    }
    match method {
        "agy.acp.status" => {
            let custom = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
            Ok(binary::status(custom, &context.shared.cancel).await)
        }
        "agy.acp.install" => {
            let selected = crate::server::core::proxies::ResolvedProxy::from_json(&context.proxy)
                .map_err(|reason| {
                    proto::WireError::with_code(
                        format!("下载官方 Antigravity CLI 时代理配置不可用：{reason}"),
                        "local_precondition",
                    )
                })?;
            binary::install_managed(
                selected,
                context.system_proxy_when_unset,
                context.shared.cancel.clone(),
            )
            .await
        }
        "agy.acp.models" => cli::list_models(context, params).await,
        "agy.acp.usage" => usage_cli::query_usage(context, params).await,
        "agy.acp.refresh" => cli::refresh_token(context, params).await,
        "agy.acp.verify_import" => cli::verify_import(context, params).await,
        "agy.acp.login.start" => login::start(context, params).await,
        "agy.acp.login.callback" => login::callback(context, params).await,
        "agy.acp.login.cancel" => login::cancel(context, params).await,
        "agy.acp.chat" => turn::forward(context, params).await,
        _ => Err(proto::WireError::with_code(
            "未知的 Antigravity ACP 宿主调用",
            proto::WireError::NO_METHOD,
        )),
    }
}
