//! 社区发现（#agent2api-plugin）与用户自定义源目录拉取、缓存、GitHub 单仓库探测和更新检查。

use std::collections::{HashMap, HashSet};

use base64::Engine;
use futures::{stream, StreamExt};
use serde_json::{json, Value};

use crate::server::core::{
    plugin_host::{
        icon_store, install::PackInstallSource, packages::MAX_PACK_BYTES, settings, wasm,
        PackSupportState, PackSummary,
    },
    task_plugins::types as task_types,
    task_state::{self, Claim, ManualBackoff},
    update::{compare_versions, website, CURRENT_VERSION},
};
use crate::server::logging;

use super::net;
use super::normalize::{evaluate_third_party_compat_for_version, normalize_plugin_item, valid_sha256};
use super::sources::{self, CustomPluginSource};

const COMMUNITY_KEY: &str = "pluginCommunityWasmCatalog";
const CATALOG_INTERVAL_MS: i64 = 30 * 60_000;
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_CATALOG_PLUGINS: usize = 200;
const MAX_TASK_ZIP_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ICON_BYTES: usize = 1024 * 1024;
const ICON_TIMEOUT_MS: u64 = 15_000;
const ICON_FETCH_CONCURRENCY: usize = 6;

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

fn detect_icon_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    let mut text = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}')
        .trim_start();
    if text.contains('\0') {
        return None;
    }
    if text.starts_with("<?xml") {
        text = text.split_once("?>")?.1.trim_start();
    }
    while text.starts_with("<!--") {
        text = text.split_once("-->")?.1.trim_start();
    }
    let is_svg = text
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<svg"))
        && text
            .as_bytes()
            .get(4)
            .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/'));
    is_svg.then_some("image/svg+xml")
}

fn encode_icon_data_uri(bytes: Vec<u8>) -> Option<String> {
    let mime = detect_icon_mime(&bytes)?;
    let (mime, bytes) = icon_store::shrink_raster_icon(mime, bytes);
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn collect_icon_fetch_urls(plugins: &mut [Value], previous: Option<&Value>) -> Vec<String> {
    let prev_by_id: HashMap<&str, (&str, &str)> = previous
        .and_then(|value| value.get("plugins"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_str)?;
                    let source = item.get("iconSource").and_then(Value::as_str)?;
                    let icon = item
                        .get("icon")
                        .and_then(Value::as_str)
                        .filter(|raw| raw.starts_with("data:image/"))?;
                    Some((id, (source, icon)))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut seen = HashSet::new();
    let mut to_fetch = Vec::new();
    for plugin in plugins.iter_mut() {
        let Some(source) = plugin
            .get("iconSource")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            plugin["icon"] = Value::Null;
            continue;
        };
        let reused = plugin
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| prev_by_id.get(id))
            .filter(|(prev_source, _)| *prev_source == source.as_str())
            .map(|(_, prev_icon)| icon_store::shrink_data_uri(prev_icon));
        if let Some(cached_icon) = reused {
            plugin["icon"] = Value::String(cached_icon);
        } else {
            plugin["icon"] = Value::Null;
            if seen.insert(source.clone()) {
                to_fetch.push(source);
            }
        }
    }
    to_fetch
}

async fn fetch_third_party_icon(url: &str, is_community: bool) -> Option<String> {
    let bytes = if is_community {
        website::fetch_bytes(url, MAX_ICON_BYTES).await.ok()?
    } else {
        net::fetch_public_bytes(url, "image/*", MAX_ICON_BYTES, ICON_TIMEOUT_MS)
            .await
            .ok()?
            .0
    };
    encode_icon_data_uri(bytes)
}

async fn hydrate_plugin_icons(plugins: &mut [Value], previous: Option<&Value>, is_community: bool) {
    let urls = collect_icon_fetch_urls(plugins, previous);
    if urls.is_empty() {
        return;
    }
    let mut fetched = stream::iter(urls.into_iter().map(|url| async move {
        let icon = fetch_third_party_icon(&url, is_community).await;
        (url, icon)
    }))
    .buffer_unordered(ICON_FETCH_CONCURRENCY);

    let mut icons_by_url = HashMap::new();
    while let Some((url, icon)) = fetched.next().await {
        if let Some(data_uri) = icon {
            icons_by_url.insert(url, data_uri);
        }
    }

    for plugin in plugins.iter_mut() {
        if plugin.get("icon").and_then(Value::as_str).is_some() {
            continue;
        }
        if let Some(source) = plugin.get("iconSource").and_then(Value::as_str) {
            if let Some(data_uri) = icons_by_url.get(source) {
                plugin["icon"] = Value::String(data_uri.clone());
            }
        }
    }
}

fn reapply_plugins_compatibility(plugins: &mut [Value], current_version: &str) {
    for item in plugins.iter_mut() {
        let category = item["category"].as_str().unwrap_or("agent");
        let protocol = item
            .get("protocol")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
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
            .and_then(Value::as_str)
            .map(str::to_string);
        let compat = evaluate_third_party_compat_for_version(
            current_version,
            category,
            protocol,
            abi,
            &requires,
            min_app.as_deref(),
        );
        item["hostCompatible"] = json!(compat.compatible);
        item["upgradeAppRequired"] = json!(compat.upgrade_app_required);
        item["missingCapabilities"] = json!(compat.missing_capabilities);
        item["compatibilityReason"] = json!(compat.reason);
        if let Some(clean_min) = compat.min_app_version {
            item["minAppVersion"] = json!(clean_min);
        }
        // 纠偏旧缓存里因版本/协议/能力不兼容被误置的 error: true（保留采集插件联网违规等安全错误）。
        if item["error"] == true {
            let old_reason = item["reason"].as_str().unwrap_or("");
            if wasm::manifest::error_requires_app_upgrade(old_reason)
                || old_reason.starts_with("插件要求协议 ")
                || old_reason.starts_with("采集插件要求协议 ")
                || old_reason.starts_with("插件要求沙箱接口 ")
                || old_reason.starts_with("采集插件要求沙箱接口 ")
            {
                item["error"] = json!(false);
                item["reason"] = if compat.compatible {
                    Value::Null
                } else {
                    json!(compat.reason)
                };
            }
        }
    }
}

pub fn community_snapshot_with_states(states: &HashMap<String, task_state::TaskState>) -> Value {
    let default = task_state::TaskState::default();
    let state = states.get(COMMUNITY_KEY).unwrap_or(&default);
    let raw = state
        .value
        .clone()
        .unwrap_or_else(|| json!({ "enabled": true, "plugins": [] }));
    let enabled = raw.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let mut plugins = raw
        .get("plugins")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    reapply_plugins_compatibility(&mut plugins, CURRENT_VERSION);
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
            let mut plugins = if source.enabled {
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
            reapply_plugins_compatibility(&mut plugins, CURRENT_VERSION);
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

async fn fetch_community_catalog(
    prefer_api: bool,
) -> Result<website::JsonResponse, crate::server::core::update::UpdateError> {
    async fn fetch_pair(
        cdn_url: &str,
        api_url: &str,
        prefer_api: bool,
    ) -> Result<website::JsonResponse, crate::server::core::update::UpdateError> {
        if prefer_api {
            if let Ok(resp) = website::fetch_json(api_url, 25_000).await {
                if resp.status.is_success() || resp.status.as_u16() == 404 {
                    return Ok(resp);
                }
            }
            return website::fetch_json(cdn_url, 25_000).await;
        }
        website::fetch_json_with_fallback(cdn_url, api_url, 25_000).await
    }

    let fetched = fetch_pair(
        website::CDN_COMMUNITY_PLUGINS_CATALOG_URL,
        website::API_COMMUNITY_PLUGINS_CATALOG_URL,
        prefer_api,
    )
    .await;
    if fetched.as_ref().is_ok_and(|resp| resp.status.as_u16() == 404) {
        return fetch_pair(
            website::CDN_COMMUNITY_WASM_CATALOG_URL,
            website::API_COMMUNITY_WASM_CATALOG_URL,
            prefer_api,
        )
        .await;
    }
    fetched
}

pub async fn refresh_community_wasm(manual: bool) -> Result<Value, String> {
    refresh_community_wasm_inner(manual, false).await
}

pub async fn refresh_community_wasm_direct() -> Result<Value, String> {
    refresh_community_wasm_inner(true, true).await
}

async fn refresh_community_wasm_inner(manual: bool, prefer_api: bool) -> Result<Value, String> {
    let backoff = if manual { ManualBackoff::Bypass } else { ManualBackoff::Respect };
    let guard = match task_state::claim(COMMUNITY_KEY, CATALOG_INTERVAL_MS, manual, backoff, 0)? {
        Claim::Acquired(guard) => guard,
        Claim::Deferred(_) => return Ok(community_snapshot()),
    };
    let fetched = fetch_community_catalog(prefer_api).await;
    match fetched {
        Ok(resp) if resp.status.is_success() => {
            match parse_catalog_document(&resp.value, "community_wasm", None, Some("Agent2API 社区")) {
                Ok((enabled, mut plugins)) => {
                    let prev = task_state::read(COMMUNITY_KEY).ok().and_then(|item| item.value);
                    hydrate_plugin_icons(&mut plugins, prev.as_ref(), true).await;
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
            Ok((_enabled, mut plugins)) => {
                let prev = task_state::read(&key).ok().and_then(|item| item.value);
                hydrate_plugin_icons(&mut plugins, prev.as_ref(), false).await;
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
        "publishedAt": release.get("published_at").and_then(Value::as_str).unwrap_or(""),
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
    let host_compatible = entry.and_then(|item| item["hostCompatible"].as_bool()).unwrap_or(true);
    let upgrade_app_required = entry.and_then(|item| item["upgradeAppRequired"].as_bool()).unwrap_or(false);
    let missing_capabilities = entry.and_then(|item| item.get("missingCapabilities")).cloned().unwrap_or_else(|| json!([]));
    let compatibility_reason = entry.and_then(|item| item["compatibilityReason"].as_str()).map(str::to_string);
    let min_app_version = entry.and_then(|item| item["minAppVersion"].as_str()).map(str::to_string);
    let incompatible = !host_compatible || upgrade_app_required;
    let available = supported
        && !incompatible
        && latest.is_some_and(|version| compare_versions(version, &pack.version) == Some(1))
        && platform.is_some();
    let catalog_error = catalog["error"] == true;
    let item_error = entry.and_then(|item| item["error"].as_bool()).unwrap_or(false);
    let error = if incompatible { catalog_error } else { catalog_error || item_error };
    let reason = if !supported {
        Some("旧插件已停止支持".to_string())
    } else if incompatible {
        compatibility_reason.clone().or_else(|| Some("当前软件版本过低，请先升级主程序".to_string()))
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
        "hostCompatible": host_compatible,
        "upgradeAppRequired": upgrade_app_required,
        "missingCapabilities": missing_capabilities,
        "minAppVersion": min_app_version,
        "compatibilityReason": compatibility_reason,
        "reason": reason,
        "sourceKind": source_kind,
        "sourceId": source_id,
        "repository": repository,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_icon_mime_validates_supported_image_formats() {
        assert_eq!(
            detect_icon_mime(b"\x89PNG\r\n\x1a\nrest"),
            Some("image/png")
        );
        assert_eq!(detect_icon_mime(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
        assert_eq!(
            detect_icon_mime(b"RIFF\x12\x00\x00\x00WEBPVP8 "),
            Some("image/webp")
        );
        assert_eq!(
            detect_icon_mime(b"\xef\xbb\xbf<?xml version=\"1.0\"?><!-- note --><svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            Some("image/svg+xml")
        );
        assert_eq!(detect_icon_mime(b"<SVG viewBox=\"0 0 16 16\"/>"), Some("image/svg+xml"));
        assert_eq!(detect_icon_mime(b"<html>not an icon</html>"), None);
        assert_eq!(detect_icon_mime(b"<svg>\0</svg>"), None);
        assert_eq!(detect_icon_mime(b""), None);
    }

    #[test]
    fn encode_icon_data_uri_registers_into_pack_icon_store() {
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"></svg>".to_vec();
        let data_uri = encode_icon_data_uri(svg).expect("svg should encode");
        assert!(data_uri.starts_with("data:image/svg+xml;base64,"));
        let cached_url = icon_store::url_from_data_uri(&data_uri).expect("icon_store should accept encoded svg");
        assert!(cached_url.starts_with("/plugins/pack-icons/"));
        assert!(cached_url.ends_with(".svg"));
    }

    #[test]
    fn collect_icon_fetch_urls_reuses_cached_data_uri_and_refetches_stale_or_legacy() {
        let cached_svg = "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=";
        let prev = json!({
            "plugins": [
                {
                    "id": "cached-ok",
                    "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/aaa.svg",
                    "icon": cached_svg,
                },
                {
                    "id": "changed-source",
                    "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/old.svg",
                    "icon": cached_svg,
                },
                {
                    "id": "legacy-raw-url",
                    "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/legacy.svg",
                    "icon": "https://cdn.agent2api.dev/agent2api/community-icons/legacy.svg",
                }
            ]
        });
        let mut plugins = vec![
            json!({
                "id": "cached-ok",
                "icon": Value::Null,
                "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/aaa.svg",
            }),
            json!({
                "id": "changed-source",
                "icon": Value::Null,
                "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/new.svg",
            }),
            json!({
                "id": "legacy-raw-url",
                "icon": Value::Null,
                "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/legacy.svg",
            }),
            json!({
                "id": "duplicate-url",
                "icon": Value::Null,
                "iconSource": "https://cdn.agent2api.dev/agent2api/community-icons/new.svg",
            }),
            json!({
                "id": "no-icon",
                "icon": Value::Null,
                "iconSource": Value::Null,
            }),
        ];

        let urls = collect_icon_fetch_urls(&mut plugins, Some(&prev));
        assert_eq!(plugins[0]["icon"].as_str(), Some(cached_svg));
        assert!(plugins[1]["icon"].is_null());
        assert!(plugins[2]["icon"].is_null());
        assert!(plugins[3]["icon"].is_null());
        assert!(plugins[4]["icon"].is_null());
        assert_eq!(
            urls,
            vec![
                "https://cdn.agent2api.dev/agent2api/community-icons/new.svg".to_string(),
                "https://cdn.agent2api.dev/agent2api/community-icons/legacy.svg".to_string(),
            ]
        );
    }

    #[test]
    fn normalize_stores_icon_url_in_icon_source_only() {
        let item = json!({
            "id": "scnet-agent2api",
            "name": "SCNet",
            "description": "demo",
            "category": "agent",
            "protocol": 1,
            "abi": 1,
            "providers": [{ "id": "scnet", "label": "SCNet" }],
            "origins": ["https://www.scnet.cn"],
            "requires": ["http.v1"],
            "icon": "https://cdn.agent2api.dev/agent2api/community-icons/scnet.svg",
            "version": "0.1.0",
            "tag": "v0.1.0",
            "asset": {
                "name": "scnet-agent2api-0.1.0-wasm32-unknown-unknown.zip",
                "target": "wasm32-unknown-unknown",
                "url": "https://agent2api.dev/api/plugins/community-plugins/download?repo=u%2Fscnet&tag=v0.1.0&asset=scnet-agent2api-0.1.0-wasm32-unknown-unknown.zip",
                "size": 1024
            }
        });
        let normalized = normalize_plugin_item(
            &item,
            "community_wasm",
            None,
            Some("Agent2API 社区"),
            crate::server::config::UpdateChannels { stable: true, beta: false },
        )
        .expect("should normalize");
        assert!(normalized["icon"].is_null());
        assert_eq!(
            normalized["iconSource"].as_str(),
            Some("https://cdn.agent2api.dev/agent2api/community-icons/scnet.svg")
        );
    }

    #[test]
    fn normalize_checks_provider_requires_and_per_release_compat_without_error_flag() {
        let item = json!({
            "id": "demo-provider",
            "name": "Demo Provider",
            "category": "agent",
            "protocol": 1,
            "abi": 1,
            "requires": ["http.v1"],
            "releases": [
                {
                    "version": "1.0.0",
                    "tag": "v1.0.0",
                    "requires": ["http.v1"],
                    "asset": {
                        "target": "wasm32-unknown-unknown",
                        "url": "https://example.com/demo-1.0.0.zip",
                        "size": 100
                    }
                },
                {
                    "version": "2.0.0",
                    "tag": "v2.0.0",
                    "requires": ["http.v1", "future.cap.v1"],
                    "minAppVersion": "3.9.0",
                    "asset": {
                        "target": "wasm32-unknown-unknown",
                        "url": "https://example.com/demo-2.0.0.zip",
                        "size": 100
                    }
                }
            ]
        });
        let channels = crate::server::config::UpdateChannels { stable: true, beta: false };
        let picked = super::super::normalize::normalize_plugin_item_for_version(
            &item, "custom_source", Some("s1"), Some("S1"), channels, "3.7.6",
        ).expect("normalize");
        assert_eq!(picked["version"], "1.0.0");
        assert_eq!(picked["hostCompatible"], true);
        assert_eq!(picked["error"], false);
        assert_eq!(picked["latestIncompatibleVersion"], "2.0.0");

        let only_new = json!({
            "id": "demo-new-only",
            "name": "Demo New Only",
            "category": "agent",
            "protocol": 1,
            "abi": 1,
            "requires": ["http.v1", "future.cap.v1"],
            "version": "2.0.0",
            "asset": {
                "target": "wasm32-unknown-unknown",
                "url": "https://example.com/demo-new-2.0.0.zip",
                "size": 100
            }
        });
        let incompat = super::super::normalize::normalize_plugin_item_for_version(
            &only_new, "custom_source", Some("s1"), Some("S1"), channels, "3.7.6",
        ).expect("normalize");
        assert_eq!(incompat["hostCompatible"], false);
        assert_eq!(incompat["upgradeAppRequired"], true);
        assert_eq!(incompat["error"], false);
        assert_eq!(incompat["missingCapabilities"], json!(["future.cap.v1"]));

        // 采集插件申请联网能力仍置 error: true 且 upgradeAppRequired: false
        let bad_col = json!({
            "id": "bad-collector",
            "name": "Bad Collector",
            "category": "local_collector",
            "protocol": 1,
            "abi": 1,
            "requires": ["collector.fs.v1", "http.v1"],
            "version": "1.0.0",
            "asset": {
                "target": "wasm32-unknown-unknown",
                "url": "https://example.com/bad-col.zip",
                "size": 100
            }
        });
        let bad = super::super::normalize::normalize_plugin_item_for_version(
            &bad_col, "custom_source", Some("s1"), Some("S1"), channels, "3.7.6",
        ).expect("normalize");
        assert_eq!(bad["error"], true);
        assert_eq!(bad["upgradeAppRequired"], false);
    }

    #[test]
    fn reapply_compatibility_clears_stale_upgrade_flag() {
        let mut plugins = vec![json!({
            "id": "demo-provider",
            "category": "agent",
            "protocol": 1,
            "abi": 1,
            "requires": ["http.v1"],
            "minAppVersion": "3.8.0",
            "hostCompatible": false,
            "upgradeAppRequired": true,
            "error": true,
            "reason": "当前软件版本（v3.7.0）过低，该插件需要主程序 v3.8.0 及以上版本，请先升级主程序"
        })];
        reapply_plugins_compatibility(&mut plugins, "3.8.0");
        assert_eq!(plugins[0]["hostCompatible"], true);
        assert_eq!(plugins[0]["upgradeAppRequired"], false);
        assert_eq!(plugins[0]["error"], false);
        assert!(plugins[0]["reason"].is_null());
    }
}
