use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::config;

pub const CONFIG_KEY: &str = "scriptBunRuntime";
pub const ENV_VAR: &str = "AGENT2API_BUN_PATH";
pub const MIN_EXTERNAL_VERSION: (u64, u64, u64) = (1, 2, 0);
pub const MIN_EXTERNAL_VERSION_TEXT: &str = "1.2.0";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BunMode {
    #[default]
    Managed,
    System,
    Custom,
}

impl BunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::System => "system",
            Self::Custom => "custom",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectiveSource {
    Env,
    Managed,
    System,
    Custom,
}

impl EffectiveSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Managed => "managed",
            Self::System => "system",
            Self::Custom => "custom",
        }
    }

    pub fn is_external(self) -> bool {
        !matches!(self, Self::Managed)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BunSettings {
    pub mode: BunMode,
    pub custom_path: String,
}

pub fn load_settings() -> BunSettings {
    let raw = config::with_raw(|value| value.get(CONFIG_KEY).cloned())
        .flatten()
        .unwrap_or(Value::Null);
    let mut parsed = serde_json::from_value::<BunSettings>(raw).unwrap_or_default();
    parsed.custom_path = parsed.custom_path.trim().to_string();
    parsed
}

pub fn save_settings(settings: &BunSettings) -> Result<bool, String> {
    let normalized = BunSettings {
        mode: settings.mode,
        custom_path: settings.custom_path.trim().to_string(),
    };
    let value = serde_json::to_value(&normalized).map_err(|error| error.to_string())?;
    Ok(config::update_raw_field(CONFIG_KEY, value))
}

pub fn env_override_path() -> Option<PathBuf> {
    let value = std::env::var(ENV_VAR).ok()?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

pub fn parse_settings_input(payload: &Value) -> Result<BunSettings, String> {
    let object = payload
        .as_object()
        .ok_or_else(|| "Bun 运行环境配置必须是 JSON 对象".to_string())?;
    let mode = match object.get("mode").and_then(Value::as_str).map(str::trim) {
        Some("managed") => BunMode::Managed,
        Some("system") => BunMode::System,
        Some("custom") => BunMode::Custom,
        Some(_) => return Err("运行方式必须是 managed、system 或 custom".into()),
        None => return Err("缺少 Bun 运行方式（mode）".into()),
    };
    let custom_path = object
        .get("customPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if custom_path.len() > 2048 || custom_path.contains(['\0', '\r', '\n']) {
        return Err("Bun 路径格式无效".into());
    }
    Ok(BunSettings { mode, custom_path })
}

pub fn executable_name() -> &'static str {
    if cfg!(windows) {
        "bun.exe"
    } else {
        "bun"
    }
}

/// 解析 Bun 语义版本号（如 `1.2.23`、`1.4.2-canary.1`），拒绝非 Bun 格式（例如带 `v` 前缀的 Node 输出）。
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn meets_min_external_version(version: &str) -> bool {
    parse_semver(version).is_some_and(|parsed| parsed >= MIN_EXTERNAL_VERSION)
}

fn is_usable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let raw = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let raw = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    raw.filter(|value| !value.is_empty()).map(PathBuf::from)
}

#[cfg(windows)]
fn local_app_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// 自动探测本机已安装的 Bun：优先搜索 `PATH`，再检查各平台常见默认安装目录。
/// 排除软件自己下载的托管目录，避免把托管版误判为“系统已安装”。
pub fn detect_system_bun(managed_root: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    let exe = executable_name();

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            candidates.push(dir.join(exe));
            #[cfg(windows)]
            {
                candidates.push(dir.join("bun.cmd"));
            }
        }
    }

    if let Ok(bun_install) = std::env::var("BUN_INSTALL") {
        let trimmed = bun_install.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed).join("bin").join(exe));
        }
    }

    if let Some(home) = user_home_dir() {
        candidates.push(home.join(".bun").join("bin").join(exe));
        #[cfg(windows)]
        {
            candidates.push(home.join("scoop").join("shims").join(exe));
        }
    }

    #[cfg(windows)]
    {
        if let Some(local_app_data) = local_app_data_dir() {
            candidates.push(local_app_data.join("bun").join("bin").join(exe));
        }
    }

    #[cfg(not(windows))]
    {
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/snap/bin",
        ] {
            candidates.push(PathBuf::from(dir).join(exe));
        }
    }

    let managed_canonical = managed_root.canonicalize().ok();
    let mut seen = std::collections::HashSet::new();
    for candidate in candidates {
        if !is_usable_file(&candidate) {
            continue;
        }
        let canonical = candidate.canonicalize().unwrap_or_else(|_| candidate.clone());
        if !seen.insert(canonical.clone()) {
            continue;
        }
        if let Some(root) = &managed_canonical {
            if canonical.starts_with(root) {
                continue;
            }
        } else if candidate.starts_with(managed_root) {
            continue;
        }
        // Windows 上仅在找不到 bun.exe 时接受直接可用的可执行路径，优先保留真实 exe。
        #[cfg(windows)]
        if candidate
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
        {
            continue;
        }
        return Some(candidate);
    }
    None
}

pub fn validate_custom_path_syntax(raw: &str, label: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("请填写{label}的绝对路径"));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(format!("{label}必须是绝对路径"));
    }
    if !path.exists() {
        return Err(format!("找不到指定的 Bun 文件：{}", path.display()));
    }
    if !path.is_file() {
        return Err(format!(
            "指定路径是目录而非 Bun 可执行文件，请选择其中的 {}",
            executable_name()
        ));
    }
    Ok(path)
}

pub fn config_summary_json(settings: &BunSettings, env_path: Option<&Path>) -> Value {
    json!({
        "mode": settings.mode.as_str(),
        "customPath": settings.custom_path,
        "envVar": ENV_VAR,
        "envPath": env_path.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_semver_accepts_bun_versions_and_rejects_node_prefix() {
        assert_eq!(parse_semver("1.4.2"), Some((1, 4, 2)));
        assert_eq!(parse_semver("1.2.0-canary.1"), Some((1, 2, 0)));
        assert_eq!(parse_semver("v22.1.0"), None);
        assert_eq!(parse_semver("1.4"), None);
        assert!(meets_min_external_version("1.2.0"));
        assert!(meets_min_external_version("1.3.15"));
        assert!(!meets_min_external_version("1.1.42"));
    }

    #[test]
    fn parse_settings_input_validates_modes_and_control_chars() {
        let parsed = parse_settings_input(&json!({
            "mode": "custom",
            "customPath": "  /usr/local/bin/bun  "
        }))
        .unwrap();
        assert_eq!(parsed.mode, BunMode::Custom);
        assert_eq!(parsed.custom_path, "/usr/local/bin/bun");

        assert!(parse_settings_input(&json!({ "mode": "unknown" })).is_err());
        assert!(parse_settings_input(&json!({ "mode": "custom", "customPath": "bad\npath" })).is_err());
    }
}
