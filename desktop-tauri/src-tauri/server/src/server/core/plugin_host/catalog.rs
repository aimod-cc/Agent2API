//! 插件商店和更新检查共用官网目录与持久化缓存。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};
use futures::{stream, StreamExt};
use tokio::sync::Notify;

use super::{settings, update};
use crate::server::core::task_state::{self, Claim, ManualBackoff};
use crate::server::core::update::UpdateError;
use crate::server::logging;

const GATEWAY_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn key() -> String {
    key_for(settings::current().channels())
}

fn key_for(channels: crate::server::config::UpdateChannels) -> String {
    format!("pluginCatalog:{}:{}", update::INDEX_SOURCE, channels.key())
}

fn signal() -> &'static Notify {
    static SIGNAL: OnceLock<Notify> = OnceLock::new();
    SIGNAL.get_or_init(Notify::new)
}

pub fn wake() {
    signal().notify_one();
}

pub fn clear_cooldown() {
    for channel in ["stable", "beta", "both"] {
        let _ =
            task_state::clear_cooldown(&format!("pluginCatalog:{}:{channel}", update::INDEX_SOURCE));
    }
    wake();
}

pub fn invalidate_channel() {
    let _ = task_state::store_value(&key(), json!({ "plugins": [], "invalidated": true }));
}

pub fn schedule_now() {
    let _ = task_state::schedule_now(&key());
    wake();
}

pub fn reschedule(interval_ms: i64) {
    for channel in ["stable", "beta", "both"] {
        let _ = task_state::reschedule(
            &format!("pluginCatalog:{}:{channel}", update::INDEX_SOURCE),
            interval_ms,
        );
    }
    wake();
}

pub fn snapshot() -> Value {
    snapshot_for(settings::current().channels())
}

fn snapshot_for(channels: crate::server::config::UpdateChannels) -> Value {
    let state = task_state::read(&key_for(channels)).unwrap_or_default();
    snapshot_from_state(channels, &state)
}

pub fn snapshot_with_states(states: &HashMap<String, task_state::TaskState>) -> Value {
    let channels = settings::current().channels();
    let default = task_state::TaskState::default();
    let state = states.get(&key_for(channels)).unwrap_or(&default);
    snapshot_from_state(channels, state)
}

fn retain_wasm_platforms(item: &mut Value) {
    let expected = if item["category"].as_str() == Some("scheduled_task") {
        crate::server::core::task_plugins::types::TASK_SCRIPT_TARGET
    } else {
        super::wasm::manifest::TARGET
    };
    if let Some(platforms) = item["platforms"].as_array_mut() {
        let had_assets = !platforms.is_empty();
        platforms.retain(|platform| platform["target"] == expected);
        if had_assets && platforms.is_empty() && item["error"] != true {
            item["reason"] = json!(super::support::LEGACY_REASON);
        }
    }
}

fn evaluate_compatibility_for_version(
    current_version: &str,
    category: Option<&str>,
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: &[String],
    min_app_version: Option<&str>,
) -> super::wasm::manifest::HostCompatibility {
    let effective_protocol = protocol.filter(|ver| *ver > 0);
    match category {
        Some("local_collector") => {
            crate::server::core::local_direct::manifest::check_collector_host_compatibility_for_version(
                current_version,
                effective_protocol,
                abi,
                requires,
                min_app_version,
            )
        }
        Some("scheduled_task") => {
            crate::server::core::task_plugins::types::check_task_host_compatibility_for_version(
                current_version,
                min_app_version,
            )
        }
        _ => super::wasm::manifest::check_host_compatibility_for_version(
            current_version,
            effective_protocol,
            abi,
            requires,
            min_app_version,
        ),
    }
}

fn read_string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(256)
                .collect()
        })
        .unwrap_or_default()
}

fn apply_host_compatibility_for_version(item: &mut Value, current_version: &str) {
    let category = item["category"].as_str();
    let protocol = item
        .get("protocol")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let abi = item
        .get("abi")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let requires = read_string_list(item.get("requires"));
    let min_app = item
        .get("minAppVersion")
        .or_else(|| item.get("min_app_version"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let compat = evaluate_compatibility_for_version(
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
    // 兼容旧版缓存：若条目此前仅因版本/协议/能力不兼容被误置为 error: true，则实时纠偏，避免污染全局横幅。
    if item["error"] == true {
        let old_reason = item["reason"].as_str().unwrap_or("");
        if super::wasm::manifest::error_requires_app_upgrade(old_reason)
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
    // 主程序升级后，此前记录的 latestIncompatibleVersion 若在旧缓存中已满足当前主程序，交由下次刷新重新选举。
}

fn select_catalog_release(
    entry: &Value,
    id: &str,
    detail: &update::PluginDetail,
    channels: crate::server::config::UpdateChannels,
    current_version: &str,
) -> Result<Option<(update::ReleaseAssets, super::wasm::manifest::HostCompatibility, Option<String>, Option<String>)>, UpdateError> {
    let category = entry["category"].as_str();
    let fallback_abi = entry
        .get("abi")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let fallback_requires = read_string_list(entry.get("requires"));
    let fallback_min_app = entry
        .get("minAppVersion")
        .or_else(|| entry.get("min_app_version"))
        .and_then(Value::as_str)
        .and_then(|s| super::wasm::manifest::normalize_min_app_version(Some(s)));
    let proto_opt = (detail.protocol > 0).then_some(detail.protocol);

    let enrich = |mut assets: update::ReleaseAssets| {
        if assets.abi.is_none() {
            assets.abi = fallback_abi;
        }
        if assets.requires.is_empty() && !fallback_requires.is_empty() {
            assets.requires = fallback_requires.clone();
        }
        if assets.min_app_version.is_none() {
            assets.min_app_version = fallback_min_app.clone();
        }
        let compat = evaluate_compatibility_for_version(
            current_version,
            category,
            proto_opt,
            assets.abi,
            &assets.requires,
            assets.min_app_version.as_deref(),
        );
        (assets, compat)
    };

    if let Some(items) = entry["releases"].as_array() {
        let mut best_compatible: Option<(update::ReleaseAssets, super::wasm::manifest::HostCompatibility)> = None;
        let mut best_any: Option<(update::ReleaseAssets, super::wasm::manifest::HostCompatibility)> = None;
        let mut parse_error: Option<UpdateError> = None;
        for release in items {
            if release.is_null() { continue; }
            let mut assets = match update::pick_release_assets(release, id, Some(detail)) {
                Some(assets) => assets,
                None => {
                    parse_error = Some(UpdateError::new("官网插件版本或附件格式无效"));
                    continue;
                }
            };
            if !channels.accepts(assets.prerelease) { continue; }
            if let Err(error) = update::validate_release_urls(release, &assets, id) {
                parse_error = Some(error);
                continue;
            }
            assets.require_signed = true;
            let (enriched, compat) = enrich(assets);
            if best_any.as_ref().is_none_or(|(best, _)| {
                crate::server::core::update::compare_versions(&enriched.version, &best.version) == Some(1)
            }) {
                best_any = Some((enriched.clone(), compat.clone()));
            }
            if compat.compatible
                && best_compatible.as_ref().is_none_or(|(best, _)| {
                    crate::server::core::update::compare_versions(&enriched.version, &best.version) == Some(1)
                })
            {
                best_compatible = Some((enriched, compat));
            }
        }
        if let Some((compat_rel, compat)) = best_compatible {
            let (latest_incompat_ver, latest_incompat_reason) = match best_any {
                Some((any_rel, any_compat))
                    if !any_compat.compatible
                        && crate::server::core::update::compare_versions(&any_rel.version, &compat_rel.version) == Some(1) =>
                {
                    (Some(any_rel.version), any_compat.reason)
                }
                _ => (None, None),
            };
            return Ok(Some((compat_rel, compat, latest_incompat_ver, latest_incompat_reason)));
        }
        if let Some((any_rel, any_compat)) = best_any {
            return Ok(Some((any_rel, any_compat, None, None)));
        }
        if let Some(error) = parse_error {
            return Err(error);
        }
        return Ok(None);
    }

    let release = &entry["release"];
    if release.is_null() {
        return Ok(None);
    }
    let mut assets = update::pick_release_assets(release, id, Some(detail))
        .ok_or_else(|| UpdateError::new("官网插件版本或附件格式无效"))?;
    update::validate_release_urls(release, &assets, id)?;
    if !channels.accepts(assets.prerelease) {
        return Err(UpdateError::new("官网插件版本不属于当前通道"));
    }
    assets.require_signed = true;
    let (enriched, compat) = enrich(assets);
    Ok(Some((enriched, compat, None, None)))
}

fn snapshot_from_state(channels: crate::server::config::UpdateChannels, state: &task_state::TaskState) -> Value {
    let mut result = state
        .value
        .clone()
        .unwrap_or_else(|| json!({ "plugins": [] }));
    let invalidated = result["invalidated"] == true || result.get("channels") != Some(&json!(channels));
    if invalidated {
        result["plugins"] = json!([]);
    }
    if let Some(object) = result.as_object_mut() {
        object.remove("gatewayVersion");
    }
    result["channels"] = json!(channels);
    if let Some(items) = result["plugins"].as_array_mut() {
        for item in items.iter_mut() {
            retain_wasm_platforms(item);
            apply_host_compatibility_for_version(item, GATEWAY_VERSION);
            if let Some(object) = item.as_object_mut() {
                object.remove("official");
                if let Some(Value::String(name)) = object.get_mut("name") {
                    *name = super::pack_view::display_name(name).to_string();
                }
                if let Some(Value::String(icon)) = object.get_mut("icon") {
                    *icon = super::icon_store::shrink_data_uri(icon);
                }
            }
        }
        items.sort_by(|left, right| left["order"].as_u64().unwrap_or(100).cmp(&right["order"].as_u64().unwrap_or(100))
            .then_with(|| left["id"].as_str().cmp(&right["id"].as_str())));
    }
    let stale = state.last_error.is_some() || invalidated;
    result["checked"] = json!(state.last_success_at > 0 && !invalidated);
    result["checkedAt"] = json!(state.last_success_at);
    result["lastAttemptAt"] = json!(state.last_attempt_at);
    result["retryAt"] = json!(state.retry_at);
    result["checking"] = json!(state.running());
    result["stale"] = json!(stale);
    result["current"] = json!(super::host_target());
    result["reason"] = json!(state.last_error);
    result["error"] = json!(state.last_error.is_some());
    result["available"] = json!(result["plugins"]
        .as_array()
        .is_some_and(|items| !items.is_empty()));
    let failure = result["plugins"].as_array().and_then(|items| items.iter().find(|item| item["error"] == true)).cloned();
    if let Some(failure) = failure.filter(|_| !stale) {
        result["error"] = json!(true);
        result["reason"] = failure.get("reason").cloned().unwrap_or(Value::Null);
    }
    result
}

pub(crate) fn claim_refresh(
    manual: bool,
) -> Result<(String, crate::server::config::UpdateChannels, Claim), String> {
    let settings = settings::current();
    let channels = settings.channels();
    let channel_key = key_for(channels);
    let interval = settings.interval * 60_000;
    let backoff = if manual { ManualBackoff::Bypass } else { ManualBackoff::Respect };
    let claim = task_state::claim(&channel_key, interval, manual, backoff, 0)?;
    Ok((channel_key, channels, claim))
}

fn channel_label(channels: crate::server::config::UpdateChannels) -> &'static str {
    match (channels.stable, channels.beta) {
        (true, true) => "正式版 + beta 版",
        (false, true) => "仅 beta 版",
        _ => "仅正式版",
    }
}

pub(crate) async fn run_claimed_refresh(
    channel_key: String,
    channels: crate::server::config::UpdateChannels,
    manual: bool,
    guard: task_state::RunGuard,
    recorder: Option<crate::server::core::maintenance::storage::Recorder>,
) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let outcome = fetch_catalog(channels).await;
    let current_settings = settings::current();
    let interval = current_settings.interval * 60_000;
    if channel_key != key() {
        drop(guard);
        schedule_now();
        if let Some(recorder) = recorder {
            let raw = json!({
                "provider": "pluginCatalog",
                "providerLabel": "官网社区插件目录",
                "accountName": channel_label(channels),
                "status": "skipped",
                "changeLabel": "已切换通道",
                "message": "更新通道已切换，即将按新通道重新检查",
                "durationMs": started.elapsed().as_millis().min(i64::MAX as u128) as i64,
            });
            let item = crate::server::core::maintenance::types::item(&raw, 0, &HashMap::new());
            let _ = recorder.finish(vec![item], None);
        }
        return Ok(snapshot());
    }
    match outcome {
        Ok(mut value) => {
            value["channels"] = json!(channels);
            value["gatewayVersion"] = json!(GATEWAY_VERSION);
            let _ = task_state::store_value(&channel_key, value.clone());
            let upgrades = if !manual && current_settings.auto_check && current_settings.auto_update {
                apply_automatic_tracked(&value, channels).await
            } else {
                HashMap::new()
            };
            let partial = value["plugins"].as_array().is_some_and(|items| items.iter().any(|item| item["error"] == true));
            let summary = if partial { "插件列表已刷新，部分版本查询失败" } else { "插件检查完成" };
            guard.finish(true, summary.to_string(), Some(value.clone()), 0, interval)?;
            if let Some(recorder) = recorder {
                finish_maintenance_success(recorder, &value, channels, current_settings.auto_update, manual, &upgrades, started);
            }
            Ok(snapshot())
        }
        Err(error) => {
            let value = task_state::read(&channel_key)?.value.filter(Value::is_object)
                .unwrap_or_else(|| json!({ "plugins": [] }));
            let state = guard.finish(false, error.message.clone(), Some(value), 0, interval)?;
            if let Some(recorder) = recorder {
                let raw = json!({
                    "provider": "pluginCatalog",
                    "providerLabel": "官网社区插件目录",
                    "accountName": channel_label(channels),
                    "status": "failed",
                    "changeLabel": "检查失败",
                    "message": error.message,
                    "retryAt": state.retry_at,
                    "durationMs": started.elapsed().as_millis().min(i64::MAX as u128) as i64,
                });
                let item = crate::server::core::maintenance::types::item(&raw, 0, &HashMap::new());
                let _ = recorder.finish(vec![item], None);
            }
            Err(error.message)
        }
    }
}

pub async fn refresh(manual: bool) -> Result<Value, String> {
    let (channel_key, channels, claim) = claim_refresh(manual)?;
    let guard = match claim {
        Claim::Acquired(guard) => guard,
        Claim::Deferred(mut state) => {
            let started = logging::now_ms();
            while state.running() && logging::now_ms() - started < 75_000 {
                tokio::time::sleep(Duration::from_millis(200)).await;
                state = task_state::read(&channel_key)?;
            }
            if state.running() { return Err(update::waiting_message(&state)); }
            if state.last_run_at > 0 { return Ok(snapshot()); }
            return Err(update::waiting_message(&state));
        }
    };
    let recorder = crate::server::core::maintenance::storage::Recorder::start(
        crate::server::core::maintenance::PLUGIN_CATALOG,
        if manual { "manual" } else { "automatic" },
        None,
    )
    .ok();
    run_claimed_refresh(channel_key, channels, manual, guard, recorder).await
}

async fn fetch_catalog(channels: crate::server::config::UpdateChannels) -> Result<Value, UpdateError> {
    let fallback_url = format!("{}/catalog?stable={}&beta={}", update::INDEX_SOURCE, u8::from(channels.stable), u8::from(channels.beta));
    let response = crate::server::core::update::website::fetch_json_with_fallback(
        crate::server::core::update::website::CDN_PLUGIN_CATALOG_URL,
        &fallback_url,
        30_000,
    ).await?;
    if !response.status.is_success() || response.value["schema"] != 1 {
        return Err(UpdateError::new("官网插件目录暂不可用"));
    }
    let entries = response.value["plugins"].as_array().filter(|items| items.len() <= 200)
        .ok_or_else(|| UpdateError::new("官网插件目录格式无效"))?;
    let cached = snapshot_for(channels);
    let mut icons = HashMap::new();
    let icon_jobs: Vec<_> = entries.iter().filter_map(|entry| {
        let id = entry["id"].as_str()?;
        let icon = entry["icon"].as_str().unwrap_or("");
        let old = cached["plugins"].as_array().and_then(|items| items.iter().find(|item| item["id"] == id));
        (old.is_none_or(|item| item["iconSource"] != entry["icon"] || item["icon"].is_null()))
            .then(|| (id.to_string(), icon.to_string()))
    }).collect();
    let mut fetched = stream::iter(icon_jobs.into_iter().map(|(id, icon)| async move {
        (id, update::read_store_icon(&icon).await)
    })).buffer_unordered(6);
    while let Some((id, icon)) = fetched.next().await { icons.insert(id, json!(icon)); }
    let current = super::host_target();
    let mut plugins = Vec::new();
    for entry in entries {
        let Some(id) = entry["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 64
            && id.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')) else { continue; };
        let text = |key: &str| entry[key].as_str().unwrap_or("");
        let detail = update::PluginDetail {
            protocol: entry["detail"]["protocol"].as_u64().unwrap_or(0) as u32,
            repo: entry["detail"]["release"]["repo"].as_str().unwrap_or("").to_string(),
            tag_template: entry["detail"]["release"]["tag"].as_str().unwrap_or("v{version}").to_string(),
            asset_template: entry["detail"]["release"]["asset"].as_str().unwrap_or("{id}-{version}-{target}.zip").to_string(),
            homepage: entry["detail"]["homepage"].as_str().unwrap_or("").to_string(),
            require_signed: true,
        };
        let repo = &detail.repo;
        let old = cached["plugins"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["id"] == id));
        let icon = old
            .and_then(|item| item.get("icon"))
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| Value::Null);
        let icon = icons.remove(id).unwrap_or(icon);
        let icon = match icon {
            Value::String(raw) => Value::String(super::icon_store::shrink_data_uri(&raw)),
            other => other,
        };
        let downloads = entry["downloads"].as_u64().unwrap_or(0);
        let mut value = json!({
            "id": id, "name": super::pack_view::display_name(text("name")), "description": text("description"),
            "order": entry["order"], "category": entry["category"],
            "downloads": downloads,
            "providers": entry.get("providers").cloned().unwrap_or_else(|| json!([])),
            "repository": repo,
            "homepage": detail.homepage,
            "protocol": detail.protocol, "icon": icon, "iconSource": entry["icon"],
            "requireSigned": true,
            "version": Value::Null, "page": Value::Null, "notes": "", "prerelease": false,
            "platforms": [], "error": false, "reason": Value::Null,
        });
        let selected = select_catalog_release(entry, id, &detail, channels, GATEWAY_VERSION);
        match selected {
            Ok(Some((release, compat, latest_incompatible_version, latest_incompatible_reason))) => {
                let require_signed = value["requireSigned"] == true || release.require_signed;
                value["requireSigned"] = json!(require_signed);
                value["version"] = json!(release.version);
                value["page"] = json!(release.page);
                value["notes"] = json!(release.notes);
                value["publishedAt"] = json!(release.published_at);
                value["prerelease"] = json!(release.prerelease);
                value["abi"] = json!(release.abi);
                value["requires"] = json!(release.requires);
                value["minAppVersion"] = json!(compat.min_app_version);
                value["hostCompatible"] = json!(compat.compatible);
                value["upgradeAppRequired"] = json!(compat.upgrade_app_required);
                value["missingCapabilities"] = json!(compat.missing_capabilities);
                value["compatibilityReason"] = json!(compat.reason);
                if let Some(ver) = latest_incompatible_version {
                    value["latestIncompatibleVersion"] = json!(ver);
                }
                if let Some(reason) = latest_incompatible_reason {
                    value["latestIncompatibleReason"] = json!(reason);
                }
                let digests = release.digests.clone();
                value["platforms"] = json!(release.platforms.into_iter().map(|(target, url, size)| {
                    let digest = digests.get(&url).cloned();
                    json!({ "current": target == current || target == super::wasm::manifest::TARGET, "target": target, "url": url, "size": size, "requireSigned": true, "sha256": digest })
                }).collect::<Vec<_>>());
                if !compat.compatible {
                    // 不兼容绝不置 error: true，避免污染全局目录异常横幅。
                    value["error"] = json!(false);
                    value["reason"] = json!(compat.reason);
                }
            }
            Ok(None) => value["reason"] = json!("当前通道暂无可安装的版本"),
            Err(error) => {
                // 失败保留上次发行版，但必须标明不是本轮取得的新结果。
                if let Some(old) = old {
                    for field in [
                        "version",
                        "page",
                        "notes",
                        "publishedAt",
                        "prerelease",
                        "platforms",
                        "abi",
                        "requires",
                        "minAppVersion",
                    ] {
                        if let Some(previous) = old.get(field) {
                            value[field] = previous.clone();
                        }
                    }
                }
                value["error"] = json!(true);
                value["reason"] = json!(error.message);
            }
        }
        retain_wasm_platforms(&mut value);
        value["checkedAt"] = json!(logging::now_ms());
        plugins.push(value);
    }
    plugins.sort_by(|left, right| left["order"].as_u64().unwrap_or(100).cmp(&right["order"].as_u64().unwrap_or(100))
        .then_with(|| left["id"].as_str().cmp(&right["id"].as_str())));
    Ok(json!({ "plugins": plugins }))
}

pub fn updates() -> Value {
    let catalog = snapshot();
    updates_with_packs(&super::list_packs(), &catalog)
}

pub fn updates_with_packs(packs: &[super::PackSummary], catalog: &Value) -> Value {
    let items = catalog["plugins"].as_array();
    let updates: Vec<Value> = packs.iter().map(|pack| {
        let entry = items.and_then(|items| items.iter().find(|entry| entry["id"] == pack.id));
        let platform = entry.and_then(|entry| entry["platforms"].as_array())
            .and_then(|items| items.iter().find(|item| item["target"] == super::wasm::manifest::TARGET));
        let version = entry.and_then(|item| item["version"].as_str());
        let host_compatible = entry.and_then(|item| item["hostCompatible"].as_bool()).unwrap_or(true);
        let upgrade_app_required = entry.and_then(|item| item["upgradeAppRequired"].as_bool()).unwrap_or(false);
        let missing_capabilities = entry.and_then(|item| item.get("missingCapabilities")).cloned().unwrap_or_else(|| json!([]));
        let compatibility_reason = entry.and_then(|item| item["compatibilityReason"].as_str()).map(str::to_string);
        let min_app_version = entry.and_then(|item| item["minAppVersion"].as_str()).map(str::to_string);
        let latest_incompatible_version = entry.and_then(|item| item["latestIncompatibleVersion"].as_str()).map(str::to_string);
        let supported = pack.support_state == super::PackSupportState::Supported;
        let incompatible = !host_compatible || upgrade_app_required;
        let available = supported && !incompatible && version.is_some_and(|version| {
            crate::server::core::update::compare_versions(version, &pack.version) == Some(1)
        }) && platform.is_some();
        let catalog_error = catalog["stale"] == true;
        let item_error = entry.and_then(|item| item["error"].as_bool()).unwrap_or(false);
        let error = if incompatible { catalog_error } else { item_error || catalog_error };
        let failure = if catalog_error { catalog }
            else { entry.filter(|item| item["error"] == true).unwrap_or(catalog) };
        json!({
            "id": pack.id, "current": pack.version, "latest": version,
            "available": available, "checked": catalog["checked"], "checkedAt": catalog["checkedAt"],
            "notes": entry.map(|entry| &entry["notes"]), "page": entry.map(|entry| &entry["page"]),
            "publishedAt": entry.map(|entry| &entry["publishedAt"]),
            "prerelease": entry.map(|entry| entry["prerelease"] == true).unwrap_or(false),
            "asset": platform, "error": error, "catalogError": catalog_error,
            "hostCompatible": host_compatible,
            "upgradeAppRequired": upgrade_app_required,
            "missingCapabilities": missing_capabilities,
            "minAppVersion": min_app_version,
            "compatibilityReason": compatibility_reason,
            "latestIncompatibleVersion": latest_incompatible_version,
            "reason": if !supported { Some(super::support::LEGACY_REASON.to_string()) }
            else if incompatible {
                compatibility_reason.or_else(|| Some("当前软件版本过低，请先升级主程序".to_string()))
            } else if error {
                failure["reason"].as_str().map(str::to_string)
            } else if entry.is_none() && catalog["checked"] == true {
                Some("插件不在官网目录中，暂无可用更新".to_string())
            } else if available { None }
            else if catalog["checked"] != true { Some("尚未检查更新".to_string()) }
            else if version.is_none() || platform.is_none() { Some("当前通道暂无可安装的版本".to_string()) }
            else { Some("已经是最新版本".to_string()) },
        })
    }).collect();
    json!({ "updates": updates, "checkedAt": catalog["checkedAt"],
        "checking": catalog["checking"], "error": catalog["error"], "reason": catalog["reason"] })
}

fn maintenance_entry_status(
    pack: &super::PackSummary,
    entry: Option<&Value>,
    upgrade_outcome: Option<&Result<String, String>>,
    auto_update: bool,
    manual: bool,
) -> (&'static str, String, String, Option<String>) {
    let platform = entry
        .and_then(|item| item["platforms"].as_array())
        .and_then(|list| list.iter().find(|item| item["target"] == super::wasm::manifest::TARGET));
    let latest = entry.and_then(|item| item["version"].as_str());
    let latest_incompatible = entry.and_then(|item| item["latestIncompatibleVersion"].as_str());
    let host_compatible = entry.and_then(|item| item["hostCompatible"].as_bool()).unwrap_or(true);
    let upgrade_app_required = entry.and_then(|item| item["upgradeAppRequired"].as_bool()).unwrap_or(false);
    let compat_reason = entry
        .and_then(|item| item["compatibilityReason"].as_str())
        .or_else(|| entry.and_then(|item| item["latestIncompatibleReason"].as_str()));
    let supported = pack.support_state == super::PackSupportState::Supported;
    let has_higher_compatible = latest.is_some_and(|version| {
        crate::server::core::update::compare_versions(version, &pack.version) == Some(1)
    });
    let has_higher_incompatible = latest_incompatible.is_some_and(|version| {
        crate::server::core::update::compare_versions(version, &pack.version) == Some(1)
    });
    let available = supported && host_compatible && !upgrade_app_required && has_higher_compatible && platform.is_some();

    match upgrade_outcome {
        Some(Ok(version)) => (
            "refreshed",
            format!("已升至 v{version}"),
            format!("已自动更新到 v{version}"),
            Some(version.clone()),
        ),
        Some(Err(error)) => (
            "failed",
            "自动更新失败".to_string(),
            format!("自动更新失败：{error}"),
            latest.map(str::to_string),
        ),
        None if !supported => (
            "skipped",
            "已停止支持".to_string(),
            super::support::LEGACY_REASON.to_string(),
            latest.map(str::to_string),
        ),
        None if (upgrade_app_required || !host_compatible) && (has_higher_compatible || has_higher_incompatible) => (
            "skipped",
            "需升级主程序".to_string(),
            compat_reason
                .unwrap_or("发现新版本，但当前主程序版本过低，请先升级主程序")
                .to_string(),
            latest_incompatible.or(latest).map(str::to_string),
        ),
        None if has_higher_incompatible && !available => (
            "skipped",
            "需升级主程序".to_string(),
            compat_reason
                .unwrap_or("发现新版本，但需要升级主程序后方可安装")
                .to_string(),
            latest_incompatible.map(str::to_string),
        ),
        None if entry.is_some_and(|item| item["error"] == true) => (
            "failed",
            "信息异常".to_string(),
            entry.and_then(|item| item["reason"].as_str()).unwrap_or("插件更新检查失败").to_string(),
            latest.map(str::to_string),
        ),
        None if available => {
            let next = latest.unwrap_or("");
            let reason = if manual {
                "发现新版本，手动检查不自动升级"
            } else if !auto_update {
                "发现新版本，未开启自动更新"
            } else if !pack.enabled {
                "发现新版本，插件当前已停用"
            } else if !pack.signed {
                "发现新版本，未签名插件需手动更新"
            } else {
                "发现新版本，可前往插件页更新"
            };
            ("skipped", format!("可更新 v{next}"), reason.to_string(), Some(next.to_string()))
        }
        None if entry.is_none() => (
            "skipped",
            "未在目录中".to_string(),
            "插件不在官网目录中，暂无可用更新".to_string(),
            None,
        ),
        None if !host_compatible || upgrade_app_required => (
            "skipped",
            "需升级主程序".to_string(),
            compat_reason
                .unwrap_or("当前主程序版本过低，请先升级主程序")
                .to_string(),
            latest.map(str::to_string),
        ),
        None => (
            "skipped",
            "已是最新".to_string(),
            "已经是最新版本".to_string(),
            latest.map(str::to_string),
        ),
    }
}

fn finish_maintenance_success(
    recorder: crate::server::core::maintenance::storage::Recorder,
    catalog: &Value,
    channels: crate::server::config::UpdateChannels,
    auto_update: bool,
    manual: bool,
    upgrades: &HashMap<String, Result<String, String>>,
    started: std::time::Instant,
) {
    let packs = super::list_packs();
    let entries = catalog["plugins"].as_array();
    let total_plugins = entries.map(Vec::len).unwrap_or(0);
    let empty_snapshots = HashMap::new();
    let items: Vec<_> = packs
        .iter()
        .enumerate()
        .map(|(index, pack)| {
            let entry = entries.and_then(|list| list.iter().find(|item| item["id"] == pack.id));
            let display = super::pack_view::display_name(&pack.name);
            let (status, change_label, message, latest_version) =
                maintenance_entry_status(pack, entry, upgrades.get(&pack.id), auto_update, manual);
            let raw = json!({
                "provider": pack.id,
                "providerLabel": display,
                "accountName": format!("v{}", pack.version),
                "status": status,
                "message": message,
                "currentVersion": format!("v{}", pack.version),
                "latestVersion": latest_version.map(|v| format!("v{v}")),
                "changeLabel": change_label,
            });
            crate::server::core::maintenance::types::item(&raw, index, &empty_snapshots)
        })
        .collect();
    let partial = entries.is_some_and(|list| list.iter().any(|item| item["error"] == true));
    let meta_raw = json!({
        "provider": "pluginCatalog",
        "providerLabel": "官网社区插件目录",
        "accountName": channel_label(channels),
        "status": "refreshed",
        "count": total_plugins as u64,
        "message": if partial {
            format!("目录已刷新（{total_plugins} 个插件），部分条目存在异常")
        } else {
            format!("目录已刷新（共 {total_plugins} 个插件）")
        },
        "durationMs": started.elapsed().as_millis().min(i64::MAX as u128) as i64,
    });
    let metadata = crate::server::core::maintenance::types::item(&meta_raw, 0, &empty_snapshots);
    let _ = recorder.finish(items, Some(metadata));
}

async fn apply_automatic_tracked(
    catalog: &Value,
    channels: crate::server::config::UpdateChannels,
) -> HashMap<String, Result<String, String>> {
    let mut outcomes = HashMap::new();
    let Some(items) = catalog["plugins"].as_array() else {
        return outcomes;
    };
    for entry in items {
        let settings = settings::current();
        if !settings.auto_check || !settings.auto_update || settings.channels() != channels {
            return outcomes;
        }
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        if entry["error"] == true
            || entry["hostCompatible"] == false
            || entry["upgradeAppRequired"] == true
            || super::operations::active(id)
            || entry["version"].as_str().is_none()
        {
            continue;
        }
        if entry["category"].as_str() == Some("scheduled_task") {
            let should_update = crate::server::core::task_plugins::store::get_plugin(id)
                .ok()
                .flatten()
                .is_some_and(|pack| {
                    pack.enabled
                        && pack.signed
                        && matches!(pack.effective_source(), super::install::PackInstallSource::Official)
                        && entry["version"].as_str().is_some_and(|version| {
                            crate::server::core::update::compare_versions(version, &pack.version) == Some(1)
                        })
                });
            if should_update {
                let version = entry["version"].as_str().unwrap_or("").to_string();
                let outcome = match crate::server::core::task_plugins::store_remote::install_from_store(id).await {
                    Ok(_) => Ok(version),
                    Err(error) => Err(error),
                };
                outcomes.insert(id.to_string(), outcome);
            }
            continue;
        }
        if entry["protocol"].as_u64().is_some_and(|protocol| {
            protocol != agent2api_provider_protocol::PROTOCOL_VERSION as u64
        }) {
            continue;
        }
        let packs = super::list_packs();
        let installed = packs.iter().find(|pack| pack.id == id);
        let should_update = installed.is_some_and(|pack| {
            pack.support_state == super::PackSupportState::Supported
                && pack.enabled
                && pack.signed
                && matches!(pack.source, super::install::PackInstallSource::Official)
                && entry["version"].as_str().is_some_and(|version| {
                    crate::server::core::update::compare_versions(version, &pack.version) == Some(1)
                })
        });
        if !should_update {
            continue;
        }
        let target = super::host_target();
        let Some(asset) = entry["platforms"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["target"] == super::wasm::manifest::TARGET))
        else {
            continue;
        };
        let version = entry["version"].as_str().unwrap_or("").to_string();
        match super::operations::start_cached_with_wait(id, "update", &target, &version, asset, true) {
            Ok((_, handle)) => {
                let outcome = match handle.await {
                    Ok(Ok(value)) => match value["hostError"].as_str() {
                        Some(host_err) if !host_err.is_empty() => Err(host_err.to_string()),
                        _ => Ok(version),
                    },
                    Ok(Err(error)) => Err(error),
                    Err(error) => Err(format!("自动更新任务中断：{error}")),
                };
                outcomes.insert(id.to_string(), outcome);
            }
            Err(error) => {
                logging::verbose("[Plugin]", &format!("自动处理 {id}：{error}"));
                outcomes.insert(id.to_string(), Err(error));
            }
        }
    }
    outcomes
}

/// 主程序升级后首次启动时，若存在因接口不兼容而无法加载的已启用插件，
/// 立即排期检查插件目录（开启自动更新时会直接升级到兼容版本），避免等到下一轮周期。
fn schedule_for_incompatible_packs() {
    if !settings::current().auto_check {
        return;
    }
    let incompatible: Vec<_> = super::list_packs()
        .into_iter()
        .filter(|pack| {
            pack.enabled
                && pack.support_state == super::PackSupportState::Supported
                && pack.update_required
        })
        .collect();
    if incompatible.is_empty() {
        return;
    }
    let state = task_state::read(&key()).unwrap_or_default();
    let checked_on_current_gateway = state
        .value
        .as_ref()
        .and_then(|value| value["gatewayVersion"].as_str())
        == Some(GATEWAY_VERSION);
    if checked_on_current_gateway {
        return;
    }
    logging::log(
        "[Plugin]",
        &format!(
            "检测到 {} 个已启用插件与当前软件版本不兼容，立即检查插件更新",
            incompatible.len()
        ),
    );
    schedule_now();
    for pack in &incompatible {
        super::third_party::catalog::schedule_now_for_source(&pack.source);
    }
}

pub fn spawn() {
    crate::spawn_task(async move {
        reschedule(settings::current().interval * 60_000);
        schedule_for_incompatible_packs();
        loop {
            let settings = settings::current();
            let state = task_state::read(&key()).unwrap_or_default();
            let network_enabled = settings.auto_check;
            if network_enabled && !state.running() && logging::now_ms() >= state.due_at() {
                if let Err(error) = refresh(false).await {
                    logging::verbose("[Plugin]", &format!("插件自动检查：{error}"));
                }
                super::third_party::catalog::refresh_all(false).await;
            }
            tokio::select! {
                _ = signal().notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(10)) => {},
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_detail() -> update::PluginDetail {
        update::PluginDetail {
            protocol: agent2api_provider_protocol::PROTOCOL_VERSION,
            repo: "Agent2Builder/agent2api-providers-releases".into(),
            tag_template: "v{version}".into(),
            asset_template: "{id}-{version}-{target}.zip".into(),
            homepage: "https://agent2api.dev".into(),
            require_signed: true,
        }
    }

    fn release_item(version: &str, min_app: Option<&str>, requires: &[&str]) -> Value {
        let mut obj = json!({
            "tag_name": format!("v{version}"),
            "prerelease": false,
            "assets": [{
                "name": format!("demo-pack-{version}-wasm32-unknown-unknown.zip"),
                "browser_download_url": format!(
                    "https://cdn.agent2api.dev/agent2api/plugins/demo-pack/v{version}/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/demo-pack-{version}-wasm32-unknown-unknown.zip"
                ),
                "size": 100
            }]
        });
        if let Some(min) = min_app {
            obj["minAppVersion"] = json!(min);
        }
        if !requires.is_empty() {
            obj["requires"] = json!(requires);
        }
        obj
    }

    fn make_pack(version: &str) -> super::super::PackSummary {
        super::super::PackSummary {
            id: "demo-pack".into(),
            name: "Demo".into(),
            description: None,
            version: version.into(),
            support_state: super::super::PackSupportState::Supported,
            required_version: None,
            update_required: false,
            upgrade_app_required: false,
            compatibility_error: None,
            unavailable_reason: None,
            enabled: true,
            signed: true,
            installed_at: 0,
            providers: Vec::new(),
            host: None,
            startup: None,
            provider_category: super::super::ProviderCategory::Agent,
            entry_present: true,
            protocol: 1,
            homepage: None,
            funding: Vec::new(),
            icon: None,
            source: super::super::install::PackInstallSource::Official,
            wasm_origins: Vec::new(),
            wasm_requires: Vec::new(),
            ui: Vec::new(),
        }
    }

    #[test]
    fn selects_highest_compatible_release_and_records_latest_incompatible() {
        let entry = json!({
            "id": "demo-pack",
            "category": "agent",
            "releases": [
                release_item("1.0.0", Some("3.7.0"), &["http.v1"]),
                release_item("2.0.0", Some("3.8.0"), &["http.v1", "future.cap.v1"]),
            ]
        });
        let channels = crate::server::config::UpdateChannels { stable: true, beta: false };
        let (selected, compat, latest_incompat, _) =
            select_catalog_release(&entry, "demo-pack", &sample_detail(), channels, "3.7.6")
                .expect("ok")
                .expect("some");
        assert_eq!(selected.version, "1.0.0");
        assert!(compat.compatible);
        assert_eq!(latest_incompat.as_deref(), Some("2.0.0"));
    }

    #[test]
    fn selects_latest_when_all_releases_incompatible_without_error_flag() {
        let entry = json!({
            "id": "demo-pack",
            "category": "agent",
            "releases": [
                release_item("2.0.0", Some("3.8.0"), &["http.v1"]),
                release_item("2.1.0", Some("3.9.0"), &["future.cap.v1"]),
            ]
        });
        let channels = crate::server::config::UpdateChannels { stable: true, beta: false };
        let (selected, compat, latest_incompat, _) =
            select_catalog_release(&entry, "demo-pack", &sample_detail(), channels, "3.7.6")
                .expect("ok")
                .expect("some");
        assert_eq!(selected.version, "2.1.0");
        assert!(!compat.compatible);
        assert!(compat.upgrade_app_required);
        assert!(latest_incompat.is_none());
    }

    #[test]
    fn snapshot_recomputes_compatibility_against_current_version() {
        let channels = crate::server::config::UpdateChannels { stable: true, beta: false };
        let mut state = task_state::TaskState::default();
        state.last_success_at = 1000;
        state.value = Some(json!({
            "channels": channels,
            "plugins": [{
                "id": "demo-pack",
                "name": "Demo",
                "category": "agent",
                "protocol": 1,
                "abi": 1,
                "requires": ["http.v1"],
                "minAppVersion": "3.7.0",
                "hostCompatible": false,
                "upgradeAppRequired": true,
                "compatibilityReason": "旧缓存提示：请先升级主程序",
                "error": true,
                "reason": "旧缓存提示：请先升级主程序",
                "platforms": []
            }]
        }));
        let snap = snapshot_from_state(channels, &state);
        assert_eq!(snap["error"], false);
        assert_eq!(snap["plugins"][0]["hostCompatible"], true);
        assert_eq!(snap["plugins"][0]["upgradeAppRequired"], false);
        assert_eq!(snap["plugins"][0]["error"], false);
    }

    #[test]
    fn updates_and_maintenance_treat_app_upgrade_as_skipped_not_error() {
        let catalog = json!({
            "checked": true,
            "checkedAt": 100,
            "stale": false,
            "plugins": [{
                "id": "demo-pack",
                "version": "2.0.0",
                "hostCompatible": false,
                "upgradeAppRequired": true,
                "missingCapabilities": ["future.cap.v1"],
                "minAppVersion": "3.9.0",
                "compatibilityReason": "当前软件版本过低，请先升级主程序",
                "error": false,
                "platforms": [{ "target": "wasm32-unknown-unknown", "url": "https://example.com/a.zip", "size": 1 }]
            }]
        });
        let pack = make_pack("1.0.0");
        let updates = updates_with_packs(&[pack.clone()], &catalog);
        let item = &updates["updates"][0];
        assert_eq!(item["available"], false);
        assert_eq!(item["error"], false);
        assert_eq!(item["upgradeAppRequired"], true);
        assert_eq!(item["minAppVersion"], "3.9.0");

        let (status, label, _, _) =
            maintenance_entry_status(&pack, catalog["plugins"].as_array().and_then(|l| l.first()), None, true, false);
        assert_eq!(status, "skipped");
        assert_eq!(label, "需升级主程序");
    }
}
