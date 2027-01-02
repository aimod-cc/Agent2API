//! `GET /api/plugins` 的多视图组装与条件缓存：
//! - `scope=badge`：仅侧栏动态菜单与更新角标（~1 KB）；
//! - `scope=installed`：已安装提供商、更新、操作进度、账号摘要与商店统计（去掉未安装商店目录，~10~15 KB）；
//! - `scope=store`：按需加载的官方/社区/自定义源商店目录与脚本推荐清单；
//! - `scope=docs|admin|meta`：局部功能按需读取；
//! - `icons=url`：将内联 `data:image/...` 图标替换为内容寻址静态链接 `/plugins/pack-icons/{sha256}.{ext}`；
//! - 缺省无参数：保持旧版完整结构，兼容未升级的旧客户端。

use std::collections::HashSet;

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::plugin_host::{self, PackInstallSource};
use crate::server::core::plugin_host::update::MAX_PACK_BYTES;
use crate::server::core::external_plugins::MAX_EXTERNAL_PACK_BYTES;
use crate::server::core::task_state;

#[derive(serde::Deserialize, Default)]
pub struct ListQuery {
    #[serde(default)]
    pub rev: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub icons: Option<String>,
    #[serde(default)]
    pub refresh: Option<String>,
}

struct Sha256Writer(sha2::Sha256);

impl std::io::Write for Sha256Writer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn hash_json_revision(value: &Value) -> String {
    use sha2::Digest;
    let mut writer = Sha256Writer(sha2::Sha256::new());
    let _ = serde_json::to_writer(&mut writer, value);
    format!("{:x}", writer.0.finalize())
}

fn finalize_conditional(mut result: Value, expected_rev: Option<&str>) -> Value {
    let rev = hash_json_revision(&result);
    if expected_rev == Some(rev.as_str()) {
        return json!({ "unchanged": true, "revision": rev });
    }
    result["revision"] = json!(rev);
    result
}

fn rewrite_payload_icons(result: &mut Value) {
    if let Some(packs) = result.get_mut("packs").and_then(Value::as_array_mut) {
        plugin_host::icon_store::rewrite_items_icons(packs);
    }
    if let Some(items) = result
        .get_mut("catalog")
        .and_then(|v| v.get_mut("plugins"))
        .and_then(Value::as_array_mut)
    {
        plugin_host::icon_store::rewrite_items_icons(items);
    }
    if let Some(items) = result
        .get_mut("communityWasmCatalog")
        .and_then(|v| v.get_mut("plugins"))
        .and_then(Value::as_array_mut)
    {
        plugin_host::icon_store::rewrite_items_icons(items);
    }
    if let Some(sources) = result.get_mut("customSources").and_then(Value::as_array_mut) {
        for source in sources {
            if let Some(items) = source.get_mut("plugins").and_then(Value::as_array_mut) {
                plugin_host::icon_store::rewrite_items_icons(items);
            }
        }
    }
}

fn merge_updates(
    packs: &[plugin_host::PackSummary],
    catalog: &Value,
    states: &std::collections::HashMap<String, task_state::TaskState>,
) -> Value {
    let mut updates = plugin_host::catalog::updates_with_packs(packs, catalog)["updates"].clone();
    let third_party_updates = plugin_host::third_party::catalog::updates_for_packs(packs, states);
    if let Some(items) = updates.as_array_mut() {
        for item in items.iter_mut() {
            if let Some(id) = item["id"].as_str() {
                if let Some(override_entry) = third_party_updates.get(id) {
                    *item = override_entry.clone();
                }
            }
        }
    }
    updates
}

fn is_provider_store_item(item: &Value) -> bool {
    !matches!(
        item["category"].as_str(),
        Some("scheduled_task" | "local_collector")
    )
}

fn is_uninstalled_versioned(item: &Value, installed: &HashSet<&str>) -> bool {
    is_provider_store_item(item)
        && item["id"].as_str().is_some_and(|id| !installed.contains(id))
        && item["version"].as_str().is_some_and(|v| !v.is_empty())
}

fn compute_store_counts(
    packs: &[plugin_host::PackSummary],
    catalog: &Value,
    community: &Value,
    custom_sources: &Value,
) -> (Value, usize) {
    let installed: HashSet<&str> = packs.iter().map(|p| p.id.as_str()).collect();
    let mut agent2api_official = 0usize;
    let mut agent2api_community = 0usize;
    let mut custom_total = 0usize;
    for pack in packs {
        match &pack.source {
            PackInstallSource::CommunityWasm { .. } => agent2api_community += 1,
            PackInstallSource::CustomSource { .. } | PackInstallSource::GithubRepo { .. } => {
                custom_total += 1
            }
            _ => agent2api_official += 1,
        }
    }
    let mut unpublished = 0usize;
    if let Some(items) = catalog["plugins"].as_array() {
        for item in items {
            if !is_provider_store_item(item) {
                continue;
            }
            if item["id"].as_str().is_some_and(|id| installed.contains(id)) {
                continue;
            }
            if item["version"].as_str().is_some_and(|v| !v.is_empty()) {
                agent2api_official += 1;
            } else {
                unpublished += 1;
            }
        }
    }
    if community["enabled"] != false {
        if let Some(items) = community["plugins"].as_array() {
            agent2api_community += items
                .iter()
                .filter(|item| is_uninstalled_versioned(item, &installed))
                .count();
        }
    }
    if let Some(sources) = custom_sources.as_array() {
        for source in sources {
            if source["enabled"] == true {
                if let Some(items) = source["plugins"].as_array() {
                    custom_total += items
                        .iter()
                        .filter(|item| is_uninstalled_versioned(item, &installed))
                        .count();
                }
            }
        }
    }
    let (magpie_total, magpie_official, magpie_community) =
        plugin_host::script::store_counts();
    let agent2api_total = agent2api_official + agent2api_community;
    let total = agent2api_total + magpie_total + custom_total;
    (
        json!({
            "total": total,
            "agent2apiTotal": agent2api_total,
            "agent2apiOfficial": agent2api_official,
            "agent2apiCommunity": agent2api_community,
            "magpieTotal": magpie_total,
            "magpieOfficial": magpie_official,
            // 保留 0 值兼容未升级的旧客户端，避免其对 undefined 做数值运算得到 NaN。
            "magpieRecommended": 0,
            "magpieCommunity": magpie_community,
            "customTotal": custom_total,
        }),
        unpublished,
    )
}

fn retain_installed_plugins(container: &mut Value, installed: &HashSet<&str>) {
    if let Some(items) = container.get_mut("plugins").and_then(Value::as_array_mut) {
        items.retain(|item| item["id"].as_str().is_some_and(|id| installed.contains(id)));
    }
}

fn build_badge_list(expected_rev: Option<&str>) -> Value {
    let packs = plugin_host::list_packs();
    let states = task_state::read_all_shared().unwrap_or_default();
    let catalog = plugin_host::catalog::snapshot_with_states(&states);
    let updates = merge_updates(&packs, &catalog, &states);
    let slim_packs: Vec<Value> = packs
        .iter()
        .map(|pack| {
            json!({
                "id": pack.id,
                "enabled": pack.enabled,
                "ui": pack.ui,
            })
        })
        .collect();
    let slim_updates: Vec<Value> = updates
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            json!({
                "id": item["id"],
                "available": item["available"],
            })
        })
        .collect();
    let result = json!({
        "scope": "badge",
        "packs": slim_packs,
        "updates": slim_updates,
        "scripts": plugin_host::script::badge_snapshot(),
        "taskUpdateCount": crate::server::core::task_plugins::store_remote::updatable_count_with_catalog_and_states(&catalog, &states),
        "collectorUpdateCount": crate::server::core::local_direct::store_remote::updatable_count_with_catalog_and_states(&catalog, &states),
        "catalog": { "checked": catalog["checked"] },
    });
    finalize_conditional(result, expected_rev)
}

fn build_store_list(expected_rev: Option<&str>, use_icon_urls: bool) -> Value {
    let states = task_state::read_all_shared().unwrap_or_default();
    let mut result = json!({
        "scope": "store",
        "catalog": plugin_host::catalog::snapshot_with_states(&states),
        "communityWasmCatalog": plugin_host::third_party::catalog::community_snapshot_with_states(&states),
        "customSources": plugin_host::third_party::catalog::custom_sources_snapshot_with_states(&states),
        "scripts": plugin_host::script::snapshot_store(),
    });
    if use_icon_urls {
        rewrite_payload_icons(&mut result);
    }
    finalize_conditional(result, expected_rev)
}

fn build_installed_list(
    store: &AccountStore,
    expected_rev: Option<&str>,
    use_icon_urls: bool,
) -> Value {
    let packs = plugin_host::list_packs();
    let states = task_state::read_all_shared().unwrap_or_default();
    let mut catalog = plugin_host::catalog::snapshot_with_states(&states);
    let mut community = plugin_host::third_party::catalog::community_snapshot_with_states(&states);
    let mut custom_sources =
        plugin_host::third_party::catalog::custom_sources_snapshot_with_states(&states);
    let (store_counts, unpublished_count) =
        compute_store_counts(&packs, &catalog, &community, &custom_sources);

    let updates = merge_updates(&packs, &catalog, &states);
    let task_update_count =
        crate::server::core::task_plugins::store_remote::updatable_count_with_catalog_and_states(
            &catalog, &states,
        );
    let collector_update_count =
        crate::server::core::local_direct::store_remote::updatable_count_with_catalog_and_states(
            &catalog, &states,
        );

    let installed_ids: HashSet<&str> = packs.iter().map(|pack| pack.id.as_str()).collect();
    retain_installed_plugins(&mut catalog, &installed_ids);
    retain_installed_plugins(&mut community, &installed_ids);
    if let Some(sources) = custom_sources.as_array_mut() {
        for source in sources {
            retain_installed_plugins(source, &installed_ids);
        }
    }

    let mut result = plugin_host::management_snapshot_with_packs(&packs);
    if let Some(obj) = result.as_object_mut() {
        // 文档页与系统设置页已有独立 scope=docs / scope=admin，此处不再重复携带。
        obj.remove("providerDocs");
        obj.remove("adminPanels");
    }
    result["scope"] = json!("installed");
    result["target"] = json!(plugin_host::host_target());
    result["protocol"] = json!(agent2api_provider_protocol::PROTOCOL_VERSION);
    result["maxPackBytes"] = json!(MAX_EXTERNAL_PACK_BYTES);
    result["maxScriptPackBytes"] = json!(plugin_host::script::MAX_PACKAGE_BYTES);
    result["supportsPackPreview"] = json!(true);
    result["pluginsDir"] = json!(plugin_host::plugins_dir_display());
    result["updates"] = updates;
    result["taskUpdateCount"] = json!(task_update_count);
    result["collectorUpdateCount"] = json!(collector_update_count);
    result["catalog"] = catalog;
    result["communityWasmCatalog"] = community;
    result["customSources"] = custom_sources;
    result["providerStoreCounts"] = store_counts;
    result["unpublishedStoreCount"] = json!(unpublished_count);
    result["operations"] = plugin_host::operations::snapshot_with_states(&states)["operations"].clone();
    result["scripts"] = plugin_host::script::snapshot_installed();
    result["startup"] = plugin_host::startup::snapshot();
    let accounts = store.plugin_account_summary();
    result["accountCounts"] = accounts["counts"].clone();
    result["hiddenAccounts"] = accounts["hidden"].clone();

    if use_icon_urls {
        rewrite_payload_icons(&mut result);
    }

    let startup_now = result
        .get_mut("startup")
        .and_then(Value::as_object_mut)
        .and_then(|obj| obj.remove("now"));
    let rev = hash_json_revision(&result);
    if expected_rev == Some(rev.as_str()) {
        return json!({ "unchanged": true, "revision": rev });
    }
    if let Some(now) = startup_now {
        if let Some(obj) = result.get_mut("startup").and_then(Value::as_object_mut) {
            obj.insert("now".to_string(), now);
        }
    }
    result["capacity"] = crate::server::core::runtime_capacity::snapshot();
    result["revision"] = json!(rev);
    result
}

fn build_scoped_list(
    store: &AccountStore,
    scope: &str,
    expected_rev: Option<&str>,
    use_icon_urls: bool,
) -> Option<Value> {
    match scope {
        "badge" => Some(build_badge_list(expected_rev)),
        "installed" => Some(build_installed_list(store, expected_rev, use_icon_urls)),
        "store" => Some(build_store_list(expected_rev, use_icon_urls)),
        "docs" => Some(finalize_conditional(
            json!({ "providerDocs": plugin_host::provider_docs_snapshot() }),
            expected_rev,
        )),
        "admin" => Some(finalize_conditional(
            json!({ "adminPanels": plugin_host::admin_panels() }),
            expected_rev,
        )),
        "meta" => Some(finalize_conditional(
            json!({
        "maxPackBytes": MAX_EXTERNAL_PACK_BYTES,
                "maxScriptPackBytes": plugin_host::script::MAX_PACKAGE_BYTES,
                "supportsPackPreview": true,
            }),
            expected_rev,
        )),
        _ => None,
    }
}

pub(super) fn build_list_response(store: AccountStore, query: ListQuery) -> Value {
    if query.refresh.as_deref() == Some("1") {
        plugin_host::script::refresh_catalog_on_page_open();
    }
    let expected_rev = query.rev.as_deref();
    let use_icon_urls = query.icons.as_deref() == Some("url");
    if let Some(scope_name) = query.scope.as_deref() {
        if let Some(scoped) = build_scoped_list(&store, scope_name, expected_rev, use_icon_urls) {
            return scoped;
        }
    }

    let packs = plugin_host::list_packs();
    let states = task_state::read_all_shared().unwrap_or_default();
    let catalog = plugin_host::catalog::snapshot_with_states(&states);
    let mut result = plugin_host::management_snapshot_with_packs(&packs);
    result["target"] = json!(plugin_host::host_target());
    result["protocol"] = json!(agent2api_provider_protocol::PROTOCOL_VERSION);
    result["maxPackBytes"] = json!(MAX_EXTERNAL_PACK_BYTES);
    result["maxScriptPackBytes"] = json!(plugin_host::script::MAX_PACKAGE_BYTES);
    result["supportsPackPreview"] = json!(true);
    result["pluginsDir"] = json!(plugin_host::plugins_dir_display());
    result["updates"] = merge_updates(&packs, &catalog, &states);
    result["taskUpdateCount"] = json!(
        crate::server::core::task_plugins::store_remote::updatable_count_with_catalog_and_states(
            &catalog, &states
        )
    );
    result["collectorUpdateCount"] = json!(
        crate::server::core::local_direct::store_remote::updatable_count_with_catalog_and_states(
            &catalog, &states
        )
    );
    result["catalog"] = catalog;
    result["communityWasmCatalog"] =
        plugin_host::third_party::catalog::community_snapshot_with_states(&states);
    result["customSources"] =
        plugin_host::third_party::catalog::custom_sources_snapshot_with_states(&states);
    result["operations"] =
        plugin_host::operations::snapshot_with_states(&states)["operations"].clone();
    result["scripts"] = plugin_host::script::snapshot();
    result["startup"] = plugin_host::startup::snapshot();
    let accounts = store.plugin_account_summary();
    result["accountCounts"] = accounts["counts"].clone();
    result["hiddenAccounts"] = accounts["hidden"].clone();

    if use_icon_urls {
        rewrite_payload_icons(&mut result);
    }

    let startup_now = result
        .get_mut("startup")
        .and_then(Value::as_object_mut)
        .and_then(|obj| obj.remove("now"));
    let rev = hash_json_revision(&result);
    if expected_rev == Some(rev.as_str()) {
        return json!({ "unchanged": true, "revision": rev });
    }
    if let Some(now) = startup_now {
        if let Some(obj) = result.get_mut("startup").and_then(Value::as_object_mut) {
            obj.insert("now".to_string(), now);
        }
    }
    result["capacity"] = crate::server::core::runtime_capacity::snapshot();
    result["revision"] = json!(rev);
    result
}
