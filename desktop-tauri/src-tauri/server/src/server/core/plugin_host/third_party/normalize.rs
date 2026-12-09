//! 第三方目录条目规范化与安全校验（支持提供商、本机采集、定时任务三类插件）。

use serde_json::{json, Value};

use crate::server::core::{
    local_direct::manifest as collector_manifest,
    plugin_host::{packages::MAX_PACK_BYTES, wasm},
    task_plugins::types as task_types,
    update::{compare_versions, website},
};

use super::net;

const MAX_TASK_ZIP_BYTES: u64 = 2 * 1024 * 1024;

pub(super) fn valid_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub(super) fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn pick_release_for_channels(
    item: &Value,
    channels: crate::server::config::UpdateChannels,
) -> Option<(String, String, bool, String, String, String, Value)> {
    let mut candidates = Vec::new();
    if let Some(releases) = item.get("releases").and_then(Value::as_array) {
        for rel in releases {
            let Some(version) = rel.get("version").and_then(Value::as_str) else { continue };
            if compare_versions(version, version).is_none() {
                continue;
            }
            let prerelease = rel.get("prerelease").and_then(Value::as_bool).unwrap_or(false)
                || version.contains('-');
            let Some(asset) = rel.get("asset").filter(|value| value.is_object()) else { continue };
            candidates.push((
                version.to_string(),
                rel.get("tag").and_then(Value::as_str).unwrap_or("").to_string(),
                prerelease,
                rel.get("publishedAt").and_then(Value::as_str).unwrap_or("").to_string(),
                rel.get("notes")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(8000)
                    .collect::<String>(),
                rel.get("page").and_then(Value::as_str).unwrap_or("").to_string(),
                asset.clone(),
            ));
        }
    }
    if candidates.is_empty() {
        if let (Some(version), Some(asset)) = (
            item.get("version").and_then(Value::as_str),
            item.get("asset").filter(|value| value.is_object()),
        ) {
            if compare_versions(version, version).is_some() {
                let prerelease = item.get("prerelease").and_then(Value::as_bool).unwrap_or(false)
                    || version.contains('-');
                candidates.push((
                    version.to_string(),
                    item.get("tag").and_then(Value::as_str).unwrap_or("").to_string(),
                    prerelease,
                    item.get("publishedAt").and_then(Value::as_str).unwrap_or("").to_string(),
                    item.get("notes")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(8000)
                        .collect::<String>(),
                    item.get("page").and_then(Value::as_str).unwrap_or("").to_string(),
                    asset.clone(),
                ));
            }
        }
    }
    let mut best: Option<(String, String, bool, String, String, String, Value)> = None;
    for candidate in candidates {
        if !channels.accepts(candidate.2) {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|prev| compare_versions(&candidate.0, &prev.0) == Some(1))
        {
            best = Some(candidate);
        }
    }
    best
}

pub(super) fn normalize_plugin_item(
    item: &Value,
    source_kind: &str,
    source_id: Option<&str>,
    source_name: Option<&str>,
    channels: crate::server::config::UpdateChannels,
) -> Option<Value> {
    let id = item.get("id").and_then(Value::as_str)?.trim();
    if !valid_pack_id(id) {
        return None;
    }
    let raw_category = item.get("category").and_then(Value::as_str).map(str::trim);
    let category = match raw_category {
        None | Some("") | Some("agent") | Some("provider") => "agent",
        Some("web") => "web",
        Some("local_collector") => "local_collector",
        Some("scheduled_task") => "scheduled_task",
        Some(_) => return None,
    };
    if matches!(category, "local_collector" | "scheduled_task") && !id.as_bytes()[0].is_ascii_lowercase() {
        return None;
    }

    let name = item
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(id);
    let description = item
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(500)
        .collect::<String>();
    let protocol = item.get("protocol").and_then(Value::as_u64).unwrap_or(1) as u32;
    let abi = item.get("abi").and_then(Value::as_u64).unwrap_or(1) as u32;

    let repository = item
        .get("repository")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let homepage = item
        .get("homepage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| net::validate_public_https_url(value).is_ok())
        .map(str::to_string)
        .or_else(|| repository.as_ref().map(|repo| format!("https://github.com/{repo}")));
    let icon_source = item
        .get("icon")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| net::validate_public_https_url(value).is_ok())
        .map(str::to_string);

    let origins: Vec<String> = item
        .get("origins")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|value| wasm::origin_policy::is_valid_public_origin_entry(value))
                .map(str::to_string)
                .take(64)
                .collect()
        })
        .unwrap_or_default();
    let requires: Vec<String> = item
        .get("requires")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(64)
                .collect()
        })
        .unwrap_or_default();
    let providers = item
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let (expected_target, max_size) = match category {
        "scheduled_task" => (task_types::TASK_SCRIPT_TARGET, MAX_TASK_ZIP_BYTES),
        "local_collector" => (
            collector_manifest::COLLECTOR_TARGET,
            collector_manifest::MAX_COLLECTOR_ZIP_BYTES as u64,
        ),
        _ => (wasm::manifest::TARGET, MAX_PACK_BYTES as u64),
    };

    let picked = pick_release_for_channels(item, channels);
    let mut platforms = Vec::new();
    let (version, tag, prerelease, published_at, notes, page, mut error, mut reason) =
        if let Some((ver, tag, pre, pub_at, notes, page, asset)) = picked {
            let target = asset
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or(expected_target);
            let url = asset.get("url").and_then(Value::as_str).unwrap_or("");
            let size = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
            let sha256 = asset
                .get("sha256")
                .and_then(Value::as_str)
                .filter(|digest| valid_sha256(digest))
                .map(|digest| digest.to_ascii_lowercase());
            let url_ok = if source_kind == "community_wasm" {
                website::community_plugins_download_url(url)
            } else {
                net::validate_public_https_url(url).is_ok()
            };
            if target == expected_target && url_ok && size <= max_size {
                platforms.push(json!({
                    "target": expected_target,
                    "url": url,
                    "size": size,
                    "sha256": sha256,
                    "current": true,
                    "requireSigned": false,
                }));
            }
            let page_safe = (!page.is_empty() && net::validate_public_https_url(&page).is_ok())
                .then_some(page)
                .or_else(|| homepage.clone())
                .unwrap_or_default();
            (
                Some(ver),
                tag,
                pre,
                pub_at,
                notes,
                page_safe,
                false,
                None::<String>,
            )
        } else {
            (
                None,
                String::new(),
                false,
                String::new(),
                String::new(),
                homepage.clone().unwrap_or_default(),
                false,
                Some("当前通道暂无可安装的版本".to_string()),
            )
        };

    match category {
        "local_collector" => {
            if protocol != collector_manifest::COLLECTOR_PROTOCOL {
                error = true;
                reason = Some(format!(
                    "采集插件要求协议 {protocol}，当前支持 {}",
                    collector_manifest::COLLECTOR_PROTOCOL
                ));
            } else if abi != collector_manifest::COLLECTOR_ABI {
                error = true;
                reason = Some(format!(
                    "采集插件要求沙箱接口 {abi}，当前支持 {}",
                    collector_manifest::COLLECTOR_ABI
                ));
            } else if !origins.is_empty() {
                error = true;
                reason = Some("本机采集插件禁止声明任何网络权限".to_string());
            } else if !requires.is_empty()
                && requires
                    .iter()
                    .any(|cap| !collector_manifest::COLLECTOR_CAPABILITIES.contains(&cap.as_str()))
            {
                error = true;
                reason = Some("本机采集插件声明了不被允许的能力".to_string());
            } else if version.is_some() && platforms.is_empty() {
                error = true;
                reason = Some("采集插件下载地址无效或体积超过 16 MiB 上限".to_string());
            }
        }
        "scheduled_task" => {
            if version.is_some() && platforms.is_empty() {
                error = true;
                reason = Some("定时任务插件下载地址无效或体积超过 2 MiB 上限".to_string());
            }
        }
        _ => {
            if protocol != agent2api_provider_protocol::PROTOCOL_VERSION {
                error = true;
                reason = Some(format!(
                    "插件要求协议 {protocol}，当前网关支持 {}",
                    agent2api_provider_protocol::PROTOCOL_VERSION
                ));
            } else if abi != wasm::manifest::ABI {
                error = true;
                reason = Some(format!(
                    "插件要求沙箱接口 {abi}，当前支持 {}",
                    wasm::manifest::ABI
                ));
            } else if version.is_some() && platforms.is_empty() {
                error = true;
                reason = Some("插件下载地址无效或缺少合规的沙箱安装包".to_string());
            }
        }
    }

    let mut normalized = json!({
        "id": id,
        "name": name,
        "description": description,
        "category": category,
        "protocol": protocol,
        "abi": abi,
        "providers": providers,
        "origins": origins,
        "requires": requires,
        "verified": item.get("verified").and_then(Value::as_bool).unwrap_or(false),
        "repository": repository,
        "homepage": homepage,
        "icon": Value::Null,
        "iconSource": icon_source,
        "stars": item.get("stars").and_then(Value::as_u64).unwrap_or(0),
        "downloads": item.get("downloads").and_then(Value::as_u64).unwrap_or(0),
        "version": version,
        "tag": tag,
        "prerelease": prerelease,
        "publishedAt": published_at,
        "notes": notes,
        "page": page,
        "platforms": platforms,
        "requireSigned": false,
        "sourceKind": source_kind,
        "sourceId": source_id,
        "sourceName": source_name,
        "error": error,
        "reason": reason,
    });

    if category == "local_collector" {
        if let Some(obj) = normalized.as_object_mut() {
            if let Some(collector) = item.get("collector").filter(|v| v.is_object()) {
                obj.insert("collector".to_string(), collector.clone());
            }
            if let Some(roots) = item.get("allowedRoots").filter(|v| v.is_array()) {
                obj.insert("allowedRoots".to_string(), roots.clone());
            }
            obj.insert("offlineOnly".to_string(), json!(true));
        }
    } else if category == "scheduled_task" {
        if let Some(obj) = normalized.as_object_mut() {
            let domains = item
                .get("domains")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter_map(|raw| task_types::normalize_domain(raw).ok())
                        .take(task_types::MAX_DOMAINS)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            obj.insert("domains".to_string(), json!(domains));
            obj.insert(
                "notify".to_string(),
                json!(item.get("notify").and_then(Value::as_bool).unwrap_or(false)),
            );
            if let Some(n) = item.get("fieldsCount").and_then(Value::as_u64) {
                obj.insert("fieldsCount".to_string(), json!(n));
            }
            if let Some(n) = item.get("actionsCount").and_then(Value::as_u64) {
                obj.insert("actionsCount".to_string(), json!(n));
            }
            if let Some(n) = item.get("statusFieldsCount").and_then(Value::as_u64) {
                obj.insert("statusFieldsCount".to_string(), json!(n));
            }
        }
    }

    Some(normalized)
}
