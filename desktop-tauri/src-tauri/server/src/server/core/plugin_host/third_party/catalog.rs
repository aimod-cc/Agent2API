//! 社区发现（#agent2api-plugin）与用户自定义源目录拉取、缓存、GitHub 单仓库探测和更新检查。

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::server::core::{
    plugin_host::{install::PackInstallSource, packages::MAX_PACK_BYTES, settings, wasm, PackSupportState, PackSummary},
    task_plugins::types as task_types,
    task_state::{self, Claim, ManualBackoff},
    update::{compare_versions, website},
};
use crate::server::logging;

use super::net;
use super::normalize::{normalize_plugin_item, valid_sha256};
use super::sources::{self, CustomPluginSource};

const COMMUNITY_KEY: &str = "pluginCommunityWasmCatalog";
const CATALOG_INTERVAL_MS: i64 = 30 * 60_000;
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_CATALOG_PLUGINS: usize = 200;
const MAX_TASK_ZIP_BYTES: u64 = 2 * 1024 * 1024;

pub(super) fn custom_source_key(id: &str) -> String {
    format!("pluginCustomSource:{id}")
}

pub(crate) fn schedule_now_for_source(source: &PackInstallSource) {
    match source {
        PackInstallSource::CommunityWasm { .. } => {
            let _ = task_state::schedule_now(COMMUNITY_KEY);
        }
        PackInstallSource::CustomSource { source_id, .. } => {
            let _ = task_state::schedule_now(&custom_source_key(source_id));
        }
        _ => {}
    }
}

fn parse_catalog_document(
    doc: &Value,
    source_kind: &str,
    source_id: Option<&str>,
    source_name: Option<&str>,
) -> Result<(bool, Vec<Value>), String> {
    let schema = doc
        .get("schemaVersion")
        .or_else(|| doc.get("schema"))
        .and_then(Value::as_u64);
    if !matches!(schema, Some(1 | 2)) {
        return Err("插件目录格式版本不受支持（需要 schemaVersion: 1 或 2）".to_string());
    }
    let enabled = doc.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let raw_plugins = doc
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or_else(|| "插件目录缺少 plugins 数组".to_string())?;
    let channels = settings::current().channels();
    let plugins = raw_plugins
        .iter()
        .take(MAX_CATALOG_PLUGINS)
        .filter_map(|item| normalize_plugin_item(item, source_kind, source_id, source_name, channels))
        .collect();
    Ok((enabled, plugins))
}

pub fn community_snapshot_with_states(states: &HashMap<String, task_state::TaskState>) -> Value {
    let default = task_state::TaskState::default();
    let state = states.get(COMMUNITY_KEY).unwrap_or(&default);
    let raw = state
        .value
        .clone()
        .unwrap_or_else(|| json!({ "enabled": true, "plugins": [] }));
    let enabled = raw.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let plugins = raw
        .get("plugins")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    json!({
        "available": !plugins.is_empty(),
        "enabled": enabled,
        "checked": state.last_success_at > 0,
        "checking": state.running(),
        "checkedAt": state.last_success_at,
        "lastAttemptAt": state.last_attempt_at,
        "retryAt": state.retry_at,
        "error": state.last_error.is_some(),
        "reason": state.last_error,
        "plugins": plugins,
    })
}

pub fn community_snapshot() -> Value {
    let state = task_state::read(COMMUNITY_KEY).unwrap_or_default();
    let mut map = HashMap::new();
    map.insert(COMMUNITY_KEY.to_string(), state);
    community_snapshot_with_states(&map)
}

pub fn custom_sources_snapshot_with_states(states: &HashMap<String, task_state::TaskState>) -> Value {
    let list = sources::list();
    let items: Vec<Value> = list
        .into_iter()
        .map(|source| {
            let key = custom_source_key(&source.id);
            let default = task_state::TaskState::default();
            let state = states.get(&key).unwrap_or(&default);
            let plugins = if source.enabled {
                state
                    .value
                    .as_ref()
                    .and_then(|value| value.get("plugins"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            json!({
                "id": source.id,
                "name": source.name,
                "url": source.url,
                "enabled": source.enabled,
                "createdAt": source.created_at,
                "checked": state.last_success_at > 0,
                "checking": state.running(),
                "checkedAt": state.last_success_at,
                "error": source.enabled && state.last_error.is_some(),
                "reason": if source.enabled { state.last_error.clone() } else { None },
                "plugins": plugins,
            })
        })
        .collect();
    Value::Array(items)
}

pub fn custom_source_snapshot(source_id: &str) -> Option<Value> {
    let source = sources::find(source_id)?;
    let key = custom_source_key(&source.id);
    let state = task_state::read(&key).unwrap_or_default();
    let mut map = HashMap::new();
    map.insert(key, state);
    custom_sources_snapshot_with_states(&map)
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == source_id).cloned())
}

pub async fn refresh_community_wasm(manual: bool) -> Result<Value, String> {
    let backoff = if manual { ManualBackoff::Bypass } else { ManualBackoff::Respect };
    let guard = match task_state::claim(COMMUNITY_KEY, CATALOG_INTERVAL_MS, manual, backoff, 0)? {
        Claim::Acquired(guard) => guard,
        Claim::Deferred(_) => return Ok(community_snapshot()),
    };
    let mut fetched = website::fetch_json_with_fallback(
        website::CDN_COMMUNITY_PLUGINS_CATALOG_URL,
        website::API_COMMUNITY_PLUGINS_CATALOG_URL,
        25_000,
    )
    .await;
    if fetched.as_ref().is_ok_and(|resp| resp.status.as_u16() == 404) {
        fetched = website::fetch_json_with_fallback(
            website::CDN_COMMUNITY_WASM_CATALOG_URL,
            website::API_COMMUNITY_WASM_CATALOG_URL,
            25_000,
        )
        .await;
    }
    match fetched {
        Ok(resp) if resp.status.is_success() => {
            match parse_catalog_document(&resp.value, "community_wasm", None, Some("Agent2API 社区")) {
                Ok((enabled, plugins)) => {
                    let stored = json!({ "enabled": enabled, "plugins": plugins, "updatedAt": logging::now_ms() });
                    let _ = guard.finish(true, "社区插件目录已刷新".to_string(), Some(stored), 0, CATALOG_INTERVAL_MS);
                    Ok(community_snapshot())
                }
                Err(error) => {
                    let prev = task_state::read(COMMUNITY_KEY).ok().and_then(|item| item.value);
                    let _ = guard.finish(false, error.clone(), prev, 0, CATALOG_INTERVAL_MS);
                    Err(error)
                }
            }
        }
        Ok(resp) if resp.status.as_u16() == 404 => {
            let stored = json!({ "enabled": true, "plugins": [], "updatedAt": logging::now_ms() });
            let _ = guard.finish(true, "社区插件目录暂为空".to_string(), Some(stored), 0, CATALOG_INTERVAL_MS);
            Ok(community_snapshot())
        }
        Ok(resp) => {
            let msg = format!("读取社区插件目录失败：HTTP {}", resp.status.as_u16());
            let prev = task_state::read(COMMUNITY_KEY).ok().and_then(|item| item.value);
            let _ = guard.finish(false, msg.clone(), prev, 0, CATALOG_INTERVAL_MS);
            Err(msg)
        }
        Err(error) => {
            let prev = task_state::read(COMMUNITY_KEY).ok().and_then(|item| item.value);
            let _ = guard.finish(false, error.message.clone(), prev, 0, CATALOG_INTERVAL_MS);
            Err(error.message)
        }
    }
}

pub async fn refresh_custom_source(source: &CustomPluginSource, manual: bool) -> Result<Value, String> {
    if !source.enabled {
        return Ok(custom_source_snapshot(&source.id).unwrap_or(Value::Null));
    }
    let key = custom_source_key(&source.id);
    let backoff = if manual { ManualBackoff::Bypass } else { ManualBackoff::Respect };
    let guard = match task_state::claim(&key, CATALOG_INTERVAL_MS, manual, backoff, 0)? {
        Claim::Acquired(guard) => guard,
        Claim::Deferred(_) => return Ok(custom_source_snapshot(&source.id).unwrap_or(Value::Null)),
    };
    match net::fetch_public_json(&source.url, MAX_CATALOG_BYTES, 25_000).await {
        Ok(doc) => match parse_catalog_document(&doc, "custom_source", Some(&source.id), Some(&source.name)) {
            Ok((_enabled, plugins)) => {
                let stored = json!({ "plugins": plugins, "updatedAt": logging::now_ms() });
                let _ = guard.finish(true, "自定义插件源已刷新".to_string(), Some(stored), 0, CATALOG_INTERVAL_MS);
                Ok(custom_source_snapshot(&source.id).unwrap_or(Value::Null))
            }
            Err(error) => {
                let prev = task_state::read(&key).ok().and_then(|item| item.value);
                let _ = guard.finish(false, error.clone(), prev, 0, CATALOG_INTERVAL_MS);
                Err(error)
            }
        },
        Err(error) => {
            let prev = task_state::read(&key).ok().and_then(|item| item.value);
            let _ = guard.finish(false, error.clone(), prev, 0, CATALOG_INTERVAL_MS);
            Err(error)
        }
    }
}

pub async fn refresh_all(manual: bool) {
    let _ = refresh_community_wasm(manual).await;
    for source in sources::list().into_iter().filter(|item| item.enabled) {
        let _ = refresh_custom_source(&source, manual).await;
    }
}

pub fn parse_github_repo(input: &str) -> Result<String, String> {
    let raw = input.trim().trim_end_matches('/').trim_end_matches(".git");
    let stripped = if let Some(rest) = raw.strip_prefix("github:") {
        rest.split('#').next().unwrap_or("")
    } else if raw.starts_with("https://github.com/") || raw.starts_with("http://github.com/") {
        let parsed = url::Url::parse(raw).map_err(|_| "GitHub 仓库地址格式无效".to_string())?;
        let segments: Vec<_> = parsed
            .path_segments()
            .ok_or_else(|| "GitHub 仓库地址缺少路径".to_string())?
            .filter(|part| !part.is_empty())
            .collect();
        if segments.len() < 2 {
            return Err("请输入完整的 GitHub 仓库地址，例如 owner/repo".to_string());
        }
        return validate_repo_pair(segments[0], segments[1].trim_end_matches(".git"));
    } else {
        raw
    };
    let parts: Vec<_> = stripped.split('/').collect();
    if parts.len() != 2 {
        return Err("请输入 owner/repo 或完整的 GitHub 仓库链接".to_string());
    }
    validate_repo_pair(parts[0], parts[1])
}

fn validate_repo_pair(owner: &str, repo: &str) -> Result<String, String> {
    let valid_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_part(owner) || !valid_part(repo) {
        return Err("GitHub 仓库名格式无效，应为 owner/repo".to_string());
    }
    Ok(format!("{owner}/{repo}"))
}

pub async fn inspect_github_repo(input: &str) -> Result<Value, String> {
    let repo = parse_github_repo(input)?;
    let releases_url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
    let releases = net::fetch_public_json(&releases_url, 2 * 1024 * 1024, 25_000).await?;
    let list = releases
        .as_array()
        .ok_or_else(|| "该仓库未发布可用的 Release".to_string())?;
    let channels = settings::current().channels();
    let wasm_suffix = format!("-{}.zip", wasm::manifest::TARGET);
    let task_suffix = format!("-{}.zip", task_types::TASK_SCRIPT_TARGET);

    let mut chosen: Option<(&Value, &Value, &str)> = None;
    let mut fallback: Option<(&Value, &Value, &str)> = None;
    for release in list {
        if release.get("draft").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(assets) = release.get("assets").and_then(Value::as_array) else { continue };
        let picked = assets.iter().find_map(|asset| {
            let name = asset.get("name").and_then(Value::as_str)?;
            let size = asset.get("size").and_then(Value::as_u64)?;
            if name.ends_with(&wasm_suffix) && size > 0 && size <= MAX_PACK_BYTES as u64 {
                Some((asset, wasm::manifest::TARGET))
            } else if name.ends_with(&task_suffix) && size > 0 && size <= MAX_TASK_ZIP_BYTES {
                Some((asset, task_types::TASK_SCRIPT_TARGET))
            } else {
                None
            }
        });
        let Some((zip_asset, target)) = picked else { continue };
        if fallback.is_none() {
            fallback = Some((release, zip_asset, target));
        }
        let prerelease = release.get("prerelease").and_then(Value::as_bool).unwrap_or(false);
        if channels.accepts(prerelease) {
            chosen = Some((release, zip_asset, target));
            break;
        }
    }
    let (release, zip_asset, target) = chosen
        .or(fallback)
        .ok_or_else(|| {
            "该仓库的 Release 中没有找到合规的插件包（*-wasm32-unknown-unknown.zip 或 *-task-script.zip）"
                .to_string()
        })?;
    let tag = release
        .get("tag_name")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Release 缺少标签名".to_string())?;
    let download_url = zip_asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .ok_or_else(|| "Release 附件缺少下载地址".to_string())?;
    net::validate_public_https_url(download_url)?;
    let sha256 = zip_asset
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|digest| valid_sha256(digest))
        .map(|digest| digest.to_ascii_lowercase());
    let size = zip_asset.get("size").and_then(Value::as_u64).unwrap_or(0);
    let page = release
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok(json!({
        "repository": repo,
        "tag": tag,
        "target": target,
        "downloadUrl": download_url,
        "size": size,
        "sha256": sha256,
        "page": page,
        "homepage": format!("https://github.com/{repo}"),
        "notes": release.get("body").and_then(Value::as_str).unwrap_or("").chars().take(4000).collect::<String>(),
        "prerelease": release.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
    }))
}

pub fn updates_for_packs(
    packs: &[PackSummary],
    states: &HashMap<String, task_state::TaskState>,
) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    let community = community_snapshot_with_states(states);
    let custom_sources = custom_sources_snapshot_with_states(states);
    let is_provider_entry = |item: &Value| {
        !matches!(
            item["category"].as_str(),
            Some("local_collector" | "scheduled_task")
        )
    };

    for pack in packs {
        let supported = pack.support_state == PackSupportState::Supported;
        match &pack.source {
            PackInstallSource::CommunityWasm { repository } => {
                let entry = community["plugins"]
                    .as_array()
                    .and_then(|items| {
                        items.iter().find(|item| {
                            is_provider_entry(item)
                                && item["id"] == pack.id
                                && item["repository"]
                                    .as_str()
                                    .is_some_and(|repo| repo.eq_ignore_ascii_case(repository))
                        })
                    });
                map.insert(
                    pack.id.clone(),
                    build_update_entry(
                        pack,
                        supported,
                        entry,
                        &community,
                        "community_wasm",
                        None,
                        Some(repository.as_str()),
                        "插件当前未出现在社区发现目录中",
                    ),
                );
            }
            PackInstallSource::CustomSource { source_id, .. } => {
                let source_val = custom_sources
                    .as_array()
                    .and_then(|items| items.iter().find(|item| item["id"] == source_id.as_str()));
                if let Some(source_val) = source_val {
                    let entry = source_val["plugins"]
                        .as_array()
                        .and_then(|items| {
                            items.iter().find(|item| is_provider_entry(item) && item["id"] == pack.id)
                        });
                    map.insert(
                        pack.id.clone(),
                        build_update_entry(
                            pack,
                            supported,
                            entry,
                            source_val,
                            "custom_source",
                            Some(source_id.as_str()),
                            entry.and_then(|item| item["repository"].as_str()),
                            "插件当前未出现在该自定义源目录中",
                        ),
                    );
                }
            }
            _ => {}
        }
    }
    map
}

#[allow(clippy::too_many_arguments)]
fn build_update_entry(
    pack: &PackSummary,
    supported: bool,
    entry: Option<&Value>,
    catalog: &Value,
    source_kind: &str,
    source_id: Option<&str>,
    repository: Option<&str>,
    missing_reason: &str,
) -> Value {
    let platform = entry
        .and_then(|item| item["platforms"].as_array())
        .and_then(|list| list.iter().find(|item| item["target"] == wasm::manifest::TARGET));
    let latest = entry.and_then(|item| item["version"].as_str());
    let available = supported
        && latest.is_some_and(|version| compare_versions(version, &pack.version) == Some(1))
        && platform.is_some();
    let catalog_error = catalog["error"] == true;
    let item_error = entry.and_then(|item| item["error"].as_bool()).unwrap_or(false);
    let error = catalog_error || item_error;
    let reason = if !supported {
        Some("旧插件已停止支持".to_string())
    } else if error {
        entry
            .filter(|item| item["error"] == true)
            .and_then(|item| item["reason"].as_str())
            .or_else(|| catalog["reason"].as_str())
            .map(str::to_string)
    } else if entry.is_none() && catalog["checked"] == true {
        Some(missing_reason.to_string())
    } else if available {
        None
    } else if catalog["checked"] != true {
        Some("尚未检查更新".to_string())
    } else {
        Some("已经是最新版本".to_string())
    };
    json!({
        "id": pack.id,
        "current": pack.version,
        "latest": latest,
        "available": available,
        "checked": catalog["checked"],
        "checkedAt": catalog["checkedAt"],
        "notes": entry.map(|item| &item["notes"]),
        "page": entry.map(|item| &item["page"]),
        "publishedAt": entry.map(|item| &item["publishedAt"]),
        "prerelease": entry.map(|item| item["prerelease"] == true).unwrap_or(false),
        "asset": platform,
        "error": error,
        "catalogError": catalog_error,
        "reason": reason,
        "sourceKind": source_kind,
        "sourceId": source_id,
        "repository": repository,
    })
}
