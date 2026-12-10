use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;

const PI_CODING_AGENT: &str = "@earendil-works/pi-coding-agent";
const PI_AI: &str = "@earendil-works/pi-ai";
const LEGACY_PI_CODING_AGENT: &str = "@mariozechner/pi-coding-agent";
const LEGACY_PI_AI: &str = "@mariozechner/pi-ai";
const HOST_PROVIDED_PEERS: &[&str] = &[
    "@opencode/plugin",
    PI_CODING_AGENT,
    PI_AI,
    LEGACY_PI_CODING_AGENT,
    LEGACY_PI_AI,
];

/// 清单里明确声明的入口（exports / main），不含任何猜测出来的兜底路径。
pub(super) fn declared_entries(package: &Value) -> Vec<String> {
    fn pick(value: &Value) -> Option<&str> {
        value.as_str().or_else(|| ["import", "default", "node", "require", "bun"].iter()
            .find_map(|key| value.get(*key).and_then(pick)))
    }
    [package.get("exports").and_then(|exports| exports.get("./server")).and_then(pick), package["main"].as_str(),
        package.get("exports").and_then(|exports| exports.get(".")).and_then(pick), package.get("exports").and_then(pick)]
        .into_iter().flatten().map(str::to_string).collect()
}

pub(super) fn entries(package: &Value) -> Vec<String> {
    let mut paths = declared_entries(package);
    paths.extend(
        [
            "server.ts", "server.tsx", "server.js", "server.mjs", "server.cjs",
            "index.ts", "index.tsx", "index.js", "index.mjs", "index.cjs",
        ]
        .iter()
        .map(|path| path.to_string()),
    );
    paths
}

fn is_script_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "ts" | "tsx" | "js" | "mjs" | "cjs"))
}

fn safe_in_package(directory: &Path, relative: &str) -> Option<PathBuf> {
    let clean = relative.trim().strip_prefix("./").unwrap_or(relative.trim());
    if clean.is_empty() || clean.contains([':', '\\']) {
        return None;
    }
    let path = Path::new(clean);
    if !path.components().all(|part| matches!(part, Component::Normal(_))) {
        return None;
    }
    Some(directory.join(path))
}

fn dir_has_extension_script(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && is_script_file(&path) {
            return true;
        }
        if path.is_dir() {
            let name = entry.file_name();
            if matches!(name.to_string_lossy().as_ref(), "node_modules" | ".git") {
                continue;
            }
            if let Ok(children) = std::fs::read_dir(&path) {
                if children.flatten().any(|child| child.path().is_file() && is_script_file(&child.path())) {
                    return true;
                }
            }
        }
    }
    false
}

fn declares_pi_sdk(package: &Value) -> bool {
    ["dependencies", "peerDependencies"].iter().any(|key| {
        package[*key].as_object().is_some_and(|deps| {
            deps.keys().any(|name| {
                name.starts_with("@earendil-works/pi-") || name.starts_with("@mariozechner/pi-")
            })
        })
    })
}

pub(super) fn is_pi_package(directory: &Path, package: &Value) -> bool {
    if package["pi"].is_object() {
        return true;
    }
    if package["keywords"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("pi-package")))
    {
        return true;
    }
    if ["dependencies", "peerDependencies"].iter().any(|key| {
        package[*key]
            .as_object()
            .is_some_and(|deps| deps.contains_key(PI_CODING_AGENT) || deps.contains_key(LEGACY_PI_CODING_AGENT))
    }) {
        return true;
    }
    if declared_entries(package).is_empty()
        && !entries(package)
            .into_iter()
            .any(|entry| safe_in_package(directory, &entry).is_some_and(|path| path.is_file()))
        && dir_has_extension_script(&directory.join("extensions"))
    {
        return true;
    }
    false
}

pub(super) fn has_valid_entry(directory: &Path, package: &Value) -> bool {
    if entries(package)
        .into_iter()
        .any(|entry| safe_in_package(directory, &entry).is_some_and(|path| path.is_file()))
    {
        return true;
    }
    if !is_pi_package(directory, package) {
        return false;
    }
    if let Some(extensions) = package.get("pi").and_then(|pi| pi.get("extensions")).and_then(Value::as_array) {
        for item in extensions {
            let Some(raw) = item.as_str().map(str::trim) else { continue };
            if raw.is_empty() || raw.starts_with('!') {
                continue;
            }
            if let Some(target) = safe_in_package(directory, raw) {
                if (target.is_file() && is_script_file(&target))
                    || (target.is_dir() && dir_has_extension_script(&target))
                {
                    return true;
                }
            }
        }
    }
    dir_has_extension_script(&directory.join("extensions"))
}

pub(super) fn pi_runtime_dir() -> PathBuf {
    super::root().join("pi-runtime")
}

fn pi_runtime_ready(dir: &Path) -> bool {
    dir.join(".agent2api-pi-runtime").is_file()
        && dir.join("node_modules").join("@earendil-works").join("pi-coding-agent").join("package.json").is_file()
}

fn package_bundles_pi(directory: &Path) -> bool {
    directory.join("node_modules").join("@earendil-works").join("pi-coding-agent").join("package.json").is_file()
}

async fn run_bun_install(executable: &Path, directory: &Path, timeout_error: &str, fail_error: &str) -> Result<(), String> {
    let mut command = tokio::process::Command::new(executable);
    command
        .args(["install", "--production", "--ignore-scripts", "--no-progress", "--no-env-file"])
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.contains("TOKEN")
            || upper.contains("SECRET")
            || upper.contains("PASSWORD")
            || upper.contains("API_KEY")
            || matches!(upper.as_str(), "NODE_OPTIONS" | "BUN_OPTIONS" | "NPM_CONFIG_USERCONFIG")
        {
            command.env_remove(key);
        }
    }
    let status = tokio::time::timeout(Duration::from_secs(180), command.status())
        .await
        .map_err(|_| timeout_error.to_string())?
        .map_err(|error| format!("{fail_error}：{error}"))?;
    if !status.success() {
        return Err(fail_error.into());
    }
    Ok(())
}

pub(super) async fn ensure_pi_runtime(executable: &Path) -> Result<(), String> {
    let runtime_dir = pi_runtime_dir();
    if pi_runtime_ready(&runtime_dir) {
        return Ok(());
    }
    std::fs::create_dir_all(super::root()).map_err(|error| error.to_string())?;
    super::operations::stage("dependencies", "正在安装 Pi 扩展共享运行库（仅首次需要，不执行安装脚本）");
    let temporary = tempfile::tempdir_in(super::root()).map_err(|error| error.to_string())?;
    let runtime_manifest = serde_json::json!({
        "name": "agent2api-pi-runtime",
        "private": true,
        "dependencies": {
            PI_CODING_AGENT: "latest",
            PI_AI: "latest"
        }
    });
    super::storage::atomic_write(
        &temporary.path().join("package.json"),
        &serde_json::to_vec(&runtime_manifest).map_err(|error| error.to_string())?,
    )?;
    super::storage::atomic_write(
        &temporary.path().join("bunfig.toml"),
        b"env = false\n[install]\nregistry = \"https://registry.npmjs.org\"\n",
    )?;
    run_bun_install(
        executable,
        temporary.path(),
        "Pi 扩展共享运行库安装超时，未加载插件",
        "Pi 扩展共享运行库安装失败；请检查 npm 网络或代理配置后重试",
    )
    .await?;
    let modules = temporary.path().join("node_modules");
    if !modules.join("@earendil-works").join("pi-coding-agent").join("package.json").is_file() {
        return Err("Pi 扩展共享运行库缺少核心模块，请检查 npm 网络后重试".into());
    }
    std::fs::create_dir_all(&runtime_dir).map_err(|error| error.to_string())?;
    let target = runtime_dir.join("node_modules");
    if target.exists() {
        let _ = std::fs::remove_dir_all(&target);
    }
    std::fs::rename(modules, &target).map_err(|error| format!("保存 Pi 扩展运行库失败：{error}"))?;
    super::storage::atomic_write(&runtime_dir.join(".agent2api-pi-runtime"), b"ignore-scripts\n")
}

pub(super) async fn ensure_pi_for_enabled(packages: &[super::storage::Package], executable: &Path) -> Result<(), String> {
    let mut needs_pi = false;
    let mut strictly_requires_pi = false;
    for package in packages {
        let Ok(directory) = super::storage::directory(package) else { continue };
        let Ok(bytes) = std::fs::read(directory.join("package.json")) else { continue };
        let content = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        let Ok(manifest) = serde_json::from_slice::<Value>(content) else { continue };
        if is_pi_package(&directory, &manifest) && !package_bundles_pi(&directory) {
            needs_pi = true;
            if declares_pi_sdk(&manifest) {
                strictly_requires_pi = true;
            }
        }
    }
    if !needs_pi {
        return Ok(());
    }
    match ensure_pi_runtime(executable).await {
        Ok(()) => Ok(()),
        Err(error) if strictly_requires_pi => Err(error),
        Err(error) => {
            crate::server::logging::log_with_level(
                "[Plugin]",
                &format!("安装 Pi 扩展共享运行库失败，将尝试以轻量直连模式加载：{error}"),
                "warn",
            );
            Ok(())
        }
    }
}

pub(super) async fn install(package: &super::storage::Package, executable: &Path) -> Result<(), String> {
    let directory = super::storage::directory(package)?;
    let bytes = std::fs::read(directory.join("package.json")).map_err(|error| error.to_string())?;
    let content = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let manifest: Value = serde_json::from_slice(content).map_err(|_| "插件清单无法解析")?;
    let pi_package = is_pi_package(&directory, &manifest);

    let mut dependency_manifest = serde_json::Map::new();
    dependency_manifest.insert("name".into(), Value::String("agent2api-provider-dependencies".into()));
    dependency_manifest.insert("private".into(), Value::Bool(true));
    for key in ["dependencies", "optionalDependencies", "peerDependencies", "peerDependenciesMeta", "overrides", "resolutions"] {
        if let Some(value) = manifest.get(key) {
            if key == "peerDependencies" {
                if let Some(peers) = value.as_object() {
                    let filtered: serde_json::Map<String, Value> = peers
                        .iter()
                        .filter(|(name, _)| !HOST_PROVIDED_PEERS.contains(&name.as_str()))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    if !filtered.is_empty() {
                        dependency_manifest.insert(key.into(), Value::Object(filtered));
                    }
                }
            } else {
                dependency_manifest.insert(key.into(), value.clone());
            }
        }
    }
    let has_package_deps = ["dependencies", "optionalDependencies", "peerDependencies"]
        .iter()
        .any(|key| dependency_manifest.get(*key).and_then(Value::as_object).is_some_and(|items| !items.is_empty()));

    if has_package_deps && !directory.join(".agent2api-dependencies").is_file() {
        super::operations::stage("dependencies", "正在安装提供商插件依赖（不执行安装脚本）");
        let temporary = tempfile::tempdir_in(super::root()).map_err(|error| error.to_string())?;
        super::storage::atomic_write(
            &temporary.path().join("package.json"),
            &serde_json::to_vec(&dependency_manifest).map_err(|error| error.to_string())?,
        )?;
        super::storage::atomic_write(
            &temporary.path().join("bunfig.toml"),
            b"env = false\n[install]\nregistry = \"https://registry.npmjs.org\"\n",
        )?;
        run_bun_install(
            executable,
            temporary.path(),
            "插件依赖安装超时，未加载插件",
            "插件依赖安装失败；请检查 npm 网络、依赖版本和平台支持",
        )
        .await?;
        let modules = temporary.path().join("node_modules");
        if modules.is_dir() {
            let target = directory.join("node_modules");
            if target.exists() {
                return Err("插件包已包含 node_modules，未覆盖已有依赖".into());
            }
            std::fs::rename(modules, target).map_err(|error| format!("保存插件依赖失败：{error}"))?;
        }
        super::storage::atomic_write(&directory.join(".agent2api-dependencies"), b"ignore-scripts\n")?;
    }

    if pi_package && !package_bundles_pi(&directory) {
        match ensure_pi_runtime(executable).await {
            Ok(()) => {}
            Err(error) if declares_pi_sdk(&manifest) => return Err(error),
            Err(error) => {
                crate::server::logging::log_with_level(
                    "[Plugin]",
                    &format!("安装 Pi 扩展共享运行库失败，将尝试以轻量直连模式加载：{error}"),
                    "warn",
                );
            }
        }
    }
    Ok(())
}
