//! Claude Desktop 跨平台配置目录与 3P profile 文件路径推导。
//!
//! Claude Desktop 的 3P（Third-Party）模式同时读取以下 4 个文件：
//!   1. `<normal_dir>/claude_desktop_config.json`（含 `deploymentMode` 与常规偏好）
//!   2. `<threep_dir>/claude_desktop_config.json`（含 `deploymentMode` 与 3P 偏好）
//!   3. `<threep_dir>/configLibrary/_meta.json`（`appliedId` 与条目列表）
//!   4. `<threep_dir>/configLibrary/<profile_id>.json`（网关地址、密钥、模型清单）
//!
//! 各平台默认根目录：
//!   - macOS:   `~/Library/Application Support/{Claude, Claude-3p}`
//!   - Windows: `%LOCALAPPDATA%/{Claude, Claude-3p}`（优先精确匹配，其次按 `Claude*` 查找）
//!   - Linux:   `$XDG_CONFIG_HOME`（或 `~/.config`，Flatpak 下固定 `~/.config`）下的 `{Claude, Claude-3p}`

use std::path::{Path, PathBuf};

pub const CONFIG_FILE: &str = "claude_desktop_config.json";
pub const CONFIG_LIBRARY_DIR: &str = "configLibrary";
pub const META_FILE: &str = "_meta.json";
/// Agent2API 专属 3P profile ID（与 CC Switch 的 `...157210` 隔离，互不覆盖）。
pub const AGENT2API_PROFILE_ID: &str = "00000000-0000-4000-8000-000000a2a001";
pub const AGENT2API_PROFILE_NAME: &str = "Agent2API";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeDesktopPaths {
    pub normal_config_path: PathBuf,
    pub threep_config_path: PathBuf,
    pub config_library_path: PathBuf,
    pub meta_path: PathBuf,
}

impl ClaudeDesktopPaths {
    pub fn from_dirs(normal_dir: PathBuf, threep_dir: PathBuf) -> Self {
        let config_library_path = threep_dir.join(CONFIG_LIBRARY_DIR);
        let meta_path = config_library_path.join(META_FILE);
        Self {
            normal_config_path: normal_dir.join(CONFIG_FILE),
            threep_config_path: threep_dir.join(CONFIG_FILE),
            config_library_path,
            meta_path,
        }
    }

    pub fn profile_path(&self, id: &str) -> PathBuf {
        self.config_library_path.join(format!("{id}.json"))
    }
}

pub fn is_valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn normal_from_threep(threep_dir: &Path) -> PathBuf {
    let threep_name = threep_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let normal_name = threep_name
        .strip_suffix("-3p")
        .filter(|name| !name.is_empty())
        .unwrap_or("Claude");
    match threep_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(normal_name),
        _ => PathBuf::from(normal_name),
    }
}

/// 根据主配置文件路径（或用户手动覆盖的任意相关文件路径）推导完整 4 文件路径。
///
/// 支持输入：
///   - `.../Claude/claude_desktop_config.json`（或 `.../Claude-dev/claude_desktop_config.json`）
///   - `.../Claude-3p/claude_desktop_config.json`
///   - `.../Claude-3p/configLibrary/_meta.json`
///   - `.../Claude-3p/configLibrary/<id>.json`
pub fn resolve_from_config_path(path: &Path) -> ClaudeDesktopPaths {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let parent_name = parent
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();

    // 指向 configLibrary 下的 _meta.json 或 <uuid>.json
    if parent_name == CONFIG_LIBRARY_DIR {
        if let Some(threep_dir) = parent
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
        {
            return ClaudeDesktopPaths::from_dirs(
                normal_from_threep(threep_dir),
                threep_dir.to_path_buf(),
            );
        }
    }

    // 指向 Claude-3p/claude_desktop_config.json
    if parent_name.ends_with("-3p") {
        return ClaudeDesktopPaths::from_dirs(normal_from_threep(parent), parent.to_path_buf());
    }

    // 指向 Claude/claude_desktop_config.json 或 Claude-dev/claude_desktop_config.json
    if file_name == CONFIG_FILE && parent_name.starts_with("Claude") {
        let threep_name = format!("{parent_name}-3p");
        let threep_dir = match parent.parent() {
            Some(grand) if !grand.as_os_str().is_empty() => grand.join(&threep_name),
            _ => PathBuf::from(&threep_name),
        };
        return ClaudeDesktopPaths::from_dirs(parent.to_path_buf(), threep_dir);
    }

    // 兜底：若用户把 claude_desktop_config.json 放在任意自定义目录
    if file_name == CONFIG_FILE {
        let threep_name = if parent_name.is_empty() {
            "Claude-3p".to_string()
        } else {
            format!("{parent_name}-3p")
        };
        let threep_dir = match parent.parent() {
            Some(grand) if !grand.as_os_str().is_empty() => grand.join(&threep_name),
            _ => parent.join("Claude-3p"),
        };
        return ClaudeDesktopPaths::from_dirs(parent.to_path_buf(), threep_dir);
    }

    ClaudeDesktopPaths::from_dirs(parent.join("Claude"), parent.join("Claude-3p"))
}

/// 读取配置文件中的 `deploymentMode` 字段（忽略非法 JSON 或非字符串）。
fn read_deployment_mode_file(path: &Path) -> Option<String> {
    let bytes = super::files::read(path).ok().flatten()?;
    let text = super::files::text(Some(&bytes)).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("deploymentMode")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .map(str::to_string)
}

/// 判断传入的配置路径是否已显式指向 3P 目录（`Claude-3p` 或其下的 `configLibrary`）。
pub fn is_explicit_threep_path(path: &Path) -> bool {
    let parent_name = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    parent_name == CONFIG_LIBRARY_DIR || parent_name.ends_with("-3p")
}

/// 根据路径与两个配置文件的 `deploymentMode` 判断当前是否处于 3P 模式。
///
/// 满足以下任一条件即视为 3P 模式：
/// - 用户显式指定了 `Claude-3p` 或 `configLibrary` 下的路径；
/// - `<normal_dir>/claude_desktop_config.json` 声明 `deploymentMode == "3p"`；
/// - `<threep_dir>/claude_desktop_config.json` 声明 `deploymentMode == "3p"`
///   （即使官方 1P 目录的 `claude_desktop_config.json` 仍保留着 `deploymentMode == "1p"`）。
pub fn is_threep_active(
    config_path: &Path,
    normal_mode: Option<&str>,
    threep_mode: Option<&str>,
) -> bool {
    is_explicit_threep_path(config_path)
        || matches!(normal_mode, Some("3p"))
        || matches!(threep_mode, Some("3p"))
}

/// 解析当前生效模式对应的 Claude Desktop `claude_desktop_config.json`（用于 MCP 读写）。
///
/// - 若用户显式覆盖了 `Claude-3p` / `configLibrary` 路径，或任一配置文件声明 `deploymentMode == "3p"`，
///   使用 `<threep_dir>/claude_desktop_config.json`；
/// - 否则使用官方 1P 目录下的 `<normal_dir>/claude_desktop_config.json`（Windows 下若常规目录
///   尚无文件而旧版 `%APPDATA%\Claude\claude_desktop_config.json` 已存在，优先沿用旧版路径）。
pub fn active_mcp_config_path(config_path: &Path) -> PathBuf {
    let paths = resolve_from_config_path(config_path);
    if is_explicit_threep_path(config_path) {
        return paths.threep_config_path;
    }
    let normal_mode = read_deployment_mode_file(&paths.normal_config_path);
    let threep_mode = read_deployment_mode_file(&paths.threep_config_path);
    if is_threep_active(config_path, normal_mode.as_deref(), threep_mode.as_deref()) {
        return paths.threep_config_path;
    }
    #[cfg(windows)]
    {
        if !paths.normal_config_path.is_file() {
            if let Some(roaming) = env_dir("APPDATA") {
                let legacy = roaming.join("Claude").join(CONFIG_FILE);
                if legacy.is_file() {
                    return legacy;
                }
            }
        }
    }
    paths.normal_config_path
}

/// 校验用户手动指定的配置路径是否合法。
pub fn validate_override_path(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if file_name == CONFIG_FILE || file_name == META_FILE {
        return true;
    }
    let in_library = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        == Some(CONFIG_LIBRARY_DIR);
    in_library && path.extension().is_some_and(|ext| ext == "json")
}

/// 返回当前平台默认的 Claude Desktop 路径集合。
pub fn default_paths() -> ClaudeDesktopPaths {
    let home = super::paths::home();

    #[cfg(target_os = "macos")]
    {
        let app_support = home.join("Library").join("Application Support");
        return ClaudeDesktopPaths::from_dirs(
            app_support.join("Claude"),
            app_support.join("Claude-3p"),
        );
    }

    #[cfg(windows)]
    {
        let local = env_dir("LOCALAPPDATA")
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        return windows_paths_from_local_app_data(&local);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let running_in_flatpak = Path::new("/.flatpak-info").is_file();
        let config_dir = if running_in_flatpak {
            home.join(".config")
        } else {
            env_dir("XDG_CONFIG_HOME")
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".config"))
        };
        ClaudeDesktopPaths::from_dirs(config_dir.join("Claude"), config_dir.join("Claude-3p"))
    }
}

#[cfg(any(windows, test))]
pub(crate) fn windows_paths_from_local_app_data(local_app_data: &Path) -> ClaudeDesktopPaths {
    let normal_dir = pick_windows_claude_dir(local_app_data, false)
        .unwrap_or_else(|| local_app_data.join("Claude"));
    let threep_dir = pick_windows_claude_dir(local_app_data, true)
        .unwrap_or_else(|| local_app_data.join("Claude-3p"));
    ClaudeDesktopPaths::from_dirs(normal_dir, threep_dir)
}

#[cfg(any(windows, test))]
fn pick_windows_claude_dir(local_app_data: &Path, threep: bool) -> Option<PathBuf> {
    let exact_name = if threep { "Claude-3p" } else { "Claude" };
    let exact = local_app_data.join(exact_name);
    if exact.is_dir() {
        return Some(exact);
    }
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(local_app_data)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                return false;
            };
            let starts = name.starts_with("Claude");
            let is_threep = name.contains("-3p");
            starts && is_threep == threep
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

/// 补充检测 Claude Desktop 的本机安装/配置证据（在通用文件/程序检测之外调用）。
pub fn extra_detection_evidence(config_path: &Path) -> Vec<String> {
    let paths = resolve_from_config_path(config_path);
    let mut evidence = Vec::new();
    if paths.threep_config_path != config_path && paths.threep_config_path.is_file() {
        evidence.push(format!(
            "发现 3P 配置文件: {}",
            paths.threep_config_path.display()
        ));
    }
    if paths.meta_path != config_path && paths.meta_path.is_file() {
        evidence.push(format!(
            "发现 3P 配置库索引: {}",
            paths.meta_path.display()
        ));
    }
    // 非 macOS：官方数据目录本身即安装证据（macOS 只认 Claude.app 或已有配置文件，避免卸载残留误报）
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(normal_dir) = paths.normal_config_path.parent() {
            if normal_dir.is_dir() && !paths.normal_config_path.is_file() {
                evidence.push(format!(
                    "发现 Claude Desktop 数据目录: {}",
                    normal_dir.display()
                ));
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = env_dir("LOCALAPPDATA") {
            let msix_dir = local.join(r"Packages\Claude_pzs8sxrjxfjjc");
            if msix_dir.is_dir() {
                evidence.push(format!("发现 Claude Desktop 安装包目录: {}", msix_dir.display()));
            }
        }
    }
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_four_paths_from_any_config_entry() {
        let base = PathBuf::from("/Users/tester/Library/Application Support");
        let expected = ClaudeDesktopPaths::from_dirs(base.join("Claude"), base.join("Claude-3p"));

        assert_eq!(
            resolve_from_config_path(&base.join("Claude").join(CONFIG_FILE)),
            expected
        );
        assert_eq!(
            resolve_from_config_path(&base.join("Claude-3p").join(CONFIG_FILE)),
            expected
        );
        assert_eq!(
            resolve_from_config_path(&base.join("Claude-3p").join(CONFIG_LIBRARY_DIR).join(META_FILE)),
            expected
        );
        assert_eq!(
            resolve_from_config_path(
                &base
                    .join("Claude-3p")
                    .join(CONFIG_LIBRARY_DIR)
                    .join(format!("{AGENT2API_PROFILE_ID}.json"))
            ),
            expected
        );

        let dev = resolve_from_config_path(&base.join("Claude-dev").join(CONFIG_FILE));
        assert_eq!(dev.normal_config_path, base.join("Claude-dev").join(CONFIG_FILE));
        assert_eq!(dev.threep_config_path, base.join("Claude-dev-3p").join(CONFIG_FILE));
    }

    #[test]
    fn override_path_validation_accepts_desktop_files_only() {
        assert!(validate_override_path(Path::new("/tmp/Claude/claude_desktop_config.json")));
        assert!(validate_override_path(Path::new("/tmp/Claude-3p/configLibrary/_meta.json")));
        assert!(validate_override_path(Path::new("/tmp/Claude-3p/configLibrary/abc.json")));
        assert!(!validate_override_path(Path::new("/tmp/Claude/settings.json")));
        assert!(!validate_override_path(Path::new("/tmp/Claude-3p/configLibrary/abc.toml")));
    }

    #[test]
    fn windows_local_app_data_prefers_exact_dir_then_prefix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Claude-beta")).unwrap();
        std::fs::create_dir_all(dir.path().join("Claude-beta-3p")).unwrap();
        let resolved = windows_paths_from_local_app_data(dir.path());
        assert_eq!(
            resolved.normal_config_path,
            dir.path().join("Claude-beta").join(CONFIG_FILE)
        );
        assert_eq!(
            resolved.threep_config_path,
            dir.path().join("Claude-beta-3p").join(CONFIG_FILE)
        );

        std::fs::create_dir_all(dir.path().join("Claude")).unwrap();
        let exact = windows_paths_from_local_app_data(dir.path());
        assert_eq!(
            exact.normal_config_path,
            dir.path().join("Claude").join(CONFIG_FILE)
        );
    }

    #[test]
    fn active_mcp_config_path_switches_between_1p_and_3p() {
        let dir = tempfile::tempdir().unwrap();
        let normal_dir = dir.path().join("Claude");
        let threep_dir = dir.path().join("Claude-3p");
        std::fs::create_dir_all(&normal_dir).unwrap();
        std::fs::create_dir_all(&threep_dir).unwrap();
        let normal = normal_dir.join(CONFIG_FILE);
        let threep = threep_dir.join(CONFIG_FILE);

        // 1P 模式下落在 normal_dir
        std::fs::write(&normal, r#"{"deploymentMode":"1p"}"#).unwrap();
        assert_eq!(active_mcp_config_path(&normal), normal);

        // normal 保留 1p、threep 声明 3p 时也落在 threep_dir
        std::fs::write(&threep, r#"{"deploymentMode":"3p"}"#).unwrap();
        assert_eq!(active_mcp_config_path(&normal), threep);

        // 两边都切回 1p 时回到 normal_dir
        std::fs::write(&threep, r#"{"deploymentMode":"1p"}"#).unwrap();
        assert_eq!(active_mcp_config_path(&normal), normal);

        // normal 声明 3p 时落在 threep_dir
        std::fs::write(&normal, r#"{"deploymentMode":"3p"}"#).unwrap();
        assert_eq!(active_mcp_config_path(&normal), threep);

        // 直接传入 configLibrary 覆盖路径时也落在 threep_dir
        let meta = threep_dir.join(CONFIG_LIBRARY_DIR).join(META_FILE);
        assert_eq!(active_mcp_config_path(&meta), threep);
    }
}
