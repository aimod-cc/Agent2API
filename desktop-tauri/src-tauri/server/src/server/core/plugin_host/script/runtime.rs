use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};

use super::storage::{Package, Registry};
use crate::server::core::account_store::AccountStore;
use crate::server::core::plugin_host::{self, packages::provenance, Host, HostOptions, RpcAdapter, StoreCallbacks};

fn owners() -> &'static Mutex<HashMap<String, String>> {
    static OWNERS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    OWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn package_for_provider(provider: &str) -> Option<String> {
    if let Some(id) = owners().lock().ok()?.get(provider).cloned() {
        return Some(id);
    }
    super::storage::read()
        .ok()?
        .packages
        .into_iter()
        .find(|package| package.enabled && package.providers.iter().any(|id| id == provider))
        .map(|package| package.id)
}

pub(in crate::server::core::plugin_host) fn display_owners() -> HashMap<String, String> {
    let Some(mut result) = owners().lock().ok().map(|owners| owners.clone()) else { return HashMap::new() };
    if let Ok(registry) = super::storage::read() {
        for package in registry.packages.into_iter().filter(|package| package.enabled) {
            for provider in package.providers {
                result.entry(provider).or_insert_with(|| package.id.clone());
            }
        }
    }
    result
}

pub fn registered_label(provider: &str) -> Option<String> {
    known_provider(provider).then(|| provider_label(provider))
}

/// 本机已安装脚本插件注册表中是否声明了指定提供商（不依赖推荐目录，也不要求进程当前正在运行）。
pub fn installed_provider(provider: &str) -> bool {
    super::storage::read().ok().is_some_and(|registry| {
        registry.packages.iter().any(|package| {
            package.providers.iter().any(|id| id == provider)
                || package.provider_aliases.values().any(|id| id == provider)
        })
    })
}

pub fn known_provider(provider: &str) -> bool {
    super::catalog::label(provider).is_some()
        || super::storage::read().ok().is_some_and(|registry| {
            registry.identities.values().any(|aliases| aliases.values().any(|id| id == provider))
                || registry
                .packages
                .iter()
                .any(|package| package.providers.iter().any(|id| id == provider))
        })
        || super::identities::shared_db()
            .and_then(|db| super::identities::load_from_db(&db))
            .is_some_and(|synced| {
                synced
                    .packages
                    .values()
                    .any(|record| record.aliases.values().any(|id| id == provider))
            })
}

pub fn provider_state(provider: &str) -> Option<&'static str> {
    let registry = super::storage::read().ok()?;
    let package = registry
        .packages
        .iter()
        .find(|package| package.providers.iter().any(|id| id == provider))?;
    Some(if !package.enabled {
        "pack_disabled"
    } else if package.disabled_providers.iter().any(|id| id == provider) {
        "provider_disabled"
    } else {
        "not_loaded"
    })
}

pub fn clear_owners() {
    if let Ok(mut saved) = owners().lock() {
        let affected = saved.keys().cloned().collect();
        // 脚本归属锁 -> 安装表；先撤销再清空，表内不回查脚本或运行时。
        provenance::revoke_provider_runtimes(&affected);
        saved.clear();
    }
}

pub fn host() -> Option<Arc<Host>> {
    plugin_host::runtime::host_for_pack(super::HOST_ID)
}

pub fn concurrency_default(provider: &str) -> u64 {
    if !plugin_host::runtime::host_for_provider(provider).is_some_and(|host| host.options.script) {
        return 0;
    }
    plugin_host::account_features_of(provider)
        .and_then(|features| features.concurrency_default)
        .map(|limit| u64::from(limit.min(1000)))
        .unwrap_or(0)
}

pub fn observe_concurrency(host: &Host, provider: &str, value: &Value) {
    let Some(limit) = value.get("concurrency_default").and_then(Value::as_u64).filter(|limit| *limit > 0 && *limit <= 1000) else { return };
    if let Ok(mut infos) = host.providers.lock() {
        if let Some(features) = infos.iter_mut().find(|info| info.id.as_str() == provider)
            .and_then(|info| info.account_features.as_mut())
        {
            features.concurrency_default = Some(limit as u32);
        }
    }
}

pub fn provider_icons() -> Value {
    let mut icons = serde_json::Map::new();
    if let Ok(mut registry) = super::storage::read() {
        let owners = owners().lock().map(|owners| owners.clone()).unwrap_or_default();
        registry.packages.sort_by_key(|package| !package.enabled);
        for package in &registry.packages {
            for id in &package.providers {
                if owners.get(id).is_some_and(|owner| owner != &package.id) { continue; }
                if let Some(icon) = super::icons::provider(package, id) {
                    icons.entry(id.clone()).or_insert(Value::String(icon));
                }
            }
        }
    }
    Value::Object(icons)
}

fn build_installed_items(registry: &Result<Registry, String>) -> Vec<Value> {
    let names = super::icons::names();
    registry.as_ref().map(|registry| registry.packages.iter().map(|package| {
        let metadata = super::catalog::package_metadata(package);
        json!({
            "id": package.id, "name": package.name, "version": package.version,
            "displayName": super::catalog::package_name(package, &names),
            "icon": super::icons::installed(package),
            "publisher": metadata["publisher"], "magpieOfficial": metadata["magpieOfficial"],
            "magpieRecommended": metadata["magpieRecommended"], "summary": metadata["summary"],
            "repository": metadata["repository"], "repositoryUrl": metadata["repositoryUrl"],
            "stars": metadata["stars"], "starsAt": metadata["starsAt"], "downloads": metadata["downloads"],
            "source": package.source, "checkinAllowed": true,
            "settingsSchema": package.settings_schema,
            "enabled": package.enabled, "installedAt": package.installed_at,
            "startup": plugin_host::startup::status(&package.id),
            "error": plugin_host::startup::status(&package.id).filter(|status| status.phase.failed()).and_then(|status| status.error),
            "providers": package.providers.iter().map(|id| json!({
                "id": id, "label": provider_label(id),
                "enabled": !package.disabled_providers.contains(id),
                "loaded": package.enabled && plugin_host::startup::provider(id).is_some_and(|state| state.available)
                    && package_for_provider(id).as_deref() == Some(package.id.as_str()),
            })).collect::<Vec<_>>(),
            "providerAliases": super::identities::package_aliases(package),
            "running": package.enabled && plugin_host::startup::status(&package.id)
                .is_some_and(|status| status.phase == plugin_host::startup::Phase::Ready),
        })
    }).collect()).unwrap_or_default()
}

pub fn snapshot() -> Value {
    let registry = super::storage::read();
    let current = host().map(|host| host.status());
    let items = build_installed_items(&registry);
    super::catalog::ensure_loaded();
    super::icons::wake_recommendations();
    let mut recommendations = super::catalog::recommendations();
    for item in recommendations.as_array_mut().into_iter().flatten() {
        item["icon"] = json!(super::icons::recommended(item));
    }
    json!({
        "runtime": super::bun::snapshot(), "packages": items, "operation": super::operations::operation(),
        "identities": super::identities::snapshot_json(),
        "error": registry.err(), "hostError": current.and_then(|state| state.last_error),
        "recommended": recommendations[0], "recommendations": recommendations,
        "updates": super::updates::snapshot(), "catalog": super::catalog::status(),
    })
}

/// 仅返回已安装脚本插件与目录状态摘要，不携带数百条未安装的推荐仓库清单。
pub fn snapshot_installed() -> Value {
    let registry = super::storage::read();
    let current = host().map(|host| host.status());
    let items = build_installed_items(&registry);
    super::catalog::ensure_loaded();
    json!({
        "runtime": super::bun::snapshot(), "packages": items, "operation": super::operations::operation(),
        "identities": super::identities::snapshot_json(),
        "error": registry.err(), "hostError": current.and_then(|state| state.last_error),
        "recommended": Value::Null, "recommendations": [],
        "recommendationCount": super::catalog::recommendation_count(),
        "updates": super::updates::snapshot(), "catalog": super::catalog::status(),
    })
}

/// 仅返回脚本插件商店推荐目录（供按需加载 `scope=store` 使用）。
pub fn snapshot_store() -> Value {
    super::catalog::ensure_loaded();
    super::icons::wake_recommendations();
    let mut recommendations = super::catalog::recommendations();
    for item in recommendations.as_array_mut().into_iter().flatten() {
        item["icon"] = json!(super::icons::recommended(item));
    }
    json!({
        "recommended": recommendations[0],
        "recommendations": recommendations,
        "catalog": super::catalog::status(),
    })
}

/// 轻量角标同步所需的脚本包 id 列表与更新状态（不读图标与推荐目录）。
pub fn badge_snapshot() -> Value {
    let packages: Vec<Value> = super::storage::read()
        .map(|registry| {
            registry
                .packages
                .into_iter()
                .map(|package| json!({ "id": package.id }))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "packages": packages,
        "updates": super::updates::snapshot(),
    })
}

/// 统计脚本生态总条数（已安装 + 去重后的未安装推荐），供左侧边栏角标精准显示。
pub fn store_counts() -> (usize, usize, usize, usize) {
    super::catalog::ensure_loaded();
    let installed = super::storage::read().ok().map(|reg| reg.packages).unwrap_or_default();
    super::catalog::ecosystem_counts(&installed)
}

pub fn provider_label(id: &str) -> String {
    plugin_host::lookup(id).map(|adapter| adapter.label().to_string())
        .or_else(|| super::catalog::label(id).map(str::to_string))
        .unwrap_or_else(|| id.to_string())
}

pub(in crate::server::core::plugin_host) fn package_names(registry: &Registry) -> std::collections::BTreeMap<String, String> {
    let names = super::icons::names();
    registry.packages.iter().map(|package| (package.id.clone(), super::catalog::package_name(package, &names))).collect()
}

pub async fn start(store: AccountStore) -> Result<(), String> {
    let mut registry = super::storage::read()?;
    if let Some(db) = store.database() {
        if super::identities::reconcile_on_startup(&mut registry, db) {
            let _ = super::storage::save(&registry);
        }
    }
    if !registry.packages.is_empty() {
        super::icons::spawn();
    }
    revoke_ownership_sources(&registry);
    plugin_host::startup::configure_scripts(&registry);
    let ids: Vec<_> = registry.packages.iter().filter(|package| package.enabled).map(|package| package.id.clone()).collect();
    if ids.is_empty() {
        if let Some(db) = store.database() {
            super::identities::sync_to_db(&registry, db);
        }
        return Ok(());
    }
    let loading = plugin_host::startup::begin(ids, plugin_host::startup::Phase::Runtime);
    let executable = match super::bun::ensure().await {
        Ok(executable) => executable,
        Err(error) => { loading.fail(&error); return Err(error); }
    };
    let result = prepare_tracked(&store, &mut registry, executable, loading).await
        .and_then(|prepared| activate(&registry, prepared));
    if let Err(error) = result {
        revoke_ownership_sources(&registry);
        let _ = plugin_host::runtime::shutdown_packs(&[super::HOST_ID.to_string()]).await;
        super::transport::clear();
        for package in registry.packages.iter_mut().filter(|package| package.enabled) {
            package.error = Some(error.clone());
        }
        revoke_ownership_sources(&registry);
        super::storage::save(&registry)?;
        return Err(error);
    }
    revoke_ownership_sources(&registry);
    super::storage::save(&registry)?;
    if let Some(db) = store.database() {
        super::identities::sync_to_db(&registry, db);
    }
    super::icons::wake(false);
    Ok(())
}

pub async fn start_registry(
    store: &AccountStore,
    registry: &mut Registry,
    executable: std::path::PathBuf,
) -> Result<(), String> {
    let prepared = prepare(store, registry, executable).await?;
    activate(registry, prepared)
}

pub struct PreparedRuntime {
    loading: plugin_host::startup::LoadGuard,
    host: Option<Arc<Host>>,
    callbacks: Option<Arc<StoreCallbacks>>,
    infos: Vec<proto::ProviderInfo>,
    execution: HashMap<String, ProviderExecution>,
    owners: HashMap<String, String>,
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderExecution {
    account_user_agent: bool,
    stop_on_error: bool,
}

pub async fn prepare(
    store: &AccountStore,
    registry: &mut Registry,
    executable: std::path::PathBuf,
) -> Result<PreparedRuntime, String> {
    revoke_ownership_sources(registry);
    plugin_host::startup::configure_scripts(registry);
    let ids = registry.packages.iter().filter(|package| package.enabled).map(|package| package.id.clone()).collect();
    let loading = plugin_host::startup::begin(ids, plugin_host::startup::Phase::Starting);
    prepare_tracked(store, registry, executable, loading).await
}

async fn prepare_tracked(
    store: &AccountStore, registry: &mut Registry, executable: std::path::PathBuf,
    loading: plugin_host::startup::LoadGuard,
) -> Result<PreparedRuntime, String> {
    match prepare_inner(store, registry, executable, &loading.attempt).await {
        Ok((host, callbacks, infos, execution, owners)) => Ok(PreparedRuntime { loading, host, callbacks, infos, execution, owners }),
        Err(error) => { loading.fail(&error); Err(error) }
    }
}

type PreparedParts = (Option<Arc<Host>>, Option<Arc<StoreCallbacks>>, Vec<proto::ProviderInfo>,
    HashMap<String, ProviderExecution>, HashMap<String, String>);

async fn prepare_inner(
    store: &AccountStore, registry: &mut Registry, executable: std::path::PathBuf,
    attempt: &plugin_host::startup::Attempt,
) -> Result<PreparedParts, String> {
    let enabled: Vec<Package> = registry
        .packages
        .iter()
        .filter(|package| package.enabled)
        .cloned()
        .collect();
    if enabled.is_empty() {
        return Ok((None, None, Vec::new(), HashMap::new(), HashMap::new()));
    }
    super::dependencies::ensure_pi_for_enabled(&enabled, &executable).await?;
    let mut entries = Vec::new();
    let names = super::icons::names();
    for package in &enabled {
        let directory = match super::storage::directory(package) {
            Ok(directory) => directory,
            Err(error) => { attempt.package_failed(&package.id, &error); return Err(error); }
        };
        entries.push(
            json!({ "id": package.id, "directory": directory,
            "displayName": super::catalog::package_name(package, &names),
            "options": package.options, "providers": package.providers,
            "providerOptions": package.provider_options, "aliases": package.provider_aliases }),
        );
    }
    let script = super::storage::host_files()?;
    let native_registry = plugin_host::PackRegistry::load();
    let native_owners = plugin_host::ownership::owners(&native_registry);
    let mut reserved: std::collections::HashSet<String> = native_owners.keys().cloned().collect();
    reserved.extend(crate::server::core::providers::availability::BUILTIN_SUBSCRIPTION_IDS.iter().map(|id| id.to_string()));
    reserved.extend(crate::server::core::providers::PROVIDERS.iter().map(|meta| meta.id.to_string()));
    for package in native_registry.packs.iter().filter(|pack| {
        plugin_host::support::installed_state(pack) == plugin_host::PackSupportState::Supported
    }) {
        reserved.extend(plugin_host::ownership::declared_ids(package));
    }
    for info in plugin_host::runtime::provider_infos() {
        if plugin_host::runtime::host_for_provider(info.id.as_str()).is_some_and(|owner| !owner.options.script) {
            reserved.insert(info.id.0);
        }
    }
    let mut claimed = std::collections::BTreeMap::new();
    for package in &registry.packages {
        for id in &package.providers {
            claimed.entry(id.clone()).or_insert_with(|| package.id.clone());
            if !crate::server::core::providers::availability::is_suspended(id)
                && !crate::server::core::providers::availability::BUILTIN_SUBSCRIPTION_IDS.contains(&id.as_str())
                && !native_owners.contains_key(id)
                && !plugin_host::runtime::host_for_provider(id).is_some_and(|owner| !owner.options.script)
            {
                reserved.remove(id);
            }
        }
    }
    for (package, aliases) in &registry.identities {
        for id in aliases.values() { claimed.entry(id.clone()).or_insert_with(|| package.clone()); }
    }
    let catalog_path = super::model_catalog::prepare();
    let options = HostOptions {
        args: vec![
            "run".into(),
            "--no-env-file".into(),
            script.to_string_lossy().into_owned(),
        ],
        cwd: script.parent().map(std::path::Path::to_path_buf),
        data_dir: super::root().display().to_string(),
        init_timeout: Duration::from_secs(60),
        startup: Some(attempt.clone()),
        loopback_port: plugin_host::bootstrap::loopback_port(),
        script: true,
        init_payload: json!({
            "packages": entries,
            "reserved": reserved,
            "claimed": claimed,
            "catalogPath": catalog_path,
            "piRuntimeDir": super::dependencies::pi_runtime_dir(),
        }),
        ..HostOptions::new(executable)
    };
    let callbacks = Arc::new(StoreCallbacks::new(store.clone()));
    let host = Arc::new(Host::new(options, callbacks.clone()));
    attempt.attach(&host);
    plugin_host::runtime::install_pack(
        super::HOST_ID,
        plugin_host::ProviderCategory::Agent,
        host.clone(),
    );
    let infos = host.ensure().await?;
    let discovered = host
        .call_coded("script.packages", json!({}), Duration::from_secs(10))
        .await
        .map_err(|error| error.message)?;
    let list = discovered.as_array().ok_or("脚本宿主没有返回插件清单")?;
    let mut next_owners = HashMap::new();
    let mut execution = HashMap::new();
    for package in registry
        .packages
        .iter_mut()
        .filter(|package| package.enabled)
    {
        let found = list
            .iter()
            .find(|item| item["id"].as_str() == Some(package.id.as_str()))
            .ok_or("脚本宿主遗漏已启用的插件")?;
        package.error = found["error"].as_str().map(str::to_string);
        if let Some(error) = &package.error {
            attempt.package_failed(&package.id, error);
            continue;
        }
        let providers = found["providers"]
            .as_array()
            .ok_or("脚本插件提供商清单无效")?;
        let mut ids = Vec::new();
        for provider in providers {
            let id = provider.as_str().ok_or("脚本插件提供商标识无效")?;
            if id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
                || reserved.contains(id)
                || crate::server::core::providers::availability::is_suspended(id)
                || claimed.get(id).is_some_and(|owner| owner != &package.id)
                || id.starts_with("custom-")
                || plugin_host::runtime::host_for_provider(id)
                    .is_some_and(|owner| !Arc::ptr_eq(&owner, &host))
                || next_owners
                    .insert(id.to_string(), package.id.clone())
                    .is_some()
            {
                let error = format!("脚本插件提供商 {id} 与现有身份冲突或尚未开放");
                attempt.package_failed(&package.id, &error);
                return Err(error);
            }
            ids.push(id.to_string());
        }
        if ids.is_empty() {
            return Err("插件没有可兼容的提供商入口".into());
        }
        let aliases: std::collections::BTreeMap<String, String> = serde_json::from_value(found["aliases"].clone())
            .map_err(|_| "脚本插件提供商别名无效")?;
        let aliases_unique: std::collections::HashSet<_> = aliases.values().collect();
        if aliases.len() != ids.len() || aliases_unique.len() != ids.len()
            || aliases.values().any(|id| !ids.contains(id))
            || aliases.keys().any(|id| id.is_empty() || id.len() > 128
                || !id.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch)))
        {
            return Err("脚本插件提供商别名与清单不一致".into());
        }
        let policies: HashMap<String, ProviderExecution> = serde_json::from_value(found["execution"].clone())
            .map_err(|_| "脚本插件运行声明无效")?;
        if policies.len() != ids.len() || policies.keys().any(|id| !ids.contains(id)) {
            return Err("脚本插件运行声明与提供商清单不一致".into());
        }
        execution.extend(policies);
        package.icon = found["icon"].as_str().and_then(super::icons::declaration);
        package.settings_schema = found["settings"].clone();
        package.provider_aliases = aliases.clone();
        registry.identities.insert(package.id.clone(), aliases);
        package.provider_icons = found["providerIcons"].as_object().into_iter().flatten()
            .filter(|(id, _)| ids.contains(id))
            .filter_map(|(id, value)| value.as_str().and_then(super::icons::declaration).map(|icon| (id.clone(), icon)))
            .take(32).collect();
        package.providers = ids;
    }
    let mut declared: Vec<String> = infos.iter().map(|info| info.id.0.clone()).collect();
    let mut discovered: Vec<String> = next_owners.keys().cloned().collect();
    declared.sort();
    discovered.sort();
    if declared != discovered {
        return Err("脚本握手与包清单的提供商身份不一致".into());
    }
    if !host.ready() {
        return Err("脚本宿主在完成加载前已退出".into());
    }
    revoke_ownership_sources(registry);
    plugin_host::startup::configure_scripts(registry);
    Ok((Some(host), Some(callbacks), infos, execution, next_owners))
}

pub fn activate(registry: &Registry, prepared: PreparedRuntime) -> Result<(), String> {
    let PreparedRuntime {
        loading,
        host,
        callbacks,
        infos,
        execution,
        owners: next_owners,
    } = prepared;
    let Some(host) = host else {
        clear_owners();
        loading.finish();
        return Ok(());
    };
    if !host.ready() {
        let error = "脚本宿主在完成加载前已退出";
        loading.fail(error);
        return Err(error.into());
    }
    let active_ids: Vec<String> = registry
        .packages
        .iter()
        .filter(|package| package.enabled && package.error.is_none())
        .flat_map(|package| {
            package
                .providers
                .iter()
                .filter(|id| !package.disabled_providers.contains(id))
                .cloned()
        })
        .collect();
    // 归属最早可能被运行登记/回调观察到；先关闭原归属与即将发布集合的旧Lease。
    revoke_ownership_sources(registry);
    let claimed = next_owners.keys().cloned().collect();
    provenance::revoke_provider_runtimes(&claimed);
    // 只在网关完成身份冲突校验后授予账号权限，初始化脚本不能读取既有凭证。
    if let Some(callbacks) = callbacks {
        callbacks.authorize_providers(next_owners.keys().cloned().collect());
    }
    let mut adapters = Vec::new();
    for mut info in infos {
        let id = info.id.0.clone();
        if !active_ids.contains(&id) {
            continue;
        }
        if info.label.trim().is_empty() || info.label == id {
            if let Some(label) = super::catalog::label(&id) { info.label = label.into(); }
        }
        plugin_host::rpc_cache::set_defaults(&id, info.default_models.clone());
        let kind = crate::server::core::providers::kind_from_id(&id)
            .unwrap_or(crate::server::core::providers::ProviderKind::WorkBuddy);
        let policy = execution.get(&id).ok_or("脚本插件缺少运行声明")?;
        let mut adapter = RpcAdapter::new(id.clone(), kind, host.clone(), info);
        adapter.configure_script_execution(policy.account_user_agent, policy.stop_on_error);
        adapters.push((id, Arc::new(adapter)));
    }
    plugin_host::runtime::set_providers(super::HOST_ID, active_ids);
    if let Ok(mut saved) = owners().lock() {
        // 实际归属赋值前在同一脚本锁内重新核对旧/新集合；无命中不推进revision。
        let affected = saved.keys().chain(next_owners.keys()).cloned().collect();
        provenance::revoke_provider_runtimes(&affected);
        *saved = next_owners;
    }
    plugin_host::registry::stage_all(adapters);
    crate::server::core::providers::adapter::restore_cached_catalogs();
    crate::server::core::checkin_schedules::extend_plugin_providers_once();
    plugin_host::schedules::wake();
    loading.finish();
    super::model_catalog::sync();
    Ok(())
}

/// 只用于归属应用/恢复前关闭旧运行来源；输入为当前已有快照，不读磁盘，不持表锁写配置。
/// 单项disabled仍保留归属；整包停用且未实际登记的不纳入，失败不恢复Lease。
pub(super) fn revoke_ownership_sources(registry: &Registry) {
    let mut affected: std::collections::HashSet<String> = registry.packages.iter()
        .filter(|package| package.enabled)
        .flat_map(|package| package.providers.iter().cloned()).collect();
    if let Ok(saved) = owners().lock() {
        affected.extend(saved.keys().cloned());
        provenance::revoke_provider_runtimes(&affected);
    } else {
        // 归属锁异常不把普通脚本动作变成安装失败；至少撤销快照中的已知来源。
        provenance::revoke_provider_runtimes(&affected);
    }
}

pub fn all_ids(registry: &Registry) -> std::collections::HashSet<String> {
    registry
        .packages
        .iter()
        .flat_map(|package| package.providers.iter().cloned())
        .collect()
}
