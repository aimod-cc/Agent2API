//! 网关自身配置的读写与运行时快照。
//!
//! 与 Node 版 `loadConfig` / `saveConfig` / `applyConfig` 对齐（server.mjs 242-264 行）。
//!
//! ── 持久化：统一库的 `kv` 表（本切片从 config.json 迁过来）────────
//! 改造前是一整份 `{config_dir}/config.json`；现在它的每个**顶层键就是 `kv`
//! 表的一行**（键名与配置文件里的一字不差），值是该键那段 JSON 文本。
//! 读是一次全取（跳过 `RESERVED_KV_KEYS` 里的固定键），写是一个事务里的
//! 「逐键 UPSERT + 删掉新配置里已没有的键」。旧文件由
//! `db::migrate::import_config` 一次性搬入。
//!
//! ── 「全量保留未知字段」这条不变量在库形态下怎么实现 ──────────
//! 改造前：整个 JSON 对象是**松散**的，模块刻意不做 struct 映射，底稿一律是
//! `serde_json::Map`；谁写盘都只能改自己那几项，写回时整份照写，**未知字段因此
//! 从结构上不可能丢**。
//! 进库后这条不变量**换了一种实现方式，但强度不变**：
//!   - 读侧取**所有**非保留键（不做白名单过滤）→ `raw` 里自然带着未知键；
//!   - 写侧按 `raw` 逐键 UPSERT → 未知键**原样写回**；
//!   - 唯一会删除的键是「不在 `raw` 里的那些」，而 `raw` 是读出来的底稿 ——
//!     所以「不认识的键」永远不会被删。
//! 也就是说：**未知字段的保留不再依赖「整份照写」这个动作，而依赖「读全量 +
//! 只删已知的缺失项」**。这条推理链是库形态下唯一保证，改动 `read_conn`
//! 的过滤条件或 `stale_keys` 的判据都会破坏它 —— 两处都有注释指向这里。
//! 一个具体的后果：`providerRoute` 这种**已下线但仍留在配置里**的历史键，
//! 依然会被读出来、写回去，不会因为代码里没人再用它就消失。
//!
//! ── 与固定 kv 键的关系（一条硬约束）─────────────────────────
//! 配置的顶层键**绝不能与 `db::schema::RESERVED_KV_KEYS` 相撞**：撞名的后果是
//! 配置写入把别人的状态当成「配置里已删掉的键」删掉。当前键集合逐项核对过
//! （结论与核对方法见 `db::schema` 模块头）。
//!
//! ── 运行期可变 ──────────────────────────────────────────────
//! Node 版改了配置直接改 `opts` 对象，请求热路径不再读盘；Rust 里用
//! `RwLock<Option<RuntimeConfig>>` 持有同一份「当前生效值」，于是
//! POST /api/config 改完 API Key 后鉴权中间件立即生效（不重启、不读库）。
//!
//! 优先级：配置里的值 > 环境变量 > 内置默认值。
//! 注意 `WORKBUDDY_PROXY_API_KEY` 是「启动时注入」语义 —— 它会写进内存快照，
//! 但 POST /api/config 传 null 可以把它清掉（对应 Node 版 `opts.apiKey = null`）。
//!
//! ── 启动期时序（本模块最容易读错的一处）─────────────────────
//! `init` 在 `bootstrap` 里**早于迁移**被调用，而且必须早：`db::migrate` 的
//! `import_logs` / `import_requests` / `import_debug` 要读 `storage_dirs()` 与
//! `retention_settings()`。但配置在库里、库要 `Db::open` 之后才存在 ——
//! `read_raw` 用「库优先、必要时回落旧文件」化解这个循环，完整论证见那里的注释。
//!
//! ── 文件布局 ────────────────────────────────────────────────
//! ```text
//! server/config/
//!   mod.rs    读写入口与内存快照（本文件）
//!   types.rs  键名常量、各设置类型、默认值与取值范围（对外契约）
//!   parse.rs  从 raw 底稿取值：类型判定、越界回落、环境变量兜底
//!   sql.rs    `kv` 表的行级读写（本模块唯一出现 SQL 的地方）
//! ```
//!
//! 配置目录本身（`~/.agent2api`）的事实来源在 `crate::paths::config_dir`，
//! 本模块只做转发；从 1.x 升级上来的一次性目录迁移在 `config_migration`，
//! 这里只保留旧目录名常量与旧目录路径访问器（`LEGACY_DIR_NAME` 仍是全仓
//! 唯一的字面量）。

mod accessors;
mod account_sort;
mod provider_groups;
mod tags;
mod assistant_config;
pub(crate) mod captcha;
pub(crate) mod compact_routes;
pub(crate) mod safeguards;
pub(crate) mod error_policy;
mod error_policy_types;
mod load;
pub(crate) mod parallel_policy;
pub(crate) mod runtime_capacity;
pub(crate) mod title_routes;
pub(crate) mod client_identification;
pub(crate) mod prompt_rules;
pub(crate) mod vision_compat;
pub(crate) mod web_tools;
pub(crate) mod model_key_source;
mod mutations;
pub(crate) mod plugin_task_grants;
pub(crate) use mutations::{try_update_raw_field, try_update_raw_fields};
pub(crate) mod parse;
mod privacy_config;
pub(crate) mod routing_groups;
mod routing_profiles;
pub(crate) mod routing_workspace;
mod runtime;
mod sanitize_config;
mod settings_ops;
pub(crate) mod sql;
mod store;
mod types;
mod update_policy;
pub(crate) mod usage_schedule;

#[cfg(test)]
mod tests;

pub use accessors::*;
pub use account_sort::{
    account_sort_settings, save_account_sort, validate_account_sort, AccountSortRule, AccountSortSettings,
    AddedSortDirection, BalanceSortDirection, CreditSortDirection,
};
pub use provider_groups::{
    normalize_and_validate as normalize_provider_groups, provider_groups_settings, save_provider_groups,
    ProviderCustomGroup, ProviderGroupsSettings,
};
pub use tags::{
    model_key as tag_model_key, normalize_and_validate as normalize_tags, save_tags,
    tag_ids_for, tags_settings, TagDefinition, TagsSettings, KEY_TAGS, MAX_TAGS_PER_TARGET,
};
pub use assistant_config::*;
pub use load::{
    config_dir, config_file, legacy_provider_route, read_prompt_file,
};
pub(crate) use load::legacy_config_dir;
use load::{merge_legacy, prompt_from, resolve_choice};
use settings_ops::captcha_switch_from;
pub use privacy_config::{save_privacy_settings, PrivacySaveError, KEY_PRIVACY_REDACTION};
pub use runtime::RuntimeConfig;
pub use sanitize_config::{
    default_sanitize_providers, remove_plugin_sanitize_overrides, set_sanitize_settings,
    PluginSanitizeOverride, SanitizePatch, SanitizeSettings, KEY_SANITIZE_PLUGIN_OVERRIDES,
    KEY_SANITIZE_PROVIDERS, KEY_SANITIZE_RULES, MAX_SANITIZE_PROVIDERS,
};
pub use routing_groups::{MemberAccountScope, RoutingGroup, RoutingMember};
pub use routing_profiles::{
    normalize_model as normalize_routing_model, routing_profiles, routing_snapshot, save_routing_profile,
    settings_for_model as routing_settings_for_model,
    validate_shape as validate_routing_profile, RoutingProfile, RoutingProfiles, RoutingProviderScope,
    KEY_ROUTING_PROFILES,
};
pub use settings_ops::*;
pub use store::{
    codex_default_service_tier, current, init, new_accounts_disabled_by_default, reload,
    remember_request_model, replace_api_keys, save_raw, set_api_key,
    set_codex_default_service_tier, set_locale, set_new_accounts_disabled_by_default,
    storage_dirs, update_raw_field, with_raw, StorageDirs,
};
pub(crate) use store::{
    custom_providers_snapshot, model_rules_snapshot, shared_db, try_reload_from_db,
    update_raw_field_with, update_raw_fields,
};
use store::{db, synced_fingerprint, update, update_single_key, write_snapshot_or_recover, CONFIG, CONFIG_UPDATE_LOCK};
pub use types::*;
pub use update_policy::{
    set_update_channels, update_beta, update_channels, UpdateChannels, UpdateChannelsPatch,
    KEY_UPDATE_STABLE,
};
pub use usage_schedule::{
    set_usage_schedule, usage_schedule_settings, DisabledAccountScheduleMode, UsageSchedulePatch,
    UsageScheduleSettings, KEY_USAGE_SCHEDULE,
};
pub(crate) use update_policy::{sync_installed_update_channel, KEY_INSTALLED_UPDATE_VERSION};
