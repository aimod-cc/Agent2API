use std::sync::{atomic::{AtomicU64, Ordering}, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use super::storage::Registry;
use crate::server::core::account_store::plugin_accounts;
use crate::server::core::plugin_host;

fn state() -> &'static Mutex<Value> {
    static STATE: OnceLock<Mutex<Value>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(json!({ "active": false })))
}

pub fn operation() -> Value {
    state()
        .lock()
        .map(|value| value.clone())
        .unwrap_or(Value::Null)
}

pub fn stage(stage: &str, message: &str) {
    if let Ok(mut value) = state().lock() {
        value["stage"] = json!(stage);
        value["message"] = json!(message);
        value["received"] = json!(0);
    }
}

pub fn download_progress(received: usize) {
    if let Ok(mut value) = state().lock() {
        value["received"] = json!(received);
    }
}

pub(super) fn begin(action: &str, target: Value) -> Result<(), String> {
    let mut value = state().lock().map_err(|_| "脚本插件任务不可用")?;
    if value["active"] == true {
        return Err("已有脚本插件任务正在执行".into());
    }
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let started_at = crate::server::logging::now_ms();
    let operation_id = format!("{}-{}-{}", std::process::id(), started_at, SEQUENCE.fetch_add(1, Ordering::Relaxed));
    *value = json!({ "active": true, "action": action, "target": target, "stage": "starting", "received": 0,
        "operationId": operation_id, "startedAt": started_at, "error": null });
    Ok(())
}

pub(super) fn finished(result: Result<(), String>) {
    super::icons::wake(false);
    if let Ok(mut value) = state().lock() {
        value["active"] = json!(false);
        value["updatedAt"] = json!(crate::server::logging::now_ms());
        value["stage"] = json!(if result.is_ok() { "done" } else { "failed" });
        value["error"] = json!(result.err());
    }
}

pub fn dismiss_error(operation_id: Option<&str>) -> Result<Value, String> {
    let mut value = state().lock().map_err(|_| "脚本插件任务不可用")?;
    if value["active"] == true {
        return Ok(value.clone());
    }
    if let Some(expected) = operation_id.filter(|id| !id.is_empty()) {
        if value["operationId"].as_str() != Some(expected) {
            return Ok(value.clone());
        }
    }
    if value.get("error").is_some_and(|error| !error.is_null()) || value["stage"] == "failed" {
        value["error"] = Value::Null;
        if value["stage"] == "failed" {
            value["stage"] = json!("");
        }
        value["updatedAt"] = json!(crate::server::logging::now_ms());
    }
    Ok(value.clone())
}

fn allow_catalog_fallback(
    expected_id: Option<&str>,
    packages: &[super::storage::Package],
    source: &super::source::InstallSource,
) -> bool {
    expected_id.is_none()
        && !match source {
            super::source::InstallSource::Github { repository, .. } => packages.iter().any(|package| {
                matches!(
                    &package.source,
                    Some(super::storage::PackageSource::Github { repository: installed, .. })
                        if installed.eq_ignore_ascii_case(repository)
                )
            }),
            _ => false,
        }
}

async fn activate_installed_package(
    mut package: super::storage::Package,
    executable: std::path::PathBuf,
    expected_id: Option<&str>,
) -> Result<super::storage::Package, String> {
    super::dependencies::install(&package, &executable).await?;
    if expected_id.is_some_and(|id| id != package.id) {
        return Err("下载的脚本插件包名与待更新插件不一致，未替换原插件".into());
    }
    if let Ok(mut value) = state().lock() {
        value["target"]["id"] = json!(package.id);
        value["target"]["name"] = json!(package.name);
        value["target"]["version"] = json!(package.version);
    }
    let before = super::storage::read()?;
    let mut after = before.clone();
    if let Some(db) = super::identities::shared_db() {
        if let Some(accounts) = super::identities::account_providers(&db) {
            super::identities::prune_unused(&mut after, &accounts);
        }
    }
    if let Some(previous) = after.packages.iter_mut().find(|item| item.id == package.id) {
        package.enabled = previous.enabled;
        package.installed_at = previous.installed_at;
        package.providers = previous.providers.clone();
        package.options = previous.options.clone();
        package.provider_options = previous.provider_options.clone();
        package.settings_schema = previous.settings_schema.clone();
        package.provider_aliases = previous.provider_aliases.clone();
        package.disabled_providers = previous.disabled_providers.clone();
        *previous = package.clone();
    } else {
        if let Some(aliases) = after.identities.get(&package.id) {
            package.provider_aliases = aliases.clone();
            package.providers = aliases.values().cloned().collect();
        }
        if after.packages.len() >= 64 {
            return Err("最多安装 64 个脚本插件".into());
        }
        after.packages.push(package.clone());
    }
    switch(before, after, executable, None).await?;
    Ok(package)
}

fn sanitize_archive_filename(raw: &str) -> String {
    let base = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(180)
        .collect::<String>();
    if base.is_empty() {
        "plugin.tgz".to_string()
    } else {
        base
    }
}

pub fn preview_archive(bytes: &[u8]) -> Result<Value, String> {
    super::packages::preview_archive(bytes)
}

pub fn install_archive(
    bytes: Vec<u8>,
    filename: String,
    trusted: bool,
    expected_id: Option<String>,
    expected_name: Option<String>,
    expected_version: Option<String>,
    expected_sha256: Option<String>,
) -> Result<Value, String> {
    use sha2::{Digest, Sha256};
    if !trusted {
        return Err("安装脚本插件前必须确认信任来源；脚本并非操作系统沙箱".into());
    }
    if bytes.is_empty() || bytes.len() > super::packages::MAX_PACKAGE_BYTES {
        return Err(format!(
            "脚本插件包必须为非空且不超过 {} MiB 的 .tgz / .tar.gz / .tar 压缩包",
            super::packages::MAX_PACKAGE_BYTES / (1024 * 1024)
        ));
    }
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    if expected_sha256
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_some_and(|expected| !expected.eq_ignore_ascii_case(&sha256))
    {
        return Err("脚本插件压缩包与预览时的内容不同，请重新选择文件".into());
    }
    let clean_name = sanitize_archive_filename(&filename);
    let before_registry = super::storage::read()?;
    let existing = expected_id.as_deref().and_then(|id| {
        before_registry
            .packages
            .iter()
            .find(|package| package.id == id)
    });
    let mut target = json!({
        "source": format!("upload:{clean_name}"),
        "name": expected_name.as_deref().unwrap_or(&clean_name),
        "version": expected_version.as_deref().unwrap_or(""),
    });
    if let Some(id) = expected_id.as_deref().filter(|id| !id.is_empty()) {
        target["id"] = json!(id);
    }
    begin(if existing.is_some() { "update" } else { "install" }, target)?;
    let expected_manifest = expected_name
        .filter(|name| !name.is_empty())
        .zip(expected_version.filter(|ver| !ver.is_empty()));
    crate::spawn_task(async move {
        let result = async {
            let executable = super::bun::ensure().await?;
            stage("package", "正在解包并校验上传的脚本插件");
            let source = super::storage::PackageSource::Uploaded {
                filename: clean_name,
                sha256,
            };
            let package = super::packages::store_archive(bytes, expected_manifest, Some(source)).await?;
            let package = activate_installed_package(package, executable, expected_id.as_deref()).await?;
            Ok(package)
        }
        .await;
        let finish_result = match result {
            Ok(package) => {
                super::updates::record_installed(&package, true).await;
                Ok(())
            }
            Err(error) => Err(error),
        };
        finished(finish_result);
    });
    Ok(operation())
}

pub fn install(
    name: String, version: String, trusted: bool, expected_id: Option<String>,
) -> Result<Value, String> {
    if !trusted {
        return Err("安装脚本插件前必须确认信任来源；脚本并非操作系统沙箱".into());
    }
    let source = super::source::InstallSource::parse(&name, &version)?;
    let before_registry = super::storage::read()?;
    let existing = if let Some(id) = &expected_id {
        Some(
            before_registry
                .packages
                .iter()
                .find(|package| &package.id == id)
                .ok_or("待更新的脚本插件不存在")?,
        )
    } else {
        None
    };
    let allow_fallback = allow_catalog_fallback(expected_id.as_deref(), &before_registry.packages, &source);
    let mut target = match &source {
        super::source::InstallSource::Local { path } => json!({ "source": format!("file:{}", path.display()) }),
        super::source::InstallSource::Npm { name, version } => json!({
            "id": super::packages::package_id(name), "name": name, "source": name, "version": version,
        }),
        super::source::InstallSource::Magpie { name, version } => json!({
            "id": super::packages::package_id(name), "name": name, "source": format!("magpie:{name}"), "version": version,
        }),
        super::source::InstallSource::Github { repository, reference } => json!({
            "source": format!("github:{repository}"), "version": reference,
        }),
    };
    if let Some(existing) = existing {
        target["id"] = json!(existing.id);
        if target.get("name").and_then(Value::as_str).is_none_or(str::is_empty) {
            target["name"] = json!(existing.name);
        }
    }
    begin(if existing.is_some() { "update" } else { "install" }, target)?;
    crate::spawn_task(async move {
        let result = async {
            let executable = super::bun::ensure().await?;
            let (package, installed_latest) = source.download(allow_fallback).await?;
            let package = activate_installed_package(package, executable, expected_id.as_deref()).await?;
            Ok((package, installed_latest))
        }
        .await;
        let finish_result = match result {
            Ok((package, installed_latest)) => {
                super::updates::record_installed(&package, installed_latest).await;
                Ok(())
            }
            Err(error) => Err(error),
        };
        finished(finish_result);
    });
    Ok(operation())
}

pub fn change(
    id: String,
    action: String,
    enabled: Option<bool>,
    provider: Option<String>,
) -> Result<Value, String> {
    let before = super::storage::read()?;
    let mut after = before.clone();
    let package = after
        .packages
        .iter_mut()
        .find(|package| package.id == id)
        .ok_or("脚本插件不存在")?;
    let mut target = json!({ "id": package.id, "name": package.name, "version": package.version });
    if let Some(flag) = enabled {
        target["enabled"] = json!(flag);
    }
    if let Some(ref provider_id) = provider {
        target["provider"] = json!(provider_id);
    }
    match action.as_str() {
        "reload" => {
            if !package.enabled { return Err("插件已停用，请先启用后再重新加载".into()); }
        }
        "enable" => {
            package.enabled = enabled.ok_or("缺少启停状态")?;
            if let Some(provider_id) = package.single_provider_id().map(str::to_string) {
                package.disabled_providers.retain(|id| id != &provider_id);
            }
        }
        "checkin" => return Err("签到及附带任务已默认允许，请在签到中心管理执行计划".into()),
        "provider" => {
            let provider = provider
                .filter(|provider| package.providers.contains(provider))
                .ok_or("提供商不属于该脚本插件")?;
            let enabled = enabled.ok_or("缺少启停状态")?;
            package.disabled_providers.retain(|id| id != &provider);
            if package.single_provider_id() == Some(provider.as_str()) {
                package.enabled = enabled;
            } else if !enabled {
                package.disabled_providers.push(provider);
            }
        }
        "remove" => {
            let aliases = if package.provider_aliases.is_empty() {
                package.providers.iter().map(|id| (id.clone(), id.clone())).collect()
            } else { package.provider_aliases.clone() };
            if !aliases.is_empty() { after.identities.insert(id.clone(), aliases); }
            after.packages.retain(|package| package.id != id);
        },
        _ => return Err("未知的脚本插件操作".into()),
    }
    let remove_id = (action == "remove").then(|| id.clone());
    begin(&action, target)?;
    crate::spawn_task(async move {
        let result = async {
            let executable = if after.packages.iter().any(|package| package.enabled) {
                super::bun::ensure().await?
            } else {
                std::path::PathBuf::new()
            };
            switch(before, after, executable, (action == "reload").then_some(id.as_str())).await
        }
        .await;
        if result.is_ok() {
            if let Some(id) = remove_id {
                super::updates::remove_entry(&id).await;
            }
        }
        finished(result);
    });
    Ok(operation())
}

pub fn bind_alias(id: String, original: String, alias: String) -> Result<Value, String> {
    let before = super::storage::read()?;
    let db = super::identities::shared_db().ok_or("账号库尚未就绪")?;
    let active_accounts =
        super::identities::account_providers(&db).ok_or("无法读取账号提供商列表")?;
    let reserved_native = super::identities::native_reserved_ids();
    let mut after = before.clone();
    super::identities::bind_alias_in_registry(
        &mut after,
        &id,
        &original,
        &alias,
        &active_accounts,
        &reserved_native,
    )?;
    let package = after
        .packages
        .iter()
        .find(|package| package.id == id)
        .ok_or("脚本插件不存在")?;
    let target = json!({ "id": package.id, "name": package.name, "version": package.version });
    begin("bind_alias", target)?;
    crate::spawn_task(async move {
        let result = async {
            let executable = if after.packages.iter().any(|package| package.enabled) {
                super::bun::ensure().await?
            } else {
                std::path::PathBuf::new()
            };
            switch(before, after, executable, None).await
        }
        .await;
        finished(result);
    });
    Ok(operation())
}

/// 切换 Bun 运行环境后，平滑重启已启用的脚本插件宿主以立即生效。
pub(super) fn reload_runtime() -> Result<Value, String> {
    let before = super::storage::read()?;
    if !before.packages.iter().any(|package| package.enabled) {
        return Ok(operation());
    }
    let after = before.clone();
    begin("runtime", json!({}))?;
    crate::spawn_task(async move {
        let result = async {
            let executable = super::bun::ensure().await?;
            switch(before, after, executable, None).await
        }
        .await;
        finished(result);
    });
    Ok(operation())
}

/// 云同步下载或整库恢复后对齐脚本插件身份映射；若已安装插件需要切换提供商标识，则平滑重载脚本宿主。
pub async fn reconcile_after_restore(db: &crate::server::db::Db) -> Result<bool, String> {
    let _mutation = plugin_host::operations::mutation_guard().await;
    let Some(active_accounts) = super::identities::account_providers(db) else {
        return Ok(false);
    };
    let before = super::storage::read()?;
    let mut after = before.clone();
    let mut outcome = match super::identities::load_from_db(db) {
        Some(synced) => super::identities::apply_synced(&mut after, &synced, &active_accounts),
        None => super::identities::ReconcileOutcome {
            changed: super::identities::prune_unused(&mut after, &active_accounts),
            needs_reload: false,
        },
    };
    if !outcome.needs_reload && super::runtime::host().is_some() {
        let mismatch = after
            .packages
            .iter()
            .filter(|package| package.enabled)
            .any(|package| {
                package.providers.iter().any(|provider| {
                    super::runtime::package_for_provider(provider).as_deref()
                        != Some(package.id.as_str())
                })
            });
        if mismatch {
            outcome.needs_reload = true;
        }
    }
    if !outcome.changed && !outcome.needs_reload {
        return Ok(false);
    }
    if !outcome.needs_reload {
        super::storage::save(&after)?;
        return Ok(false);
    }
    if plugin_accounts::shared().is_none() {
        super::storage::save(&after)?;
        return Ok(false);
    }
    let executable = if after.packages.iter().any(|package| package.enabled) {
        super::bun::ensure().await?
    } else {
        std::path::PathBuf::new()
    };
    switch_locked(before, after, executable, None, false).await?;
    Ok(true)
}

pub(super) async fn switch(
    before: Registry,
    after: Registry,
    executable: std::path::PathBuf,
    retry: Option<&str>,
) -> Result<(), String> {
    let _mutation = plugin_host::operations::mutation_guard().await;
    switch_locked(before, after, executable, retry, true).await
}

async fn switch_locked(
    mut before: Registry,
    mut after: Registry,
    executable: std::path::PathBuf,
    retry: Option<&str>,
    sync_db: bool,
) -> Result<(), String> {
    let store = plugin_accounts::shared().ok_or("账号库尚未就绪")?;
    if let Some(id) = retry {
        let current = super::storage::read()?;
        if !current.packages.iter().any(|package| package.id == id && package.enabled) {
            return Err("插件已停用或移除，未重新加载".into());
        }
        if plugin_host::startup::status(id).is_some_and(|status| status.phase.pending()) {
            return Err("插件仍在加载，请等待当前启动完成".into());
        }
        if plugin_host::startup::status(id).is_some_and(|status| status.phase == plugin_host::startup::Phase::Ready) {
            return Ok(());
        }
        before = current.clone();
        after = current;
    }
    let current = super::storage::read()?;
    if serde_json::to_value(&current).map_err(|error| error.to_string())? != serde_json::to_value(&before).map_err(|error| error.to_string())? {
        return Err("插件配置已被其他操作修改，请重新操作".into());
    }
    if let Some(db) = store.database() {
        if let Some(accounts) = super::identities::account_providers(db) {
            super::identities::prune_unused(&mut after, &accounts);
        }
    }
    let mut ids = super::runtime::all_ids(&before);
    ids.extend(super::runtime::all_ids(&after));
    let hosts: Vec<_> = super::runtime::host().into_iter().collect();
    stage("waiting", "等待脚本插件的在途请求和登录完成");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    let guard = loop {
        if let Some(guard) = plugin_host::registry::SwitchGuard::begin(&hosts, ids.clone()) {
            break guard;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("脚本插件仍有在途任务，未中断请求；请稍后重试".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    // 切换保护已经取得；在停止、发现新清单或任何登记发布之前关闭已知旧归属。
    super::runtime::revoke_ownership_sources(&before);
    super::runtime::revoke_ownership_sources(&after);
    let before_ids = ids.clone();
    stage("loading", "正在加载脚本插件");
    let old_executable = hosts.first().map(|host| host.options.exe.clone());
    plugin_host::runtime::shutdown_packs(&[super::HOST_ID.to_string()]).await?;
    super::transport::clear();
    guard.clear_adapters();
    let result = async {
        let prepared = super::runtime::prepare(&store, &mut after, executable).await?;
        if let Some(failed) = after
            .packages
            .iter()
            .find(|package| package.enabled && package.error.is_some())
        {
            return Err(failed
                .error
                .clone()
                .unwrap_or_else(|| "脚本插件加载失败".into()));
        }
        // prepare可能发现新provider；磁盘登记本身已可被归属查询观察，必须先撤销再写盘。
        super::runtime::revoke_ownership_sources(&after);
        super::storage::save(&after)?;
        if let Err(error) = super::runtime::activate(&after, prepared) {
            super::runtime::revoke_ownership_sources(&after);
            super::runtime::revoke_ownership_sources(&before);
            super::storage::save(&before)?;
            return Err(error);
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        // 包括prepare/写盘失败与内存发布失败；恢复原配置不恢复旧来源，也不重发回执。
        super::runtime::revoke_ownership_sources(&after);
        super::runtime::revoke_ownership_sources(&before);
        stage("restoring", "正在恢复原有脚本插件");
        plugin_host::runtime::shutdown_packs(&[super::HOST_ID.to_string()]).await?;
        super::transport::clear();
        for id in super::runtime::all_ids(&after).difference(&before_ids) {
            plugin_host::registry::remove(id);
        }
        super::runtime::clear_owners();
        guard.clear_adapters();
        if let Some(executable) = old_executable {
            let mut restored = before;
            if let Err(recovery) =
                super::runtime::start_registry(&store, &mut restored, executable).await
            {
                return Err(format!("{error}；恢复原脚本插件失败：{recovery}"));
            }
        }
        return Err(format!("{error}；原安装记录已保留"));
    }
    if sync_db {
        if let Some(db) = store.database() {
            super::identities::sync_to_db(&after, db);
        }
    }
    drop(guard);
    crate::server::core::providers::catalog::invalidate();
    crate::server::core::checkin_schedules::extend_plugin_providers_once();
    plugin_host::schedules::wake();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn catalog_fallback_disabled_for_updates_and_reinstalls() {
        let installed = super::super::storage::Package {
            id: "script-d72104d02a8d1e3c8fe14e59".into(),
            name: "magpie-amazon-quick".into(),
            version: "0.2.20".into(),
            icon: None,
            provider_icons: BTreeMap::new(),
            source: Some(super::super::storage::PackageSource::Github {
                repository: "3056810551/magpie-amazon-quick".into(),
                reference: "main".into(),
                commit: "8572d4704447d307ecd4709ab31029ae9ada61d8".into(),
                sha256: "0".repeat(64),
            }),
            directory: "script-d72104d02a8d1e3c8fe14e59/dir".into(),
            enabled: true,
            installed_at: 0,
            providers: Vec::new(),
            disabled_providers: Vec::new(),
            options: Value::Null,
            provider_options: Value::Null,
            settings_schema: Value::Null,
            provider_aliases: BTreeMap::new(),
            error: None,
        };
        let source = super::super::source::InstallSource::parse(
            "github:3056810551/magpie-amazon-quick",
            "main",
        )
        .unwrap();
        assert!(!allow_catalog_fallback(Some(&installed.id), &[], &source));
        assert!(!allow_catalog_fallback(None, &[installed], &source));
        assert!(allow_catalog_fallback(None, &[], &source));
    }

    #[test]
    fn dismiss_error_clears_failed_operation_and_respects_operation_id() {
        {
            let mut value = state().lock().unwrap();
            *value = json!({
                "active": false,
                "action": "update",
                "operationId": "op-1",
                "stage": "failed",
                "error": "脚本插件清单无法解析",
                "updatedAt": 1
            });
        }
        let mismatched = dismiss_error(Some("op-other")).unwrap();
        assert_eq!(mismatched["error"], "脚本插件清单无法解析");

        let cleared = dismiss_error(Some("op-1")).unwrap();
        assert!(cleared["error"].is_null());
        assert_eq!(cleared["stage"], "");

        {
            let mut value = state().lock().unwrap();
            *value = json!({
                "active": true,
                "action": "update",
                "operationId": "op-2",
                "stage": "package",
                "error": null
            });
        }
        let active = dismiss_error(Some("op-2")).unwrap();
        assert_eq!(active["active"], true);
        assert_eq!(active["stage"], "package");

        *state().lock().unwrap() = json!({ "active": false });
    }
}
