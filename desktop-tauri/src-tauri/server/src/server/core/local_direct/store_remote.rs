//! 本机采集插件的官方商店与第三方目录读取、下载、同源更新比对与签名校验安装。

use std::collections::{HashMap, HashSet};

use futures::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::manifest::{
    self, InstalledCollectorPack, COLLECTOR_CATEGORY, COLLECTOR_TARGET, MAX_COLLECTOR_ZIP_BYTES,
};
use crate::server::core::plugin_host::{catalog, third_party, PackInstallSource};
use crate::server::core::task_state;
use crate::server::core::update::{compare_versions, website};

/// 从官方与第三方社区目录快照里提取 `category == "local_collector"` 的商店列表与可用更新。
pub fn store_snapshot(installed: &[InstalledCollectorPack]) -> (Vec<Value>, Vec<Value>) {
    let states = task_state::read_all().unwrap_or_default();
    let snap = catalog::snapshot_with_states(&states);
    store_snapshot_with_catalog_and_states(installed, &snap, &states)
}

pub fn store_snapshot_with_catalog(
    installed: &[InstalledCollectorPack],
    snap: &Value,
) -> (Vec<Value>, Vec<Value>) {
    let states = task_state::read_all().unwrap_or_default();
    store_snapshot_with_catalog_and_states(installed, snap, &states)
}

fn push_collector_store_item(
    item: &Value,
    installed: &[InstalledCollectorPack],
    source_kind: &str,
    source_id: Option<&str>,
    source_name: Option<&str>,
    require_signed: bool,
    store_items: &mut Vec<Value>,
) {
    if item["category"].as_str() != Some(COLLECTOR_CATEGORY) || item["error"] == true {
        return;
    }
    let id = item["id"].as_str().unwrap_or("");
    if id.is_empty() {
        return;
    }
    let asset = item["platforms"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|p| p["target"].as_str() == Some(COLLECTOR_TARGET))
        })
        .cloned();
    if source_kind != "official" && asset.is_none() {
        return;
    }

    let installed_pack = installed.iter().find(|p| p.id == id);
    let remote_ver = item["version"].as_str().unwrap_or("");
    let protocol = item
        .get("protocol")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v > 0);
    let abi = item
        .get("abi")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let requires: Vec<String> = item
        .get("requires")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(256)
                .collect()
        })
        .unwrap_or_default();
    let min_app = item
        .get("minAppVersion")
        .or_else(|| item.get("min_app_version"))
        .and_then(Value::as_str);
    let compat = manifest::check_collector_host_compatibility(protocol, abi, &requires, min_app);
    let host_compatible = compat.compatible && item["hostCompatible"].as_bool().unwrap_or(true);
    let upgrade_app_required = compat.upgrade_app_required || item["upgradeAppRequired"].as_bool().unwrap_or(false);
    let missing_capabilities = if !compat.missing_capabilities.is_empty() {
        json!(compat.missing_capabilities)
    } else {
        item.get("missingCapabilities").cloned().unwrap_or_else(|| json!([]))
    };
    let compatibility_reason = compat
        .reason
        .or_else(|| item["compatibilityReason"].as_str().map(str::to_string));
    let incompatible = !host_compatible || upgrade_app_required;
    let same_source = installed_pack.is_some_and(|pack| match (pack.effective_source(), source_kind) {
        (PackInstallSource::Official, "official") => true,
        (PackInstallSource::CommunityWasm { repository }, "community_wasm") => item["repository"]
            .as_str()
            .is_some_and(|repo| repo.eq_ignore_ascii_case(&repository)),
        (PackInstallSource::CustomSource { source_id: sid, .. }, "custom_source") => {
            source_id == Some(sid.as_str())
        }
        _ => false,
    });
    let updatable = same_source
        && !incompatible
        && !remote_ver.is_empty()
        && asset.is_some()
        && installed_pack.is_some_and(|pack| compare_versions(remote_ver, &pack.version) == Some(1));

    store_items.push(json!({
        "id": id,
        "name": item["name"],
        "description": item["description"],
        "version": item["version"],
        "icon": item["icon"],
        "downloads": item["downloads"].as_u64().unwrap_or(0),
        "stars": item["stars"].as_u64().unwrap_or(0),
        "repository": item["repository"],
        "homepage": item["homepage"],
        "funding": item.get("funding").cloned().unwrap_or_else(|| json!([])),
        "fundingHidden": item.get("fundingHidden").and_then(Value::as_bool).unwrap_or(false),
        "page": item["page"],
        "notes": item["notes"],
        "publishedAt": item["publishedAt"],
        "prerelease": item["prerelease"],
        "requireSigned": require_signed,
        "sourceKind": source_kind,
        "sourceId": source_id,
        "sourceName": source_name,
        "protocol": protocol,
        "abi": abi,
        "requires": item["requires"],
        "minAppVersion": compat.min_app_version,
        "hostCompatible": host_compatible,
        "upgradeAppRequired": upgrade_app_required,
        "missingCapabilities": missing_capabilities,
        "compatibilityReason": compatibility_reason,
        "latestIncompatibleVersion": item.get("latestIncompatibleVersion"),
        "allowedRoots": item["allowedRoots"],
        "offlineOnly": true,
        "installed": installed_pack.is_some(),
        "updatable": updatable,
        "asset": asset,
    }));
}

pub fn store_snapshot_with_catalog_and_states(
    installed: &[InstalledCollectorPack],
    snap: &Value,
    states: &HashMap<String, task_state::TaskState>,
) -> (Vec<Value>, Vec<Value>) {
    let mut store_items = Vec::new();
    let mut updates = Vec::new();
    let mut official_ids = HashSet::new();

    if let Some(items) = snap["plugins"].as_array() {
        for item in items {
            if item["category"].as_str() == Some(COLLECTOR_CATEGORY) {
                if let Some(id) = item["id"].as_str() {
                    official_ids.insert(id.to_string());
                }
                push_collector_store_item(
                    item,
                    installed,
                    "official",
                    None,
                    Some("官方"),
                    true,
                    &mut store_items,
                );
            }
        }
    }

    let community = third_party::catalog::community_snapshot_with_states(states);
    if community["enabled"] != false {
        if let Some(items) = community["plugins"].as_array() {
            for item in items {
                let id = item["id"].as_str().unwrap_or("");
                if official_ids.contains(id) {
                    continue;
                }
                push_collector_store_item(
                    item,
                    installed,
                    "community_wasm",
                    None,
                    Some("Agent2API 社区"),
                    false,
                    &mut store_items,
                );
            }
        }
    }

    let custom_sources = third_party::catalog::custom_sources_snapshot_with_states(states);
    if let Some(sources) = custom_sources.as_array() {
        for source in sources {
            if source["enabled"] != true {
                continue;
            }
            let sid = source["id"].as_str();
            let sname = source["name"].as_str();
            if let Some(items) = source["plugins"].as_array() {
                for item in items {
                    let id = item["id"].as_str().unwrap_or("");
                    if official_ids.contains(id) {
                        continue;
                    }
                    push_collector_store_item(
                        item,
                        installed,
                        "custom_source",
                        sid,
                        sname,
                        false,
                        &mut store_items,
                    );
                }
            }
        }
    }

    for pack in installed {
        let matched = match pack.effective_source() {
            PackInstallSource::Official => store_items.iter().find(|entry| {
                entry["id"] == pack.id && entry["sourceKind"] == "official"
            }),
            PackInstallSource::CommunityWasm { repository } => store_items.iter().find(|entry| {
                entry["id"] == pack.id
                    && entry["sourceKind"] == "community_wasm"
                    && entry["repository"]
                        .as_str()
                        .is_some_and(|repo| repo.eq_ignore_ascii_case(&repository))
            }),
            PackInstallSource::CustomSource { source_id, .. } => store_items.iter().find(|entry| {
                entry["id"] == pack.id
                    && entry["sourceKind"] == "custom_source"
                    && entry["sourceId"].as_str() == Some(source_id.as_str())
            }),
            PackInstallSource::GithubRepo { .. } | PackInstallSource::Local => None,
        };
        let Some(item) = matched else { continue };
        let Some(remote_ver) = item["version"].as_str() else { continue };
        if item["hostCompatible"] == false
            || item["upgradeAppRequired"] == true
            || item["asset"].is_null()
            || compare_versions(remote_ver, &pack.version) != Some(1)
        {
            continue;
        }
        updates.push(json!({
            "id": pack.id,
            "current": pack.version,
            "latest": remote_ver,
            "notes": item["notes"],
            "page": item["page"],
            "publishedAt": item["publishedAt"],
            "prerelease": item["prerelease"],
            "asset": item["asset"],
            "sourceKind": item["sourceKind"],
            "sourceId": item["sourceId"],
            "sourceName": item["sourceName"],
            "repository": item["repository"],
        }));
    }

    (store_items, updates)
}

/// 基于外部传入的商店条目（如远端服务器已拉取的 `store` 列表）与本机已装采集插件列表，
/// 重新计算每个商店项的本机安装/更新标记，以及本机待更新清单。
pub fn compute_collector_updates(
    installed: &[InstalledCollectorPack],
    remote_store_items: &[Value],
) -> (Vec<Value>, Vec<Value>) {
    let mut store_items = Vec::with_capacity(remote_store_items.len());
    for raw in remote_store_items {
        let Some(obj) = raw.as_object() else { continue };
        let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let source_kind = obj
            .get("sourceKind")
            .and_then(Value::as_str)
            .unwrap_or("official");
        let source_id = obj.get("sourceId").and_then(Value::as_str);
        let remote_ver = obj.get("version").and_then(Value::as_str).unwrap_or("");
        let has_asset = obj.get("asset").is_some_and(|v| !v.is_null());
        let installed_pack = installed.iter().find(|p| p.id == id);
        let protocol = obj
            .get("protocol")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0);
        let abi = obj
            .get("abi")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let requires: Vec<String> = obj
            .get("requires")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .take(256)
                    .collect()
            })
            .unwrap_or_default();
        let min_app = obj
            .get("minAppVersion")
            .or_else(|| obj.get("min_app_version"))
            .and_then(Value::as_str);
        // 远端模式必须按当前运行客户端（而非远端服务器）的版本与只读能力集合重新核对兼容性。
        let compat = manifest::check_collector_host_compatibility(protocol, abi, &requires, min_app);
        let incompatible = !compat.compatible || compat.upgrade_app_required;
        let same_source =
            installed_pack.is_some_and(|pack| match (pack.effective_source(), source_kind) {
                (PackInstallSource::Official, "official") => true,
                (PackInstallSource::CommunityWasm { repository }, "community_wasm") => obj
                    .get("repository")
                    .and_then(Value::as_str)
                    .is_some_and(|repo| repo.eq_ignore_ascii_case(&repository)),
                (PackInstallSource::CustomSource { source_id: sid, .. }, "custom_source") => {
                    source_id == Some(sid.as_str())
                }
                _ => false,
            });
        let updatable = same_source
            && !incompatible
            && !remote_ver.is_empty()
            && has_asset
            && installed_pack
                .is_some_and(|pack| compare_versions(remote_ver, &pack.version) == Some(1));
        let mut item = obj.clone();
        item.insert("installed".to_string(), Value::Bool(installed_pack.is_some()));
        item.insert("updatable".to_string(), Value::Bool(updatable));
        item.insert("hostCompatible".to_string(), Value::Bool(compat.compatible));
        item.insert("upgradeAppRequired".to_string(), Value::Bool(compat.upgrade_app_required));
        item.insert("missingCapabilities".to_string(), json!(compat.missing_capabilities));
        item.insert("compatibilityReason".to_string(), json!(compat.reason));
        if let Some(clean_min) = compat.min_app_version {
            item.insert("minAppVersion".to_string(), Value::String(clean_min));
        }
        store_items.push(Value::Object(item));
    }

    let mut updates = Vec::new();
    for pack in installed {
        let matched = match pack.effective_source() {
            PackInstallSource::Official => store_items
                .iter()
                .find(|entry| entry["id"] == pack.id && entry["sourceKind"] == "official"),
            PackInstallSource::CommunityWasm { repository } => store_items.iter().find(|entry| {
                entry["id"] == pack.id
                    && entry["sourceKind"] == "community_wasm"
                    && entry["repository"]
                        .as_str()
                        .is_some_and(|repo| repo.eq_ignore_ascii_case(&repository))
            }),
            PackInstallSource::CustomSource { source_id, .. } => store_items.iter().find(|entry| {
                entry["id"] == pack.id
                    && entry["sourceKind"] == "custom_source"
                    && entry["sourceId"].as_str() == Some(source_id.as_str())
            }),
            PackInstallSource::GithubRepo { .. } | PackInstallSource::Local => None,
        };
        let Some(item) = matched else { continue };
        let Some(remote_ver) = item["version"].as_str() else { continue };
        if item["hostCompatible"] == false
            || item["upgradeAppRequired"] == true
            || item["asset"].is_null()
            || compare_versions(remote_ver, &pack.version) != Some(1)
        {
            continue;
        }
        updates.push(json!({
            "id": pack.id,
            "current": pack.version,
            "latest": remote_ver,
            "notes": item["notes"],
            "page": item["page"],
            "publishedAt": item["publishedAt"],
            "prerelease": item["prerelease"],
            "asset": item["asset"],
            "sourceKind": item["sourceKind"],
            "sourceId": item["sourceId"],
            "sourceName": item["sourceName"],
            "repository": item["repository"],
        }));
    }

    (store_items, updates)
}

pub fn updatable_count_with_catalog(snap: &Value) -> usize {
    let states = task_state::read_all().unwrap_or_default();
    updatable_count_with_catalog_and_states(snap, &states)
}

pub fn updatable_count_with_catalog_and_states(
    snap: &Value,
    states: &HashMap<String, task_state::TaskState>,
) -> usize {
    let installed = manifest::list_installed();
    if installed.is_empty() {
        return 0;
    }
    store_snapshot_with_catalog_and_states(&installed, snap, states).1.len()
}

pub async fn install_from_store(pack_id: &str) -> Result<InstalledCollectorPack, String> {
    let snap = catalog::snapshot();
    let entry = snap["plugins"]
        .as_array()
        .and_then(|items| {
            items.iter().find(|item| {
                item["category"].as_str() == Some(COLLECTOR_CATEGORY)
                    && item["id"].as_str() == Some(pack_id)
            })
        })
        .cloned()
        .ok_or_else(|| format!("商店目录中未找到本机采集插件：{pack_id}"))?;
    if entry["hostCompatible"] == false || entry["upgradeAppRequired"] == true {
        return Err(entry["compatibilityReason"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("当前软件版本过低，请先升级主程序后再安装")
            .to_string());
    }

    let platform = entry["platforms"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|p| p["target"].as_str() == Some(COLLECTOR_TARGET))
        })
        .ok_or_else(|| "该本机采集插件暂无可下载的发布包".to_string())?;

    let url = platform["url"]
        .as_str()
        .filter(|u| !u.is_empty())
        .ok_or_else(|| "插件下载地址缺失".to_string())?;
    let expected_size = platform["size"].as_u64().unwrap_or(0);
    let expected_sha256 = platform["sha256"].as_str().map(str::to_string);
    let expected_ver = entry["version"].as_str().map(str::to_string);

    let bytes = download_zip_bytes(url, expected_size, expected_sha256.as_deref()).await?;
    let pack_id_owned = pack_id.to_string();
    tokio::task::spawn_blocking(move || {
        let prepared = manifest::prepare_zip_bytes(
            &bytes,
            Some(&pack_id_owned),
            expected_ver.as_deref(),
            true,
        )?;
        prepared.with_source_info(PackInstallSource::Official).install()
    })
    .await
    .map_err(|err| format!("安装本机采集插件中断：{err}"))?
}

/// 根据商店条目（如远端服务器提供的官方条目）直接下载、验签并安装到本机目录（可选是否同步本机 DB 设置）。
pub async fn install_official_from_store_item(
    entry: &Value,
    sync_db: bool,
) -> Result<InstalledCollectorPack, String> {
    let pack_id = entry["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺少插件标识 id".to_string())?;
    let source_kind = entry["sourceKind"].as_str().unwrap_or("official");
    if source_kind != "official" {
        return Err("仅支持通过此入口安装官方签名采集插件".to_string());
    }
    let protocol = entry
        .get("protocol")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v > 0);
    let abi = entry
        .get("abi")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let requires: Vec<String> = entry
        .get("requires")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(256)
                .collect()
        })
        .unwrap_or_default();
    let min_app = entry
        .get("minAppVersion")
        .or_else(|| entry.get("min_app_version"))
        .and_then(Value::as_str);
    let compat = manifest::check_collector_host_compatibility(protocol, abi, &requires, min_app);
    if !compat.compatible {
        return Err(compat
            .reason
            .unwrap_or_else(|| "当前软件版本过低，请先升级主程序后再安装".to_string()));
    }
    let asset = entry.get("asset").filter(|v| v.is_object()).ok_or_else(|| {
        "该本机采集插件暂无可下载的发布包".to_string()
    })?;
    let url = asset["url"]
        .as_str()
        .filter(|u| !u.is_empty())
        .ok_or_else(|| "插件下载地址缺失".to_string())?;
    let expected_size = asset["size"].as_u64().unwrap_or(0);
    let expected_sha256 = asset["sha256"].as_str().map(str::to_string);
    let expected_ver = entry["version"].as_str().map(str::to_string);

    let bytes = download_zip_bytes(url, expected_size, expected_sha256.as_deref()).await?;
    let pack_id_owned = pack_id.to_string();
    tokio::task::spawn_blocking(move || {
        let prepared = manifest::prepare_zip_bytes(
            &bytes,
            Some(&pack_id_owned),
            expected_ver.as_deref(),
            true,
        )?;
        prepared
            .with_source_info(PackInstallSource::Official)
            .install_with_db_sync(sync_db)
    })
    .await
    .map_err(|err| format!("安装本机采集插件中断：{err}"))?
}

async fn download_zip_bytes(
    url: &str,
    expected_size: u64,
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, String> {
    if !website::plugin_download_url(url) {
        return Err("插件下载地址不在官方受信任域名内".to_string());
    }
    crate::server::core::update::assert_downloadable(url).map_err(|err| err.message)?;
    if expected_size > MAX_COLLECTOR_ZIP_BYTES as u64 {
        return Err("插件包体积超出上限".to_string());
    }
    let headers = vec![
        ("User-Agent".to_string(), "agent2api-plugin".to_string()),
        ("Accept".to_string(), "application/octet-stream".to_string()),
    ];
    let response = website::request(url, &headers, None)
        .await
        .map_err(|err| format!("下载本机采集插件失败：{}", err.message))?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "下载本机采集插件失败：HTTP {}",
            response.status().as_u16()
        ));
    }
    let declared = response.content_length().unwrap_or(0);
    if declared > MAX_COLLECTOR_ZIP_BYTES as u64 {
        return Err("插件包体积超出上限".to_string());
    }

    let mut buf = Vec::new();
    let mut stream = response.bytes_stream();
    loop {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(30), stream.next())
            .await
            .map_err(|_| "下载本机采集插件超时".to_string())?;
        let Some(chunk) = chunk else { break };
        let chunk = chunk.map_err(|err| format!("接收插件包中断：{err}"))?;
        if buf.len().saturating_add(chunk.len()) > MAX_COLLECTOR_ZIP_BYTES {
            return Err("插件包体积超出上限".to_string());
        }
        buf.extend_from_slice(&chunk);
    }

    let received = buf.len() as u64;
    if received == 0
        || (declared > 0 && received != declared)
        || (expected_size > 0 && received != expected_size)
    {
        return Err("下载到的插件包不完整，已拒绝使用".to_string());
    }

    if let Some(expected) = expected_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut hasher = Sha256::new();
        hasher.update(&buf);
        let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !actual.eq_ignore_ascii_case(expected) {
            return Err("下载的采集插件包校验和不匹配".to_string());
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed_pack(version: &str) -> InstalledCollectorPack {
        InstalledCollectorPack {
            id: "demo-col".into(),
            collector_id: "demo".into(),
            name: "Demo".into(),
            description: String::new(),
            version: version.into(),
            entry: "demo.wasm".into(),
            icons: None,
            homepage: None,
            path_hint: String::new(),
            path_note: String::new(),
            default_enabled: true,
            enabled: true,
            signed: true,
            verified: false,
            source: "official".into(),
            source_info: Some(PackInstallSource::Official),
            sha256: String::new(),
            installed_at: 0,
            requires: vec!["collector.fs.v1".into()],
            allowed_roots: Vec::new(),
            memory_mib: 128,
        }
    }

    #[test]
    fn collector_store_keeps_incompatible_entry_without_marking_updatable() {
        let installed = vec![installed_pack("1.0.0")];
        let snap = json!({
            "plugins": [{
                "id": "demo-col",
                "name": "Demo",
                "description": "demo",
                "category": "local_collector",
                "version": "2.0.0",
                "protocol": 1,
                "abi": 1,
                "requires": ["collector.fs.v1", "collector.future.v1"],
                "minAppVersion": "99.0.0",
                "hostCompatible": false,
                "upgradeAppRequired": true,
                "missingCapabilities": ["collector.future.v1"],
                "compatibilityReason": "需要升级主程序",
                "error": false,
                "platforms": [{ "target": "wasm32-unknown-unknown", "url": "https://example.com/a.zip", "size": 100 }]
            }]
        });
        let (store, updates) = store_snapshot_with_catalog_and_states(&installed, &snap, &HashMap::new());
        assert_eq!(store.len(), 1);
        assert_eq!(store[0]["hostCompatible"], false);
        assert_eq!(store[0]["upgradeAppRequired"], true);
        assert_eq!(store[0]["updatable"], false);
        assert!(updates.is_empty());
    }

    #[test]
    fn compute_collector_updates_rechecks_against_local_client_version() {
        let installed = vec![installed_pack("1.0.0")];
        let remote_store = vec![json!({
            "id": "demo-col",
            "name": "Demo",
            "version": "2.0.0",
            "sourceKind": "official",
            "protocol": 1,
            "abi": 1,
            "requires": ["collector.fs.v1"],
            "minAppVersion": "99.0.0",
            "hostCompatible": true,
            "upgradeAppRequired": false,
            "asset": { "target": "wasm32-unknown-unknown", "url": "https://example.com/a.zip", "size": 100 }
        })];
        let (store, updates) = compute_collector_updates(&installed, &remote_store);
        assert_eq!(store.len(), 1);
        assert_eq!(store[0]["hostCompatible"], false);
        assert_eq!(store[0]["upgradeAppRequired"], true);
        assert_eq!(store[0]["updatable"], false);
        assert!(updates.is_empty());
    }
}
