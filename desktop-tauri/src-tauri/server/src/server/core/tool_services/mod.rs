//! 工具服务（「工具服务」页）：网络搜索与视觉分析的配置存储与服务清单。
//!
//! ── 这是什么 ────────────────────────────────────────────────
//! 在「Agent 配置」（本机客户端接管）与「网络代理」之间新增的一层：对外提供
//! 两种可选能力，客户端可以按两种可管理协议接入 ——
//!   · Skill：打包成 Agent Skill，由面板一次性安装到本机各客户端的 skills 目录；
//!   · MCP：Streamable HTTP 远程服务，在客户端 MCP 配置里填地址即可。
//! 两种协议共享同一份上游配置，开关与执行超时按「服务 × 协议」各自独立。
//!
//! 网络搜索另有一个固定的 REST 接口（`/api/web-search/*`）：它是接口而不是
//! 可管理协议，不进服务清单、不单独开关，说明写在「文档」页，运行时见
//! `api::tool_runtime`。
//!
//! ── 配置存在哪 ──────────────────────────────────────────────
//! 整份配置存在网关配置的 `toolServices` 键下（kv 表一行），形状见
//! [`ToolConfig`]。为什么不单开表：这是低频读写的设置，跟着 `config` 走天然
//! 享受「整库备份 / 云同步 / 手改配置」三条既有通道，也不必为一张表加 schema
//! 版本。写入口只有 [`save`]，内部走 `config::update_raw_field` 的串行读改写。
//!
//! ── 密钥 ────────────────────────────────────────────────────
//! 四家搜索提供商的 API Key 与账号凭证同级：落盘前用 `crypto`（AES-256-GCM，
//! `enc1:` 信封）加密，读取路径只在真正发请求时解密。管理 API 只回
//! `configured` 与 `key_hint`，不回明文。
//!
//! ── 视觉分析的模型选择 ──────────────────────────────────────
//! 配置的是「提供商 + 上游模型 + 思考等级 + 内部调用 Key」。运行时用内部 Key
//! 打本进程网关的 `/v1/chat/completions`，协议转换、重试、故障转移与请求日志
//! 全部复用网关管线（与 OmniProxy 的视觉服务同一做法）。

pub mod custom_mcp;
pub mod custom_skill;
mod custom_skill_archive;
mod account_search;
mod bridge;
pub(crate) mod http_bridge;
mod image_bridge;
pub use image_bridge::ImageBridgeOptions;
pub const IMAGE_BRIDGE_SCRIPT: &str = image_bridge::SCRIPT;
mod install;
pub(crate) mod image_config;
pub(crate) mod image_jobs;
mod image_mcp;
mod mcp;
mod normalize;
mod providers;
mod provider_errors;
mod provider_keys;
mod provider_request;
mod search;
pub use provider_keys::{ProviderKeyConfig, ProviderKeyUpdate, MAX_PROVIDER_KEYS};
mod plugin_builder_skill;
mod skill_package;
mod vision;

pub use bridge::VISION_BRIDGE_SCRIPT;
pub use install::{
    install_builtin_mcp, install_custom_mcp_spec, install_mcp, install_skill, install_skill_files,
    installed_client_ids, mcp_targets, mcp_targets_for, skill_targets, skill_targets_for,
    uninstall_mcp, uninstall_mcp_by_name, uninstall_skill, uninstall_skill_by_package,
    InstallOutcome,
};
pub use mcp::{dispatch as mcp_dispatch, McpRequestContext, McpServerKind, McpSpec};
pub use account_search::test_provider;
pub use plugin_builder_skill::{
    build_plugin_builder_skill_files, skill_markdown as plugin_builder_skill_markdown,
    PLUGIN_BUILDER_DOCS_URL, PLUGIN_BUILDER_SERVICE_ID, PLUGIN_BUILDER_SKILL_FILES,
    PLUGIN_BUILDER_SKILL_NAME, PLUGIN_BUILDER_SKILL_VERSION,
};
pub use search::{batch_items, extract_limit, run_fetch, run_search, SearchError, SearchErrorCode};
pub use skill_package::{
    build_skill_files, is_skill_variant, recommended_skill_variant, skill_variants, SkillFile,
    SkillVariant, WEB_SEARCH_SKILL_NAME, WEB_SEARCH_SKILL_VERSION,
};
pub use vision::{
    clear_vision_config, is_reasoning_level, run_vision, save_vision_config, test_vision,
    vision_config, vision_key_options, VisionConfig, VISION_MAX_IMAGES, VISION_MAX_PROMPT_LENGTH,
    VISION_SERVICE_NAME, VISION_SERVICE_VERSION,
};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::config;
use crate::server::core::account_store::AccountStore;

/// 配置在网关配置里的键名（kv 表一行）
pub const KEY_TOOL_SERVICES: &str = "toolServices";

/// 固定服务 id（顺序即界面展示顺序）
pub const SERVICE_IDS: [&str; 4] = [
    WEB_SEARCH_SERVICE_ID,
    VISION_SERVICE_ID,
    IMAGE_GENERATION_SERVICE_ID,
    PLUGIN_BUILDER_SERVICE_ID,
];
pub const WEB_SEARCH_SERVICE_ID: &str = "web-search";
pub const VISION_SERVICE_ID: &str = "vision";
pub const IMAGE_GENERATION_SERVICE_ID: &str = "image-generation";
pub const IMAGE_GENERATION_VERSION: &str = "1.0.0";

/// 接入协议（顺序即界面展示顺序）。
///
/// API 不在这里：它是固定的对外工具接口（`/api/web-search/*`），不参与
/// 「工具服务」页的协议开关，只在「文档」页说明；运行时仍由
/// [`endpoint`] 与 `tool_runtime` 提供。
pub const PROTOCOLS: [&str; 2] = ["skill", "mcp"];

/// 密钥型来源同时支持搜索与抓取；账号型来源由内置清单加已加载插件的 `web-search.capabilities` 动态发现。
pub const API_KEY_PROVIDERS: [&str; 4] = ["tavily", "querit", "firecrawl", "ollama"];
pub const BUILTIN_ACCOUNT_PROVIDERS: [&str; 3] = ["workbuddy", "workbuddy-intl", "kiro"];

pub fn discovered_account_providers() -> Vec<String> {
    let mut providers: Vec<String> = BUILTIN_ACCOUNT_PROVIDERS
        .iter()
        .map(|item| item.to_string())
        .collect();
    for id in crate::server::core::plugin_host::installed_ids() {
        if API_KEY_PROVIDERS.contains(&id.as_str()) || providers.iter().any(|item| item == &id) {
            continue;
        }
        let supported = crate::server::core::plugin_host::lookup(&id)
            .is_some_and(|adapter| adapter.web_search_capability().is_some());
        if supported {
            providers.push(id);
        }
    }
    providers
}

/// 服务固定元数据（文案由前端按 id 映射，后端只回数据）
pub const WEB_SEARCH_PACKAGE: &str = WEB_SEARCH_SKILL_NAME;
pub const VISION_PACKAGE: &str = VISION_SERVICE_NAME;
pub const WEB_SEARCH_VERSION: &str = WEB_SEARCH_SKILL_VERSION;
pub const VISION_VERSION: &str = VISION_SERVICE_VERSION;

pub const CAPABILITY_COUNTS: [(&str, u32); 3] = [
    (WEB_SEARCH_SERVICE_ID, 2),
    (VISION_SERVICE_ID, 1),
    (PLUGIN_BUILDER_SERVICE_ID, 3),
];

/// 工具执行超时（秒）：同一服务各协议共用；服务端强制上限，装 MCP 时写进客户端
pub const TIMEOUT_MIN_SECONDS: u64 = 5;
pub const TIMEOUT_MAX_SECONDS: u64 = 600;
pub const DEFAULT_TIMEOUTS: [(&str, u64); 3] = [
    (WEB_SEARCH_SERVICE_ID, 30), (VISION_SERVICE_ID, 60), (IMAGE_GENERATION_SERVICE_ID, 300),
];

/// 端点路径（写死：改动会影响已接入的客户端）。
///
/// `"api"` 不进 [`PROTOCOLS`]，但这里保留映射：REST 工具接口是固定入口，
/// 由 `tool_runtime` 直接使用，不是可管理的「服务 × 协议」。
pub fn endpoint(service: &str, protocol: &str) -> &'static str {
    match (service, protocol) {
        (WEB_SEARCH_SERVICE_ID, "skill") => "/skill/web-search",
        (WEB_SEARCH_SERVICE_ID, "mcp") => "/mcp/web-search",
        (WEB_SEARCH_SERVICE_ID, "api") => "/api/web-search",
        (VISION_SERVICE_ID, "mcp") => "/mcp/vision",
        (IMAGE_GENERATION_SERVICE_ID, "mcp") => "/mcp/image-generation",
        _ => "",
    }
}

pub fn is_service(value: &str) -> bool {
    SERVICE_IDS.contains(&value)
        || custom_mcp::find(value).is_some()
        || custom_skill::find(value).is_some()
}

pub fn is_builtin_service(value: &str) -> bool {
    SERVICE_IDS.contains(&value)
}

pub fn is_protocol(value: &str) -> bool {
    PROTOCOLS.contains(&value)
}

pub fn is_standalone_skill(service: &str) -> bool {
    service == PLUGIN_BUILDER_SERVICE_ID || custom_skill::find(service).is_some()
}

pub fn is_custom_mcp(service: &str) -> bool {
    custom_mcp::find(service).is_some()
}

pub fn supports_protocol(service: &str, protocol: &str) -> bool {
    if custom_mcp::find(service).is_some() {
        return protocol == "mcp";
    }
    if custom_skill::find(service).is_some() {
        return protocol == "skill";
    }
    if is_standalone_skill(service) {
        return protocol == "skill";
    }
    !endpoint(service, protocol).is_empty()
}

/// 该服务支持的协议（保持 PROTOCOLS 顺序）
pub fn service_protocols(service: &str) -> Vec<&'static str> {
    PROTOCOLS
        .iter()
        .copied()
        .filter(|protocol| supports_protocol(service, protocol))
        .collect()
}

pub fn capability_count(service: &str) -> u32 {
    if service == IMAGE_GENERATION_SERVICE_ID {
        return if image_config::load().is_some_and(|config| config.editing.is_some()) { 3 } else { 2 };
    }
    CAPABILITY_COUNTS
        .iter()
        .find(|(id, _)| *id == service)
        .map(|(_, count)| *count)
        .unwrap_or(0)
}

pub fn package_name(service: &str) -> &'static str {
    match service {
        WEB_SEARCH_SERVICE_ID => WEB_SEARCH_PACKAGE,
        VISION_SERVICE_ID => VISION_PACKAGE,
        IMAGE_GENERATION_SERVICE_ID => "agent2api-image-generation",
        PLUGIN_BUILDER_SERVICE_ID => PLUGIN_BUILDER_SKILL_NAME,
        _ => "",
    }
}

pub fn package_name_owned(service: &str) -> String {
    let builtin = package_name(service);
    if !builtin.is_empty() {
        return builtin.to_string();
    }
    if let Some(mcp) = custom_mcp::find(service) {
        return mcp.server_name;
    }
    if let Some(skill) = custom_skill::find(service) {
        return skill.slug;
    }
    String::new()
}

pub fn version(service: &str) -> &'static str {
    match service {
        WEB_SEARCH_SERVICE_ID => WEB_SEARCH_VERSION,
        VISION_SERVICE_ID => VISION_VERSION,
        IMAGE_GENERATION_SERVICE_ID => IMAGE_GENERATION_VERSION,
        PLUGIN_BUILDER_SERVICE_ID => PLUGIN_BUILDER_SKILL_VERSION,
        _ => "",
    }
}

pub fn version_owned(service: &str) -> String {
    let builtin = version(service);
    if !builtin.is_empty() {
        return builtin.to_string();
    }
    if let Some(skill) = custom_skill::find(service) {
        return skill.version;
    }
    String::new()
}

/* ─── 配置形状 ─────────────────────────────────────────────── */

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderConfig {
    /// 旧版单密钥字段，读取后迁移到有序列表。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub encrypted_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key_hint: String,
    pub keys: Vec<ProviderKeyConfig>,
    /// 账号型来源只保存账号引用，凭证仍由账号库与插件管理。
    pub account_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_results: Option<usize>,
    pub enabled: bool,
    pub updated_at: i64,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            encrypted_key: String::new(),
            key_hint: String::new(),
            keys: Vec::new(),
            account_id: String::new(),
            max_results: None,
            enabled: false,
            updated_at: 0,
        }
    }
}

fn default_max_global_sources() -> usize {
    normalize::DEFAULT_MAX_GLOBAL_SOURCES
}

fn default_long_query_policy() -> String {
    "truncate".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Selection {
    pub search: Vec<String>,
    pub fetch: String,
}

impl Default for Selection {
    fn default() -> Self {
        Self { search: API_KEY_PROVIDERS.iter().map(|item| item.to_string()).collect(), fetch: "tavily".into() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolConfig {
    /// service → protocol → 开关
    pub enabled: BTreeMap<String, BTreeMap<String, bool>>,
    /// service → 超时秒数
    pub timeouts: BTreeMap<String, u64>,
    /// provider → 密钥与启用状态
    pub providers: BTreeMap<String, ProviderConfig>,
    pub selection: Selection,
    #[serde(default = "default_max_global_sources")]
    pub max_global_sources: usize,
    #[serde(default = "default_long_query_policy")]
    pub long_query_policy: String,
    pub vision: Option<VisionConfig>,
    #[serde(default, deserialize_with = "image_config::deserialize_stored")]
    pub image_generation: Option<image_config::ImageConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_mcps: Vec<custom_mcp::CustomMcpServer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_skills: Vec<custom_skill::CustomSkillRecord>,
}

impl Default for ToolConfig {
    fn default() -> Self {
        Self {
            enabled: BTreeMap::new(),
            timeouts: BTreeMap::new(),
            providers: BTreeMap::new(),
            selection: Selection::default(),
            max_global_sources: default_max_global_sources(),
            long_query_policy: default_long_query_policy(),
            vision: None,
            image_generation: None,
            custom_mcps: Vec::new(),
            custom_skills: Vec::new(),
        }
    }
}

impl ToolConfig {
    /// 补齐缺省项（旧版本写入的配置 / 手工改过的 JSON 都走这一层）
    fn normalized(mut self) -> Self {
        for service in SERVICE_IDS {
            let entry = self.enabled.entry(service.to_string()).or_default();
            for protocol in service_protocols(service) {
                entry.entry(protocol.to_string()).or_insert(service != IMAGE_GENERATION_SERVICE_ID);
            }
            let fallback = DEFAULT_TIMEOUTS
                .iter()
                .find(|(id, _)| *id == service)
                .map(|(_, value)| *value)
                .unwrap_or(30);
            self.timeouts.entry(service.to_string()).or_insert(fallback);
        }
        for provider in API_KEY_PROVIDERS {
            let entry = self.providers.entry(provider.to_string()).or_default();
            provider_keys::normalize(entry);
            if let (Some(limit), Some(meta)) = (entry.max_results, providers::api_provider_meta(provider)) {
                entry.max_results = Some(limit.clamp(1, meta.max_results_limit));
            }
        }
        for provider in discovered_account_providers() {
            self.providers.entry(provider).or_default();
        }
        self.selection.search.retain(|item| !item.trim().is_empty());
        if self.selection.search.is_empty() {
            self.selection.search = Selection::default().search;
        }
        if self.selection.fetch.trim().is_empty() {
            self.selection.fetch = "tavily".into();
        }
        self.max_global_sources = if self.max_global_sources == 0 {
            normalize::DEFAULT_MAX_GLOBAL_SOURCES
        } else {
            self.max_global_sources
                .clamp(normalize::MIN_GLOBAL_SOURCES, normalize::MAX_GLOBAL_SOURCES_LIMIT)
        };
        if !matches!(self.long_query_policy.as_str(), "truncate" | "skip" | "error") {
            self.long_query_policy = default_long_query_policy();
        }
        custom_mcp::normalize_list(&mut self.custom_mcps);
        custom_skill::normalize_list(&mut self.custom_skills);
        self
    }
}

pub fn load() -> ToolConfig {
    config::current()
        .raw()
        .get(KEY_TOOL_SERVICES)
        .map(parse_stored)
        .unwrap_or_default()
        .normalized()
}

fn parse_stored(value: &serde_json::Value) -> ToolConfig {
    if value.is_null() {
        return ToolConfig::default();
    }
    serde_json::from_value::<ToolConfig>(value.clone()).unwrap_or_default().normalized()
}

/// 在配置锁内做一次读改写：两个页面同时保存时不会互相覆盖（后写者基于前写者的结果）
fn update(mutate: impl FnOnce(&mut ToolConfig)) -> Result<ToolConfig, String> {
    try_update(|config_value| { mutate(config_value); Ok(()) })
}

fn try_update(mutate: impl FnOnce(&mut ToolConfig) -> Result<(), String>) -> Result<ToolConfig, String> {
    let mut next: Option<ToolConfig> = None;
    let mut failure = None;
    let saved = crate::server::config::update_raw_field_with(KEY_TOOL_SERVICES, |value| {
        let mut current = parse_stored(value);
        if let Err(error) = mutate(&mut current) {
            failure = Some(error);
            return;
        }
        let current = current.normalized();
        if let Ok(serialized) = serde_json::to_value(&current) {
            *value = serialized;
            next = Some(current);
        }
    });
    if let Some(error) = failure { return Err(error); }
    match (saved, next) {
        (true, Some(config_value)) => Ok(config_value),
        _ => Err("工具服务配置写入失败".into()),
    }
}

/* ─── 开关与超时 ───────────────────────────────────────────── */

pub fn is_enabled(service: &str, protocol: &str) -> bool {
    if let Some(mcp) = custom_mcp::find(service) {
        return protocol == "mcp" && mcp.enabled;
    }
    if let Some(skill) = custom_skill::find(service) {
        return protocol == "skill" && skill.enabled;
    }
    if !supports_protocol(service, protocol) {
        return false;
    }
    // API 是固定的对外工具接口，不再是「工具服务」页里可开关的协议；
    // 保留 endpoint 与运行时路由，旧配置里的 api 开关一律不再生效。
    if protocol == "api" {
        return true;
    }
    load()
        .enabled
        .get(service)
        .and_then(|entry| entry.get(protocol))
        .copied()
        .unwrap_or(service != IMAGE_GENERATION_SERVICE_ID)
}

pub fn set_enabled(service: &str, protocol: &str, enabled: bool) -> Result<Value, String> {
    if custom_mcp::is_custom_mcp_id(service) {
        if protocol != "mcp" {
            return Err(format!("自定义 MCP {service} 不支持 {protocol} 协议"));
        }
        return custom_mcp::set_enabled(service, enabled);
    }
    if custom_skill::is_custom_skill_id(service) {
        if protocol != "skill" {
            return Err(format!("自定义 Skill {service} 不支持 {protocol} 协议"));
        }
        return custom_skill::set_enabled(service, enabled);
    }
    if !supports_protocol(service, protocol) {
        return Err(format!("服务 {service} 不支持 {protocol} 协议"));
    }
    update(|config_value| {
        config_value
            .enabled
            .entry(service.to_string())
            .or_default()
            .insert(protocol.to_string(), enabled);
    })?;
    Ok(service_info(service, protocol))
}

pub fn timeout_seconds(service: &str) -> u64 {
    if let Some(mcp) = custom_mcp::find(service) {
        return mcp.timeout_seconds;
    }
    if is_standalone_skill(service) {
        return 0;
    }
    let value = load().timeouts.get(service).copied().unwrap_or(30);
    value.clamp(TIMEOUT_MIN_SECONDS, TIMEOUT_MAX_SECONDS)
}

pub fn set_timeout(service: &str, seconds: u64) -> Result<Value, String> {
    if custom_mcp::is_custom_mcp_id(service) {
        return custom_mcp::set_timeout(service, seconds);
    }
    if !is_service(service) {
        return Err("未知的工具服务".into());
    }
    if is_standalone_skill(service) {
        return Err("本地 Skill 包不需要配置执行超时".into());
    }
    if !(TIMEOUT_MIN_SECONDS..=TIMEOUT_MAX_SECONDS).contains(&seconds) {
        return Err(format!(
            "超时必须是 {TIMEOUT_MIN_SECONDS}~{TIMEOUT_MAX_SECONDS} 秒之间的整数"
        ));
    }
    update(|config_value| {
        config_value.timeouts.insert(service.to_string(), seconds);
    })?;
    Ok(service_info(service, service_protocols(service)[0]))
}

/* ─── 服务清单 ─────────────────────────────────────────────── */

pub fn service_info(service: &str, protocol: &str) -> Value {
    if let Some(mcp) = custom_mcp::find(service) {
        return custom_mcp::service_info(&mcp);
    }
    if let Some(skill) = custom_skill::find(service) {
        return custom_skill::service_info(&skill);
    }
    let standalone = is_standalone_skill(service);
    let mut info = json!({
        "id": service,
        "protocol": protocol,
        "key": format!("{service}:{protocol}"),
        "enabled": is_enabled(service, protocol),
        "capability_count": capability_count(service),
        "endpoint": endpoint(service, protocol),
        "package_name": package_name(service),
        "version": version(service),
        "timeout_seconds": timeout_seconds(service),
        "standalone": standalone,
        "requires_api_key": !standalone,
    });
    if service == WEB_SEARCH_SERVICE_ID && protocol == "skill" {
        info["recommended_variant"] = json!(recommended_skill_variant());
        info["variants"] = serde_json::to_value(skill_variants()).unwrap_or(Value::Null);
    } else if service == PLUGIN_BUILDER_SERVICE_ID && protocol == "skill" {
        info["docs_url"] = json!(PLUGIN_BUILDER_DOCS_URL);
        info["files"] = json!(PLUGIN_BUILDER_SKILL_FILES);
    }
    info
}

pub fn list_services(protocol: Option<&str>) -> Vec<Value> {
    let mut rows = Vec::new();
    for service in SERVICE_IDS {
        for supported in service_protocols(service) {
            if protocol.is_none() || protocol == Some(supported) {
                rows.push(service_info(service, supported));
            }
        }
    }
    let config_value = load();
    if protocol.is_none() || protocol == Some("skill") {
        for skill in &config_value.custom_skills {
            rows.push(custom_skill::service_info(skill));
        }
    }
    if protocol.is_none() || protocol == Some("mcp") {
        for mcp in &config_value.custom_mcps {
            rows.push(custom_mcp::service_info(mcp));
        }
    }
    rows
}

/* ─── 搜索与抓取提供商 ─────────────────────────────────────── */

/// 所有已知的工具服务上游提供商（含 API Key 型与任意支持搜索或抓取的账号型插件）
pub fn is_known_provider(value: &str) -> bool {
    API_KEY_PROVIDERS.contains(&value) || is_account_provider(value)
}

pub fn is_search_provider(value: &str) -> bool {
    API_KEY_PROVIDERS.contains(&value) || is_account_search_provider(value)
}

pub fn is_account_provider(value: &str) -> bool {
    !API_KEY_PROVIDERS.contains(&value)
        && (BUILTIN_ACCOUNT_PROVIDERS.contains(&value)
            || crate::server::core::plugin_host::lookup(value)
                .is_some_and(|adapter| adapter.web_search_capability().is_some()))
}

pub fn is_account_search_provider(value: &str) -> bool {
    !API_KEY_PROVIDERS.contains(&value)
        && match crate::server::core::plugin_host::lookup(value)
            .and_then(|adapter| adapter.web_search_capability())
        {
            Some(cap) => cap.supports_search,
            None => BUILTIN_ACCOUNT_PROVIDERS.contains(&value),
        }
}

pub fn is_account_fetch_provider(value: &str) -> bool {
    !API_KEY_PROVIDERS.contains(&value)
        && crate::server::core::plugin_host::lookup(value)
            .and_then(|adapter| adapter.web_search_capability())
            .is_some_and(|cap| cap.supports_fetch)
}

pub fn is_fetch_provider(value: &str) -> bool {
    API_KEY_PROVIDERS.contains(&value) || is_account_fetch_provider(value)
}

pub fn provider_display_name(provider: &str) -> String {
    let builtin = providers::display_name(provider);
    if !builtin.is_empty() {
        return builtin.to_string();
    }
    match provider {
        "workbuddy" => "WorkBuddy 国内版".to_string(),
        "workbuddy-intl" => "WorkBuddy 国际版".to_string(),
        "kiro" => "Kiro".to_string(),
        _ => crate::server::core::providers::label_of(provider),
    }
}

pub fn key_hint(value: &str) -> String {
    if value.chars().count() <= 12 {
        return format!("{}••••", value.chars().take(4).collect::<String>());
    }
    let head: String = value.chars().take(7).collect();
    let tail: String = value.chars().skip(value.chars().count().saturating_sub(4)).collect();
    format!("{head}••••{tail}")
}

pub async fn list_providers(store: &AccountStore) -> Value {
    let config_value = load();
    let mut rows: Vec<Value> = API_KEY_PROVIDERS.iter().map(|provider| {
        let entry = config_value.providers.get(*provider).cloned().unwrap_or_default();
        provider_keys::provider_row(provider, &entry)
    }).collect();
    let account_providers = discovered_account_providers();
    let account_rows = futures::future::join_all(account_providers.iter().map(|provider| {
        let entry = config_value.providers.get(provider.as_str()).cloned().unwrap_or_default();
        account_search::provider_row(store, provider.clone(), entry)
    })).await;
    rows.extend(account_rows);
    Value::Array(rows)
}

pub fn provider_selection() -> Value {
    let config_value = load();
    json!({
        "search_providers": config_value.selection.search,
        "fetch_provider": config_value.selection.fetch,
        "max_global_sources": config_value.max_global_sources,
        "long_query_policy": config_value.long_query_policy,
    })
}

fn validate_provider_max_results(provider: &str, max_results: Option<Option<usize>>) -> Result<Option<Option<usize>>, String> {
    let Some(next) = max_results else {
        return Ok(None);
    };
    let Some(value) = next else {
        return Ok(Some(None));
    };
    if let Some(meta) = providers::api_provider_meta(provider) {
        if !(1..=meta.max_results_limit).contains(&value) {
            return Err(format!("{} 单次最多返回条数需在 1～{} 之间", provider_display_name(provider), meta.max_results_limit));
        }
        return Ok(Some(Some(value)));
    }
    if let Some(cap) = crate::server::core::plugin_host::lookup(provider).and_then(|adapter| adapter.web_search_capability()) {
        if !cap.supports_max_results {
            return Err(format!("{} 不支持自定义返回条数", provider_display_name(provider)));
        }
        let upper = cap.max_results_limit.unwrap_or(10);
        if !(1..=upper).contains(&value) {
            return Err(format!("{} 单次最多返回条数需在 1～{} 之间", provider_display_name(provider), upper));
        }
        return Ok(Some(Some(value)));
    }
    if !(1..=normalize::MAX_QUERY_RESULT_LIMIT).contains(&value) {
        return Err(format!("单次最多返回条数需在 1～{} 之间", normalize::MAX_QUERY_RESULT_LIMIT));
    }
    Ok(Some(Some(value)))
}

pub fn update_provider(
    store: &AccountStore,
    provider: &str,
    api_key: Option<&str>,
    enabled: Option<bool>,
    account_id: Option<&str>,
    keys: Option<Vec<ProviderKeyUpdate>>,
    max_results: Option<Option<usize>>,
) -> Result<Value, String> {
    if !is_known_provider(provider) {
        return Err("未知的搜索提供商".into());
    }
    let validated_max_results = validate_provider_max_results(provider, max_results)?;
    if is_account_provider(provider) {
        if keys.is_some() || api_key.is_some_and(|key| !key.trim().is_empty()) {
            return Err("该搜索来源使用已有账号，不接受 API Key".into());
        }
        let account_id = account_id.map(str::trim);
        if let Some(id) = account_id.filter(|id| !id.is_empty()) {
            account_search::validate_account(store, provider, id).map_err(|error| error.message)?;
        }
        let config_value = update(|config_value| {
            let entry = config_value.providers.entry(provider.to_string()).or_default();
            if let Some(id) = account_id { entry.account_id = id.to_string(); }
            if let Some(limit) = validated_max_results { entry.max_results = limit; }
            if let Some(enabled) = enabled { entry.enabled = enabled; }
            entry.updated_at = crate::server::logging::now_ms();
        })?;
        let entry = config_value.providers.get(provider).cloned().unwrap_or_default();
        return Ok(json!({ "success": true, "provider": provider, "account_id": entry.account_id, "max_results": entry.max_results }));
    }
    if account_id.is_some() {
        return Err("该搜索来源使用 API Key，不接受账号绑定".into());
    }
    if keys.is_some() && api_key.is_some() {
        return Err("不能同时提交单密钥和密钥列表".into());
    }
    let prepared = keys.as_deref().map(provider_keys::prepare_updates).transpose()?;
    let replacement = api_key.map(str::trim).filter(|value| !value.is_empty())
        .map(provider_keys::prepare_legacy_key).transpose()?;
    let config_value = try_update(|config_value| {
        let entry = config_value.providers.entry(provider.to_string()).or_default();
        if let Some(items) = prepared { provider_keys::apply_updates(entry, items)?; }
        if let Some(key) = replacement { provider_keys::replace_legacy_key(entry, key); }
        if let Some(limit) = validated_max_results { entry.max_results = limit; }
        if let Some(enabled) = enabled { entry.enabled = enabled; }
        Ok(())
    })?;
    let entry = config_value.providers.get(provider).cloned().unwrap_or_default();
    let mut result = provider_keys::provider_row(provider, &entry);
    result["success"] = json!(true);
    Ok(result)
}

pub fn clear_provider_key(provider: &str) -> bool {
    if !API_KEY_PROVIDERS.contains(&provider) {
        return false;
    }
    update(|config_value| {
        let entry = config_value.providers.entry(provider.to_string()).or_default();
        entry.keys.clear();
        entry.encrypted_key.clear();
        entry.key_hint.clear();
        entry.updated_at = crate::server::logging::now_ms();
    })
    .is_ok()
}

pub fn configured_provider(provider: &str) -> bool {
    load().providers.get(provider).is_some_and(|entry| entry.enabled && provider_keys::has_keys(entry))
}

/// 已启用且已配置密钥的提供商
pub fn ready_providers() -> Vec<&'static str> {
    let config_value = load();
    API_KEY_PROVIDERS
        .iter()
        .copied()
        .filter(|provider| {
            config_value.providers.get(*provider)
                .is_some_and(|entry| entry.enabled && provider_keys::has_keys(entry) && provider_keys::usable(entry, "search"))
        })
        .collect()
}

/// 已选择但未启用或未配置密钥的提供商（展示名，供运行时返回可读配置错误）
pub fn missing_selected_providers() -> Vec<String> {
    let selected = load().selection.search;
    let ready = ready_providers();
    selected
        .iter()
        .filter(|provider| !ready.contains(&provider.as_str()))
        .map(|provider| provider_display_name(provider))
        .filter(|name| !name.is_empty())
        .collect()
}

pub fn update_selection(
    search: Option<Vec<String>>,
    fetch: Option<String>,
    max_global_sources: Option<usize>,
    long_query_policy: Option<String>,
) -> Result<Value, String> {
    let mut next_search = None;
    if let Some(items) = search {
        if items.is_empty() {
            return Err("批量网页搜索至少选择一个提供商".into());
        }
        if items.iter().any(|item| !is_search_provider(item)) {
            return Err("搜索提供商包含未知项".into());
        }
        let mut seen = Vec::new();
        for item in items {
            if !seen.contains(&item) {
                seen.push(item);
            }
        }
        next_search = Some(seen);
    }
    if let Some(provider) = fetch.as_deref() {
        if !is_fetch_provider(provider) {
            return Err("该提供商不支持网页抓取".into());
        }
    }
    if let Some(max_sources) = max_global_sources {
        if !(normalize::MIN_GLOBAL_SOURCES..=normalize::MAX_GLOBAL_SOURCES_LIMIT).contains(&max_sources) {
            return Err(format!(
                "单次汇总总条数上限需在 {}～{} 之间",
                normalize::MIN_GLOBAL_SOURCES,
                normalize::MAX_GLOBAL_SOURCES_LIMIT
            ));
        }
    }
    if let Some(policy) = long_query_policy.as_deref() {
        if !matches!(policy, "truncate" | "skip" | "error") {
            return Err("搜索词超长处理方式无效".into());
        }
    }
    update(|config_value| {
        if let Some(items) = next_search {
            config_value.selection.search = items;
        }
        if let Some(provider) = fetch {
            config_value.selection.fetch = provider;
        }
        if let Some(max_sources) = max_global_sources {
            config_value.max_global_sources = max_sources;
        }
        if let Some(policy) = long_query_policy {
            config_value.long_query_policy = policy;
        }
    })?;
    Ok(provider_selection())
}
