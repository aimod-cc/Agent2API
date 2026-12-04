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
        "page": item["page"],
        "notes": item["notes"],
        "publishedAt": item["publishedAt"],
        "prerelease": item["prerelease"],
        "requireSigned": require_signed,
        "sourceKind": source_kind,
        "sourceId": source_id,
        "sourceName": source_name,
        "requires": item["requires"],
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
        if item["asset"].is_null() || compare_versions(remote_ver, &pack.version) != Some(1) {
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
