//! 第三方沙箱插件两步安装：先下载校验并生成权限差异预览，再由用户确认落盘激活。

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::server::core::plugin_host::{
    install::{self, PackInstallSource, PackRegistry},
    operations,
    packages::{self, PreparedPack, MAX_PACK_BYTES},
    wasm,
};
use crate::server::core::update::compare_versions;
use crate::server::logging;

use super::{catalog, net, sources};

const STAGED_TTL_MS: i64 = 10 * 60_000;
const MAX_STAGED: usize = 8;

struct StagedInstall {
    created_at: i64,
    prepared: PreparedPack,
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

fn check_source_conflict(pack_id: &str, incoming: &PackInstallSource, version: &str) -> Result<Option<String>, String> {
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

pub async fn prepare(payload: &Value) -> Result<Value, String> {
    let source_kind = payload
        .get("sourceKind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let (
        bytes,
        expected_id,
        expected_version,
        expected_sha256,
        install_source,
        repository,
        source_label,
    ) = match source_kind {
        "community_wasm" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "缺少插件包标识".to_string())?;
            let mut snap = catalog::community_snapshot();
            let mut entry = snap["plugins"]
                .as_array()
                .and_then(|items| items.iter().find(|item| item["id"] == id))
                .cloned();
            if entry.is_none() {
                snap = catalog::refresh_community_wasm(true).await?;
                entry = snap["plugins"]
                    .as_array()
                    .and_then(|items| items.iter().find(|item| item["id"] == id))
                    .cloned();
            }
            let entry = entry.ok_or_else(|| format!("社区发现目录中找不到插件：{id}"))?;
            if entry["error"] == true {
                return Err(entry["reason"]
                    .as_str()
                    .unwrap_or("社区插件信息异常，暂不可安装")
                    .to_string());
            }
            let version = entry["version"]
                .as_str()
                .ok_or_else(|| "当前通道暂无可安装的版本".to_string())?
                .to_string();
            let repo = entry["repository"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let platform = entry["platforms"]
                .as_array()
                .and_then(|list| list.iter().find(|item| item["target"] == wasm::manifest::TARGET))
                .ok_or_else(|| "缺少合规的沙箱安装包".to_string())?;
            let url = platform["url"]
                .as_str()
                .ok_or_else(|| "缺少下载地址".to_string())?;
            let sha256 = platform["sha256"].as_str().map(str::to_string);
            let source = PackInstallSource::CommunityWasm {
                repository: repo.clone(),
            };
            check_source_conflict(id, &source, &version)?;
            let bytes = net::download_community_wasm_asset(url, MAX_PACK_BYTES).await?;
            (
                bytes,
                Some(id.to_string()),
                Some(version),
                sha256,
                source,
                (!repo.is_empty()).then_some(repo),
                "Agent2API 社区".to_string(),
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
            let mut entry = snap["plugins"]
                .as_array()
                .and_then(|items| items.iter().find(|item| item["id"] == id))
                .cloned();
            if entry.is_none() {
                snap = catalog::refresh_custom_source(&cfg, true).await?;
                entry = snap["plugins"]
                    .as_array()
                    .and_then(|items| items.iter().find(|item| item["id"] == id))
                    .cloned();
            }
            let entry = entry.ok_or_else(|| format!("该自定义插件源中找不到插件：{id}"))?;
            if entry["error"] == true {
                return Err(entry["reason"]
                    .as_str()
                    .unwrap_or("插件信息异常，暂不可安装")
                    .to_string());
            }
            let version = entry["version"]
                .as_str()
                .ok_or_else(|| "当前通道暂无可安装的版本".to_string())?
                .to_string();
            let platform = entry["platforms"]
                .as_array()
                .and_then(|list| list.iter().find(|item| item["target"] == wasm::manifest::TARGET))
                .ok_or_else(|| "缺少合规的沙箱安装包".to_string())?;
            let url = platform["url"]
                .as_str()
                .ok_or_else(|| "缺少下载地址".to_string())?;
            let sha256 = platform["sha256"].as_str().map(str::to_string);
            let source = PackInstallSource::CustomSource {
                source_id: cfg.id.clone(),
                source_name: cfg.name.clone(),
                catalog_url: cfg.url.clone(),
            };
            check_source_conflict(id, &source, &version)?;
            let (bytes, _) =
                net::fetch_public_bytes(url, "application/octet-stream", MAX_PACK_BYTES, 90_000)
                    .await?;
            (
                bytes,
                Some(id.to_string()),
                Some(version),
                sha256,
                source,
                entry["repository"].as_str().map(str::to_string),
                format!("自定义源 · {}", cfg.name),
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
            let source = PackInstallSource::GithubRepo {
                repository: repo.clone(),
            };
            let (bytes, _) =
                net::fetch_public_bytes(url, "application/octet-stream", MAX_PACK_BYTES, 90_000)
                    .await?;
            (
                bytes,
                None,
                None,
                sha256,
                source,
                Some(repo.clone()),
                format!("GitHub 仓库 · {repo}"),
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

    let previous_version = check_source_conflict(prepared.id(), &install_source, prepared.version())?;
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

    let preview_pack = json!({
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
        "repository": repository,
        "homepage": prepared.homepage().or_else(|| repository.as_ref().map(|repo| format!("https://github.com/{repo}"))),
    });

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

pub fn confirm(token: &str, expected_sha256: &str) -> Result<Value, String> {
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
    check_source_conflict(staged.prepared.id(), &staged.source, staged.prepared.version())?;
    let prepared = staged.prepared.with_source(staged.source);
    let operation = operations::start_prepared(prepared)?;
    Ok(json!({ "operation": operation }))
}
