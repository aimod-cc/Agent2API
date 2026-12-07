//! 账号预热（手动 + 定时）：
//! - 手动入口：账号页单行 ⋯ / 分组 ⋯ / 批量操作
//! - 定时调度与执行记录：融入「自动维护」页，共用 maintenance_runs / maintenance_items 表

pub mod config;
pub mod runner;
pub mod targets;

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::maintenance::types::Detail;
use crate::server::core::upstream::UpstreamService;

pub const TASK_ID: &str = "accountWarmup";

pub use config::{
    load_config, save_config, set_enabled, WarmupConfig, WarmupScheduleMode, WarmupWindowTarget,
};
pub use runner::{is_running, launch_manual, launch_retry, launch_scheduled_or_full, spawn, ManualWarmupRequest};
pub use targets::list_provider_options;

pub fn task_card() -> Value {
    config::task_card_json(runner::is_running())
}

pub fn config_payload(store: &AccountStore) -> Value {
    json!({
        "config": config::load_config(),
        "providers": targets::list_provider_options(store),
    })
}

pub fn run_full_task(
    store: AccountStore,
    upstream: UpstreamService,
    manual: bool,
) -> Result<Detail, String> {
    runner::launch_scheduled_or_full(store, upstream, manual)
}
