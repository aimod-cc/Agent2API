//! 第三方目录条目规范化与安全校验（支持提供商、本机采集、定时任务三类插件）。

use serde_json::{json, Value};

use crate::server::core::{
    local_direct::manifest as collector_manifest,
    plugin_host::{packages::MAX_PACK_BYTES, wasm},
    task_plugins::types as task_types,
    update::{compare_versions, website, CURRENT_VERSION},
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

#[derive(Clone, Debug)]
struct ReleaseCandidate {
    version: String,
    tag: String,
    prerelease: bool,
    published_at: String,
    notes: String,
    page: String,
    asset: Value,
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: Vec<String>,
    min_app_version: Option<String>,
}

fn read_u32(value: Option<&Value>) -> Option<u32> {
    value.and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok())
}

fn read_requires(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(256)
                .collect()
        })
        .unwrap_or_default()
}

fn read_min_app(value: &Value) -> Option<String> {
    value
        .get("minAppVersion")
        .or_else(|| value.get("min_app_version"))
        .and_then(Value::as_str)
        .and_then(|raw| wasm::manifest::normalize_min_app_version(Some(raw)))
}

pub(super) fn evaluate_third_party_compat_for_version(
    current_version: &str,
    category: &str,
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: &[String],
    min_app_version: Option<&str>,
) -> wasm::manifest::HostCompatibility {
    let effective_protocol = protocol.filter(|ver| *ver > 0);
    match category {
        "local_collector" => {
            collector_manifest::check_collector_host_compatibility_for_version(
                current_version,
                effective_protocol,
                abi,
                requires,
                min_app_version,
            )
        }
        "scheduled_task" => {
            task_types::check_task_host_compatibility_for_version(current_version, min_app_version)
        }
        _ => wasm::manifest::check_host_compatibility_for_version(
            current_version,
            effective_protocol,
            abi,
            requires,
            min_app_version,
        ),
    }
}

fn collect_release_candidates(
    item: &Value,
    default_protocol: Option<u32>,
    default_abi: Option<u32>,
    default_requires: &[String],
    default_min_app: Option<&str>,
) -> Vec<ReleaseCandidate> {
    let mut candidates = Vec::new();
    let push_from = |obj: &Value, out: &mut Vec<ReleaseCandidate>| {
        let Some(version) = obj.get("version").and_then(Value::as_str) else { return };
        if compare_versions(version, version).is_none() {
            return;
        }
        let prerelease = obj.get("prerelease").and_then(Value::as_bool).unwrap_or(false)
            || version.contains('-');
        let Some(asset) = obj.get("asset").filter(|value| value.is_object()) else { return };
        let rel_requires = read_requires(obj.get("requires"));
        let requires = if !rel_requires.is_empty() {
            rel_requires
        } else {
            default_requires.to_vec()
        };
        let min_app_version = read_min_app(obj).or_else(|| default_min_app.map(str::to_string));
        out.push(ReleaseCandidate {
            version: version.to_string(),
            tag: obj.get("tag").and_then(Value::as_str).unwrap_or("").to_string(),
            prerelease,
            published_at: obj.get("publishedAt").and_then(Value::as_str).unwrap_or("").to_string(),
            notes: obj
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(8000)
                .collect::<String>(),
            page: obj.get("page").and_then(Value::as_str).unwrap_or("").to_string(),
            asset: asset.clone(),
            protocol: read_u32(obj.get("protocol")).or(default_protocol),
            abi: read_u32(obj.get("abi")).or(default_abi),
            requires,
            min_app_version,
        });
    };
    if let Some(releases) = item.get("releases").and_then(Value::as_array) {
        for rel in releases {
            push_from(rel, &mut candidates);
        }
    }
    if candidates.is_empty() {
        push_from(item, &mut candidates);
    }
    candidates
}

fn pick_release_for_channels(
    item: &Value,
    category: &str,
    default_protocol: Option<u32>,
    default_abi: Option<u32>,
    default_requires: &[String],
    default_min_app: Option<&str>,
    channels: crate::server::config::UpdateChannels,
    current_version: &str,
) -> Option<(ReleaseCandidate, wasm::manifest::HostCompatibility, Option<String>, Option<String>)> {
    let candidates = collect_release_candidates(
        item,
        default_protocol,
        default_abi,
        default_requires,
        default_min_app,
    );
    let mut best_compatible: Option<(ReleaseCandidate, wasm::manifest::HostCompatibility)> = None;
    let mut best_any: Option<(ReleaseCandidate, wasm::manifest::HostCompatibility)> = None;
    for candidate in candidates {
        if !channels.accepts(candidate.prerelease) {
            continue;
        }
        let compat = evaluate_third_party_compat_for_version(
            current_version,
            category,
            candidate.protocol,
            candidate.abi,
            &candidate.requires,
            candidate.min_app_version.as_deref(),
        );
        if best_any
            .as_ref()
            .is_none_or(|(prev, _)| compare_versions(&candidate.version, &prev.version) == Some(1))
        {
            best_any = Some((candidate.clone(), compat.clone()));
        }
        if compat.compatible
            && best_compatible
                .as_ref()
                .is_none_or(|(prev, _)| compare_versions(&candidate.version, &prev.version) == Some(1))
        {
            best_compatible = Some((candidate, compat));
        }
    }
    if let Some((compat_rel, compat)) = best_compatible {
        let (latest_incompat_ver, latest_incompat_reason) = match best_any {
            Some((any_rel, any_compat))
                if !any_compat.compatible
                    && compare_versions(&any_rel.version, &compat_rel.version) == Some(1) =>
            {
                (Some(any_rel.version), any_compat.reason)
            }
            _ => (None, None),
        };
        return Some((compat_rel, compat, latest_incompat_ver, latest_incompat_reason));
    }
    best_any.map(|(rel, compat)| (rel, compat, None, None))
}

pub(super) fn normalize_plugin_item(
    item: &Value,
    source_kind: &str,
    source_id: Option<&str>,
    source_name: Option<&str>,
    channels: crate::server::config::UpdateChannels,
) -> Option<Value> {
    normalize_plugin_item_for_version(item, source_kind, source_id, source_name, channels, CURRENT_VERSION)
}

pub(super) fn normalize_plugin_item_for_version(
    item: &Value,
    source_kind: &str,
    source_id: Option<&str>,
    source_name: Option<&str>,
    channels: crate::server::config::UpdateChannels,
    current_version: &str,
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
    let top_protocol = read_u32(item.get("protocol"));
    let top_abi = read_u32(item.get("abi"));
    let top_min_app = read_min_app(item);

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
    let funding_hidden = item.get("fundingHidden").and_then(Value::as_bool).unwrap_or(false);
    let funding = if funding_hidden {
        Vec::new()
    } else {
        super::funding::parse_funding_value(item.get("funding"))
    };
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
    let top_requires = read_requires(item.get("requires"));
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

    let picked = pick_release_for_channels(
        item,
        category,
        top_protocol,
        top_abi,
        &top_requires,
        top_min_app.as_deref(),
        channels,
        current_version,
    );
    let mut platforms = Vec::new();
    let (
        protocol,
        abi,
        requires,
        compat,
        latest_incompatible_version,
        latest_incompatible_reason,
        version,
        tag,
        prerelease,
        published_at,
        notes,
        page,
        mut error,
        mut reason,
    ) = if let Some((rel, compat, latest_incompat_ver, latest_incompat_reason)) = picked {
        let target = rel
            .asset
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or(expected_target);
        let url = rel.asset.get("url").and_then(Value::as_str).unwrap_or("");
        let size = rel.asset.get("size").and_then(Value::as_u64).unwrap_or(0);
        let sha256 = rel
            .asset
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
        let page_safe = (!rel.page.is_empty() && net::validate_public_https_url(&rel.page).is_ok())
            .then_some(rel.page)
            .or_else(|| homepage.clone())
            .unwrap_or_default();
        (
            rel.protocol.unwrap_or(1),
            rel.abi.unwrap_or(1),
            rel.requires,
            compat,
            latest_incompat_ver,
            latest_incompat_reason,
            Some(rel.version),
            rel.tag,
            rel.prerelease,
            rel.published_at,
            rel.notes,
            page_safe,
            false,
            None::<String>,
        )
    } else {
        let compat = evaluate_third_party_compat_for_version(
            current_version,
            category,
            top_protocol,
            top_abi,
            &top_requires,
            top_min_app.as_deref(),
        );
        (
            top_protocol.unwrap_or(1),
            top_abi.unwrap_or(1),
            top_requires,
            compat,
            None,
            None,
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

    // 兼容性问题走独立字段（不置 error: true，避免污染全局目录异常）；
    // 但本机采集插件声明联网能力或下载地址非法等安全违规仍置 error: true。
    match category {
        "local_collector" => {
            if !origins.is_empty() {
                error = true;
                reason = Some("本机采集插件禁止声明任何网络权限".to_string());
            } else if !compat.compatible && !compat.upgrade_app_required
                && compat.reason.as_deref().is_some_and(|r| r.contains("不允许申请能力"))
            {
                error = true;
                reason = compat.reason.clone();
            } else if version.is_some() && platforms.is_empty() {
                error = true;
                reason = Some("采集插件下载地址无效或体积超过 16 MiB 上限".to_string());
            } else if !compat.compatible {
                reason = compat.reason.clone();
            }
        }
        "scheduled_task" => {
            if version.is_some() && platforms.is_empty() {
                error = true;
                reason = Some("定时任务插件下载地址无效或体积超过 2 MiB 上限".to_string());
            } else if !compat.compatible {
                reason = compat.reason.clone();
            }
        }
        _ => {
            if version.is_some() && platforms.is_empty() {
                error = true;
                reason = Some("插件下载地址无效或缺少合规的沙箱安装包".to_string());
            } else if !compat.compatible {
                reason = compat.reason.clone();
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
        "minAppVersion": compat.min_app_version,
        "hostCompatible": compat.compatible,
        "upgradeAppRequired": compat.upgrade_app_required,
        "missingCapabilities": compat.missing_capabilities,
        "compatibilityReason": compat.reason,
        "latestIncompatibleVersion": latest_incompatible_version,
        "latestIncompatibleReason": latest_incompatible_reason,
        "providers": providers,
        "origins": origins,
        "requires": requires,
        "verified": item.get("verified").and_then(Value::as_bool).unwrap_or(false),
        "repository": repository,
        "homepage": homepage,
        "funding": funding,
        "fundingHidden": funding_hidden,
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
