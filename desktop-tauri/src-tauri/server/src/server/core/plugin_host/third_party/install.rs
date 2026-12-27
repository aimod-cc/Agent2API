//! 第三方沙箱插件两步安装：支持提供商、本机采集与定时任务三类插件的下载校验、权限差异预览与确认落盘。

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::server::core::{
    local_direct::manifest::{self as collector_manifest, AllowedRootSpec, PreparedCollectorZip},
    plugin_host::{
        install::{self, PackInstallSource, PackRegistry},
        operations,
        packages::{self, PreparedPack, MAX_PACK_BYTES},
        wasm,
    },
    task_plugins::{
        store as task_store,
        store_remote::{self as task_remote, PreparedTaskZip},
        types as task_types,
    },
    update::compare_versions,
};
use crate::server::logging;

use super::{catalog, net, sources};

const STAGED_TTL_MS: i64 = 10 * 60_000;
const MAX_STAGED: usize = 8;
const MAX_TASK_ZIP_BYTES: usize = 2 * 1024 * 1024;

enum PreparedThirdPartyPack {
    Provider(PreparedPack),
    Collector(PreparedCollectorZip),
    TaskScript(PreparedTaskZip),
}

impl PreparedThirdPartyPack {
    fn id(&self) -> &str {
        match self {
            Self::Provider(p) => p.id(),
            Self::Collector(c) => c.id(),
            Self::TaskScript(t) => t.id(),
        }
    }

    fn version(&self) -> &str {
        match self {
            Self::Provider(p) => p.version(),
            Self::Collector(c) => c.version(),
            Self::TaskScript(t) => t.version(),
        }
    }

    fn sha256(&self) -> &str {
        match self {
            Self::Provider(p) => p.sha256(),
            Self::Collector(c) => c.sha256(),
            Self::TaskScript(t) => t.sha256(),
        }
    }
}

struct StagedInstall {
    created_at: i64,
    prepared: PreparedThirdPartyPack,
    source: PackInstallSource,
}

fn staged_store() -> &'static Mutex<HashMap<String, StagedInstall>> {
    static STORE: OnceLock<Mutex<HashMap<String, StagedInstall>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn prune_expired(map: &mut HashMap<String, StagedInstall>, now: i64) {
    map.retain(|_, item| now.saturating_sub(item.created_at) < STAGED_TTL_MS);
    while map.len() >= MAX_STAGED {
        if let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, item)| item.created_at)
            .map(|(key, _)| key.clone())
        {
            map.remove(&oldest_key);
        } else {
            break;
        }
    }
}

fn new_token() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    let _ = SystemRandom::new().fill(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn check_provider_conflict(pack_id: &str, incoming: &PackInstallSource, version: &str) -> Result<Option<String>, String> {
    let registry = PackRegistry::load();
    let Some(previous) = registry.packs.iter().find(|pack| pack.id == pack_id) else {
        return Ok(None);
    };
    let existing = previous.effective_source();
    if matches!(existing, PackInstallSource::Official) {
        return Err("该插件已由官方来源安装，不能从第三方来源覆盖更新；如需更换来源请先卸载原插件".to_string());
    }
    if !matches!(existing, PackInstallSource::Local) && !existing.same_origin(incoming) {
        return Err("该插件已由其他来源安装，不能跨来源直接覆盖；如需更换来源请先卸载原插件".to_string());
    }
    if compare_versions(version, &previous.version) == Some(-1) {
        return Err(format!(
            "已安装更高版本（v{}），不能降级到 v{version}",
            previous.version
        ));
    }
    Ok(Some(previous.version.clone()))
}

fn check_conflict_by_category(
    category: &str,
    id: &str,
    incoming: &PackInstallSource,
    version: &str,
) -> Result<(), String> {
    match category {
        "local_collector" => {
            collector_manifest::check_source_conflict(id, None, incoming, Some(version))?;
        }
        "scheduled_task" => {
            task_remote::check_source_conflict(id, incoming, version)?;
        }
        _ => {
            check_provider_conflict(id, incoming, version)?;
        }
    }
    Ok(())
}

fn root_signature(spec: &AllowedRootSpec) -> String {
    format!(
        "{}:{}:{}:{}",
        spec.base,
        spec.env.as_deref().unwrap_or(""),
        spec.fallback_rel.as_deref().unwrap_or(""),
        spec.rel
    )
}

fn root_display_label(spec: &AllowedRootSpec) -> String {
    let base_prefix = match spec.base.as_str() {
        "home" => "~",
        "app_config" => "{app_config}",
        "app_data" => "{app_data}",
        "local_app_data" => "{local_app_data}",
        "env_or_home" => spec.env.as_deref().unwrap_or("~"),
        other => other,
    };
    let rel = if spec.rel.is_empty() {
        spec.fallback_rel.as_deref().unwrap_or("")
    } else {
        spec.rel.as_str()
    };
    let path = if rel.is_empty() {
        base_prefix.to_string()
    } else {
        format!("{base_prefix}/{rel}")
    };
    if spec.wsl {
        format!("{} ({path} · 含 WSL)", spec.label)
    } else {
        format!("{} ({path})", spec.label)
    }
}

fn find_catalog_entry<'a>(snap: &'a Value, id: &str, category_hint: Option<&str>) -> Option<&'a Value> {
    let items = snap["plugins"].as_array()?;
    if let Some(hint) = category_hint {
        if let Some(found) = items.iter().find(|item| {
            item["id"] == id
                && item["category"]
                    .as_str()
                    .is_some_and(|c| c == hint || (hint == "provider" && !matches!(c, "local_collector" | "scheduled_task")))
        }) {
            return Some(found);
        }
    }
    items.iter().find(|item| item["id"] == id)
}

struct CatalogDownloadSpec {
    category: String,
    version: String,
    repository: Option<String>,
    url: String,
    sha256: Option<String>,
    max_bytes: usize,
    release_notes: Option<String>,
    release_page: Option<String>,
    published_at: Option<String>,
    prerelease: bool,
}

fn non_empty_trimmed(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn resolve_catalog_download_spec(
    entry: &Value,
    default_error: &str,
) -> Result<CatalogDownloadSpec, String> {
    if entry["error"] == true {
        return Err(entry["reason"]
            .as_str()
            .unwrap_or(default_error)
            .to_string());
    }
    if entry["hostCompatible"] == false || entry["upgradeAppRequired"] == true {
        return Err(entry["compatibilityReason"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("当前软件版本过低，请先升级主程序后再安装")
            .to_string());
    }
    let category = entry["category"].as_str().unwrap_or("agent").to_string();
    let target_name = if category == "scheduled_task" {
        task_types::TASK_SCRIPT_TARGET
    } else {
        wasm::manifest::TARGET
    };
    let max_bytes = match category.as_str() {
        "scheduled_task" => MAX_TASK_ZIP_BYTES,
        "local_collector" => collector_manifest::MAX_COLLECTOR_ZIP_BYTES,
        _ => MAX_PACK_BYTES,
    };
    let version = entry["version"]
        .as_str()
        .ok_or_else(|| "当前通道暂无可安装的版本".to_string())?
        .to_string();
    let repository = entry["repository"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let platform = entry["platforms"]
        .as_array()
        .and_then(|list| list.iter().find(|item| item["target"] == target_name))
        .ok_or_else(|| "缺少合规的安装包".to_string())?;
    let url = platform["url"]
        .as_str()
        .ok_or_else(|| "缺少下载地址".to_string())?
        .to_string();
    let sha256 = platform["sha256"].as_str().map(str::to_string);
    let release_notes = non_empty_trimmed(entry.get("notes"));
    let release_page = non_empty_trimmed(entry.get("page"));
    let published_at = non_empty_trimmed(entry.get("publishedAt"));
    let prerelease = entry.get("prerelease").and_then(Value::as_bool).unwrap_or(false);
    Ok(CatalogDownloadSpec {
        category,
        version,
        repository,
        url,
        sha256,
        max_bytes,
        release_notes,
        release_page,
        published_at,
        prerelease,
    })
}

pub async fn prepare(payload: &Value) -> Result<Value, String> {
    let source_kind = payload
        .get("sourceKind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let category_hint = payload
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let (
        bytes,
        expected_id,
        expected_version,
        expected_sha256,
        expected_category,
        install_source,
        repository,
        source_label,
        release_notes,
        release_page,
        published_at,
        prerelease,
    ) = match source_kind {
        "community_wasm" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "缺少插件包标识".to_string())?;
            let mut snap = catalog::community_snapshot();
            let mut entry = find_catalog_entry(&snap, id, category_hint).cloned();
            if entry.is_none() {
                snap = catalog::refresh_community_wasm(true).await?;
                entry = find_catalog_entry(&snap, id, category_hint).cloned();
            }
            let entry = entry.ok_or_else(|| format!("社区发现目录中找不到插件：{id}"))?;
            let mut spec = resolve_catalog_download_spec(&entry, "社区插件信息异常，暂不可安装")?;
            let mut source = PackInstallSource::CommunityWasm {
                repository: spec.repository.clone().unwrap_or_default(),
            };
            check_conflict_by_category(&spec.category, id, &source, &spec.version)?;
            let bytes = match net::download_community_wasm_asset(&spec.url, spec.max_bytes).await {
                Ok(bytes) => bytes,
                Err(err) if err.is_not_found() => {
                    match catalog::refresh_community_wasm_direct().await {
                        Ok(fresh_snap) => {
                            if fresh_snap["enabled"] == false {
                                return Err("社区插件发现当前已关闭".to_string());
                            }
                            let Some(fresh_entry) = find_catalog_entry(&fresh_snap, id, category_hint) else {
                                return Err("该社区插件已下架或暂不可用，请刷新插件列表后查看".to_string());
                            };
                            let fresh_spec = resolve_catalog_download_spec(
                                fresh_entry,
                                "社区插件信息异常，暂不可安装",
                            )?;
                            if fresh_spec.url == spec.url {
                                return Err(err.message);
                            }
                            let fresh_source = PackInstallSource::CommunityWasm {
                                repository: fresh_spec.repository.clone().unwrap_or_default(),
                            };
                            check_conflict_by_category(
                                &fresh_spec.category,
                                id,
                                &fresh_source,
                                &fresh_spec.version,
                            )?;
                            let retried = net::download_community_wasm_asset(
                                &fresh_spec.url,
                                fresh_spec.max_bytes,
                            )
                            .await
                            .map_err(|retry_err| retry_err.message)?;
                            spec = fresh_spec;
                            source = fresh_source;
                            retried
                        }
                        Err(_) => return Err(err.message),
                    }
                }
                Err(err) => return Err(err.message),
            };
            (
                bytes,
                Some(id.to_string()),
                Some(spec.version),
                spec.sha256,
                Some(spec.category),
                source,
                spec.repository,
                "Agent2API 社区".to_string(),
                spec.release_notes,
                spec.release_page,
                spec.published_at,
                spec.prerelease,
            )
        }
        "custom_source" => {
            let source_id = payload
                .get("sourceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "缺少自定义插件源标识".to_string())?;
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "缺少插件包标识".to_string())?;
            let cfg = sources::find(source_id)
                .ok_or_else(|| "指定的自定义插件源不存在".to_string())?;
            if !cfg.enabled {
                return Err("该自定义插件源当前已停用".to_string());
            }
            let mut snap = catalog::custom_source_snapshot(source_id).unwrap_or(Value::Null);
            let mut entry = find_catalog_entry(&snap, id, category_hint).cloned();
            let mut refreshed = false;
            if entry.is_none() {
                refreshed = true;
                snap = catalog::refresh_custom_source(&cfg, true).await?;
                entry = find_catalog_entry(&snap, id, category_hint).cloned();
            }
            let entry = entry.ok_or_else(|| format!("该自定义插件源中找不到插件：{id}"))?;
            let mut spec = resolve_catalog_download_spec(&entry, "插件信息异常，暂不可安装")?;
            let source = PackInstallSource::CustomSource {
                source_id: cfg.id.clone(),
                source_name: cfg.name.clone(),
                catalog_url: cfg.url.clone(),
            };
            check_conflict_by_category(&spec.category, id, &source, &spec.version)?;
            let (bytes, _) = match net::fetch_public_bytes_checked(
                &spec.url,
                "application/octet-stream",
                spec.max_bytes,
                90_000,
            )
            .await
            {
                Ok(result) => result,
                Err(err) if err.is_not_found() && !refreshed => {
                    match catalog::refresh_custom_source(&cfg, true).await {
                        Ok(fresh_snap) => {
                            let Some(fresh_entry) = find_catalog_entry(&fresh_snap, id, category_hint) else {
                                return Err("该插件已从自定义源移除或暂不可用，请刷新插件列表后查看".to_string());
                            };
                            let fresh_spec = resolve_catalog_download_spec(
                                fresh_entry,
                                "插件信息异常，暂不可安装",
                            )?;
                            if fresh_spec.url == spec.url {
                                return Err(err.message);
                            }
                            check_conflict_by_category(
                                &fresh_spec.category,
                                id,
                                &source,
                                &fresh_spec.version,
                            )?;
                            let retried = net::fetch_public_bytes_checked(
                                &fresh_spec.url,
                                "application/octet-stream",
                                fresh_spec.max_bytes,
                                90_000,
                            )
                            .await
                            .map_err(|retry_err| retry_err.message)?;
                            spec = fresh_spec;
                            retried
                        }
                        Err(_) => return Err(err.message),
                    }
                }
                Err(err) => return Err(err.message),
            };
            (
                bytes,
                Some(id.to_string()),
                Some(spec.version),
                spec.sha256,
                Some(spec.category),
                source,
                spec.repository,
                format!("自定义源 · {}", cfg.name),
                spec.release_notes,
                spec.release_page,
                spec.published_at,
                spec.prerelease,
            )
        }
        "github_repo" => {
            let repo_input = payload
                .get("repository")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "请输入 GitHub 仓库地址（如 owner/repo）".to_string())?;
            let inspected = catalog::inspect_github_repo(repo_input).await?;
            let repo = inspected["repository"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let url = inspected["downloadUrl"]
                .as_str()
                .ok_or_else(|| "缺少 Release 安装包下载地址".to_string())?;
            let sha256 = inspected["sha256"].as_str().map(str::to_string);
            let max_bytes = if inspected["target"].as_str() == Some(task_types::TASK_SCRIPT_TARGET) {
                MAX_TASK_ZIP_BYTES
            } else {
                MAX_PACK_BYTES
            };
            let source = PackInstallSource::GithubRepo {
                repository: repo.clone(),
            };
            let (bytes, _) =
                net::fetch_public_bytes(url, "application/octet-stream", max_bytes, 90_000)
                    .await?;
            (
                bytes,
                None,
                None,
                sha256,
                None,
                source,
                Some(repo.clone()),
                format!("GitHub 仓库 · {repo}"),
                non_empty_trimmed(inspected.get("notes")),
                non_empty_trimmed(inspected.get("page")),
                non_empty_trimmed(inspected.get("publishedAt")),
                inspected.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
            )
        }
        _ => return Err("不支持的第三方插件来源类型".to_string()),
    };

    if let Some(expected) = expected_sha256.as_deref() {
        let actual = install::sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(expected) {
            return Err("下载到的插件包文件指纹（SHA-256）与目录记录不一致，已拒绝安装".to_string());
        }
    }

    let is_collector = collector_manifest::looks_like_collector_zip(&bytes);
    let is_task = !is_collector && task_remote::looks_like_task_plugin_zip(&bytes);

    if let Some(cat) = expected_category.as_deref() {
        let matches_cat = match cat {
            "local_collector" => is_collector,
            "scheduled_task" => is_task,
            _ => !is_collector && !is_task,
        };
        if !matches_cat {
            return Err("下载到的插件包类型与目录声明不匹配，已拒绝安装".to_string());
        }
    }

    let source_for_prepare = install_source.clone();
    let repo_clone = repository.clone();
    let (prepared, preview_pack) = if is_collector {
        let prepared = tokio::task::spawn_blocking(move || {
            collector_manifest::prepare_zip_bytes(
                &bytes,
                expected_id.as_deref(),
                expected_version.as_deref(),
                false,
            )
        })
        .await
        .map_err(|error| format!("采集插件校验任务中断：{error}"))??
        .with_source_info(source_for_prepare.clone());

        let previous_version = collector_manifest::check_source_conflict(
            prepared.id(),
            Some(prepared.collector_id()),
            &install_source,
            Some(prepared.version()),
        )?;
        let prev_pack = collector_manifest::find_by_pack_id(prepared.id());
        let (added_requires, added_roots) = if let Some(prev) = prev_pack {
            let prev_reqs: HashSet<&str> = prev.requires.iter().map(String::as_str).collect();
            let prev_roots: HashSet<String> = prev.allowed_roots.iter().map(root_signature).collect();
            let added_r: Vec<String> = prepared
                .requires()
                .iter()
                .filter(|cap| !prev_reqs.contains(cap.as_str()))
                .cloned()
                .collect();
            let added_d: Vec<String> = prepared
                .allowed_roots()
                .iter()
                .filter(|spec| !prev_roots.contains(&root_signature(spec)))
                .map(root_display_label)
                .collect();
            (added_r, added_d)
        } else {
            (Vec::new(), Vec::new())
        };
        let permissions_expanded = !added_requires.is_empty() || !added_roots.is_empty();
        let root_labels: Vec<String> = prepared.allowed_roots().iter().map(root_display_label).collect();
        let preview = json!({
            "kind": "local_collector",
            "id": prepared.id(),
            "collectorId": prepared.collector_id(),
            "name": prepared.name(),
            "version": prepared.version(),
            "description": prepared.description(),
            "signed": false,
            "sha256": prepared.sha256(),
            "previousVersion": previous_version,
            "providers": [],
            "origins": [],
            "requires": prepared.requires(),
            "allowedRoots": prepared.allowed_roots(),
            "allowedRootLabels": root_labels,
            "offlineOnly": true,
            "verified": false,
            "addedOrigins": [],
            "addedRequires": added_requires,
            "addedRoots": added_roots,
            "permissionsExpanded": permissions_expanded,
            "repository": repo_clone,
            "homepage": prepared.homepage().map(str::to_string).or_else(|| repo_clone.as_ref().map(|repo| format!("https://github.com/{repo}"))),
            "releaseNotes": release_notes,
            "releasePage": release_page,
            "publishedAt": published_at,
            "prerelease": prerelease,
        });
        (PreparedThirdPartyPack::Collector(prepared), preview)
    } else if is_task {
        let prepared = tokio::task::spawn_blocking(move || {
            task_remote::prepare_zip_bytes(
                &bytes,
                expected_id.as_deref(),
                expected_version.as_deref(),
            )
        })
        .await
        .map_err(|error| format!("定时任务插件校验任务中断：{error}"))??
        .with_source_info(source_for_prepare.clone());

        let previous_version = task_remote::check_source_conflict(
            prepared.id(),
            &install_source,
            prepared.version(),
        )?;
        let prev_plugin = task_store::get_plugin(prepared.id()).ok().flatten();
        let (added_domains, notify_added) = if let Some(prev) = prev_plugin {
            let prev_domains: HashSet<&str> = prev.domains.iter().map(String::as_str).collect();
            let added_d: Vec<String> = prepared
                .domains()
                .iter()
                .filter(|domain| !prev_domains.contains(domain.as_str()))
                .cloned()
                .collect();
            let added_n = prepared.declares_notify() && !prev.declares_notify;
            (added_d, added_n)
        } else {
            (Vec::new(), false)
        };
        let permissions_expanded = !added_domains.is_empty() || notify_added;
        let preview = json!({
            "kind": "scheduled_task",
            "id": prepared.id(),
            "name": prepared.name(),
            "version": prepared.version(),
            "description": prepared.description(),
            "signed": false,
            "sha256": prepared.sha256(),
            "previousVersion": previous_version,
            "providers": [],
            "origins": [],
            "requires": [],
            "domains": prepared.domains(),
            "declaresNotify": prepared.declares_notify(),
            "fieldsCount": prepared.fields_count(),
            "actionsCount": prepared.actions_count(),
            "statusFieldsCount": prepared.status_fields_count(),
            "addedOrigins": [],
            "addedRequires": [],
            "addedDomains": added_domains,
            "notifyAdded": notify_added,
            "permissionsExpanded": permissions_expanded,
            "verified": false,
            "repository": repo_clone,
            "homepage": prepared.homepage().map(str::to_string).or_else(|| repo_clone.as_ref().map(|repo| format!("https://github.com/{repo}"))),
            "releaseNotes": release_notes,
            "releasePage": release_page,
            "publishedAt": published_at,
            "prerelease": prerelease,
        });
        (PreparedThirdPartyPack::TaskScript(prepared), preview)
    } else {
        let prepared = tokio::task::spawn_blocking(move || {
            packages::prepare(
                &bytes,
                expected_id.as_deref(),
                expected_version.as_deref(),
                false,
            )
        })
        .await
        .map_err(|error| format!("插件校验任务中断：{error}"))??;

        let previous_version = check_provider_conflict(prepared.id(), &install_source, prepared.version())?;
        let (origins, requires, verified) = prepared.wasm_permissions();
        let previous_pack = crate::server::core::plugin_host::list_packs()
            .into_iter()
            .find(|pack| pack.id == prepared.id());
        let (added_origins, added_requires) = if let Some(prev) = previous_pack {
            let prev_origins: HashSet<&str> = prev.wasm_origins.iter().map(String::as_str).collect();
            let prev_requires: HashSet<&str> = prev.wasm_requires.iter().map(String::as_str).collect();
            let added_o: Vec<String> = origins
                .iter()
                .filter(|origin| !prev_origins.contains(origin.as_str()))
                .cloned()
                .collect();
            let added_r: Vec<String> = requires
                .iter()
                .filter(|cap| !prev_requires.contains(cap.as_str()))
                .cloned()
                .collect();
            (added_o, added_r)
        } else {
            (Vec::new(), Vec::new())
        };
        let permissions_expanded = !added_origins.is_empty() || !added_requires.is_empty();
        let preview = json!({
            "kind": "provider",
            "id": prepared.id(),
            "name": prepared.name(),
            "version": prepared.version(),
            "description": prepared.description(),
            "signed": prepared.signed(),
            "sha256": prepared.sha256(),
            "previousVersion": previous_version,
            "providers": prepared.providers(),
            "origins": origins,
            "requires": requires,
            "verified": verified,
            "addedOrigins": added_origins,
            "addedRequires": added_requires,
            "permissionsExpanded": permissions_expanded,
            "repository": repo_clone,
            "homepage": prepared.homepage().or_else(|| repo_clone.as_ref().map(|repo| format!("https://github.com/{repo}"))),
            "releaseNotes": release_notes,
            "releasePage": release_page,
            "publishedAt": published_at,
            "prerelease": prerelease,
        });
        (PreparedThirdPartyPack::Provider(prepared), preview)
    };

    let token = new_token();
    let now = logging::now_ms();
    {
        let mut store = staged_store()
            .lock()
            .map_err(|_| "插件预览缓存不可用".to_string())?;
        prune_expired(&mut store, now);
        store.insert(
            token.clone(),
            StagedInstall {
                created_at: now,
                prepared,
                source: install_source.clone(),
            },
        );
    }

    Ok(json!({
        "token": token,
        "source": install_source,
        "sourceLabel": source_label,
        "pack": preview_pack,
    }))
}

pub async fn confirm(token: &str, expected_sha256: &str) -> Result<Value, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("缺少确认凭证，请重新点击安装".to_string());
    }
    let staged = {
        let mut store = staged_store()
            .lock()
            .map_err(|_| "插件预览缓存不可用".to_string())?;
        prune_expired(&mut store, logging::now_ms());
        store.remove(token)
    }
    .ok_or_else(|| "安装预览已过期，请重新点击安装以再次确认".to_string())?;

    if !staged.prepared.sha256().eq_ignore_ascii_case(expected_sha256.trim()) {
        return Err("插件包校验指纹与预览不一致，已拒绝安装".to_string());
    }

    let id = staged.prepared.id().to_string();
    let version = staged.prepared.version().to_string();
    let source = staged.source;

    match staged.prepared {
        PreparedThirdPartyPack::Provider(prepared) => {
            check_provider_conflict(&id, &source, &version)?;
            let operation = operations::start_prepared(prepared.with_source(source))?;
            Ok(json!({ "kind": "provider", "operation": operation }))
        }
        PreparedThirdPartyPack::Collector(prepared) => {
            collector_manifest::check_source_conflict(&id, Some(prepared.collector_id()), &source, Some(&version))?;
            let saved = tokio::task::spawn_blocking(move || prepared.with_source_info(source).install())
                .await
                .map_err(|error| format!("采集插件安装任务中断：{error}"))??;
            Ok(json!({ "kind": "local_collector", "collectorPack": saved }))
        }
        PreparedThirdPartyPack::TaskScript(prepared) => {
            task_remote::check_source_conflict(&id, &source, &version)?;
            let saved = tokio::task::spawn_blocking(move || prepared.with_source_info(source).install())
                .await
                .map_err(|error| format!("定时任务插件安装任务中断：{error}"))??;
            Ok(json!({ "kind": "task_script", "taskPlugin": saved }))
        }
    }
}
