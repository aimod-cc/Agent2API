//! 本机采集插件的目录自动探测与只读安全边界（PathGuard）。
//!
//! ── 安全边界 ──────────────────────────────────────────────────
//! 插件在 `wasm.json` 里静态声明 `allowed_roots`；用户可在界面里追加 `custom_paths`。
//! 主程序将其展开为真实目录，并把规范化后的根目录前缀放入 `PathGuard`。
//! 插件每次请求读文件、列目录或查只读 SQLite 时，目标路径都会先规范化再校验，
//! 严禁任何符号链接逃逸、`..` 越界或访问未授权目录。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};
#[cfg(windows)]
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::manifest::AllowedRootSpec;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredRoot {
    pub path: String,
    pub kind: String,
    pub kind_label: String,
    pub custom: bool,
    pub exists: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PathGuard {
    allowed_prefixes: Vec<String>,
}

impl PathGuard {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_paths<I, P>(paths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut prefixes = Vec::new();
        let mut seen = HashSet::new();
        for p in paths {
            if let Some(norm) = normalize_for_guard(p.as_ref()) {
                if seen.insert(norm.clone()) {
                    prefixes.push(norm);
                }
            }
        }
        Self {
            allowed_prefixes: prefixes,
        }
    }

    pub fn allow_path(&mut self, path: &Path) {
        if let Some(norm) = normalize_for_guard(path) {
            if !self.allowed_prefixes.contains(&norm) {
                self.allowed_prefixes.push(norm);
            }
        }
    }

    /// 校验目标路径是否严格位于已授权目录范围内，返回规范化后的实际路径。
    pub fn check_allowed(&self, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err("文件路径无效".into());
        }
        if self.allowed_prefixes.is_empty() {
            return Err("当前插件没有已授权的本机只读目录".into());
        }
        let target = Path::new(trimmed);
        // 先检查规范化后的实际路径（存在时彻底解析符号链接，不存在时解析最近存在的父目录）
        let canonical = resolve_canonical_target(target)?;
        let key = canonical_match_key(&canonical);
        for prefix in &self.allowed_prefixes {
            if path_within_prefix(&key, prefix) {
                return Ok(canonical);
            }
        }
        Err("拒绝访问未授权目录之外的本机路径".into())
    }
}

pub struct ResolvedRootSet {
    pub primary: Vec<DiscoveredRoot>,
    pub auxiliary: Vec<DiscoveredRoot>,
    pub guard: PathGuard,
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn app_config_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(appdata));
        }
        if let Some(home) = user_home_dir() {
            dirs.push(home.join("AppData").join("Roaming"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = user_home_dir() {
            dirs.push(home.join("Library").join("Application Support"));
        }
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(xdg));
        }
        if let Some(home) = user_home_dir() {
            dirs.push(home.join(".config"));
        }
    }
    dirs
}

fn local_app_data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(local));
        }
        if let Some(home) = user_home_dir() {
            dirs.push(home.join("AppData").join("Local"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = user_home_dir() {
            dirs.push(home.join("Library").join("Application Support"));
        }
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(xdg));
        }
        if let Some(home) = user_home_dir() {
            dirs.push(home.join(".local").join("share"));
        }
    }
    dirs
}

fn base_dirs_for(spec: &AllowedRootSpec) -> Vec<PathBuf> {
    match spec.base.as_str() {
        "home" => user_home_dir().into_iter().collect(),
        "app_config" | "app_data" => app_config_dirs(),
        "local_app_data" => local_app_data_dirs(),
        "env_or_home" => {
            if let Some(env_name) = spec.env.as_deref() {
                if let Some(val) = std::env::var_os(env_name).filter(|v| !v.is_empty()) {
                    return vec![PathBuf::from(val)];
                }
            }
            if let Some(home) = user_home_dir() {
                let fb = spec.fallback_rel.as_deref().unwrap_or("").trim();
                if fb.is_empty() {
                    vec![home]
                } else {
                    vec![join_posix_rel(&home, fb)]
                }
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn join_posix_rel(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        out.push(seg);
    }
    out
}

fn expand_single_wildcard(base: &Path, rel: &str) -> Vec<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return vec![base.to_path_buf()];
    }
    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if let Some(star_idx) = segments.iter().position(|s| *s == "*") {
        let mut prefix = base.to_path_buf();
        for seg in &segments[..star_idx] {
            prefix.push(seg);
        }
        let Ok(entries) = std::fs::read_dir(&prefix) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten().take(64) {
            let mut candidate = entry.path();
            if !candidate.is_dir() {
                continue;
            }
            for seg in &segments[star_idx + 1..] {
                candidate.push(seg);
            }
            out.push(candidate);
        }
        out
    } else {
        vec![join_posix_rel(base, trimmed)]
    }
}

#[cfg(windows)]
const WSL_CACHE_TTL: Duration = Duration::from_secs(60);

#[cfg(windows)]
fn discover_wsl_homes() -> Vec<PathBuf> {
    static WSL_CACHE: OnceLock<Mutex<Option<(Instant, Vec<PathBuf>)>>> = OnceLock::new();
    let cache = WSL_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((ts, ref cached)) = *guard {
            if ts.elapsed() < WSL_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let mut homes = Vec::new();
    for unc_root in [r"\\wsl.localhost", r"\\wsl$"] {
        if let Ok(distros) = std::fs::read_dir(unc_root) {
            for distro in distros.flatten().take(8) {
                let home_dir = distro.path().join("home");
                if let Ok(users) = std::fs::read_dir(home_dir) {
                    for user in users.flatten().take(6) {
                        let p = user.path();
                        if p.is_dir() {
                            homes.push(p);
                        }
                    }
                }
            }
            break;
        }
    }

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), homes.clone()));
    }
    homes
}

/// 去掉 Windows `canonicalize` 带来的 `\\?\` 扩展路径前缀，保持与普通文件路径及历史水位表一致。
pub fn display_path_string(path: &Path) -> String {
    strip_windows_verbatim_str(&path.to_string_lossy())
}

pub fn strip_windows_verbatim_str(raw: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
        raw.to_string()
    }
    #[cfg(not(windows))]
    {
        raw.to_string()
    }
}

#[cfg(not(windows))]
fn discover_wsl_homes() -> Vec<PathBuf> {
    Vec::new()
}

pub fn discover_for_manifest(
    specs: &[AllowedRootSpec],
    custom_paths: &[String],
) -> ResolvedRootSet {
    let mut primary = Vec::new();
    let mut auxiliary = Vec::new();
    let mut seen_primary = HashSet::new();
    let mut seen_aux = HashSet::new();
    let mut guard = PathGuard::empty();

    let mut wsl_homes_cache: Option<Vec<PathBuf>> = None;

    for spec in specs {
        let mut candidates: Vec<(PathBuf, String, String)> = Vec::new();
        for base in base_dirs_for(spec) {
            for path in expand_single_wildcard(&base, &spec.rel) {
                candidates.push((path, spec.kind.clone(), spec.label.clone()));
            }
        }
        if spec.wsl {
            let wsl_homes = wsl_homes_cache.get_or_insert_with(discover_wsl_homes);
            for wsl_home in wsl_homes.iter() {
                let wsl_base = match spec.base.as_str() {
                    "app_config" | "app_data" => wsl_home.join(".config"),
                    "local_app_data" => wsl_home.join(".local").join("share"),
                    "env_or_home" => {
                        let fb = spec.fallback_rel.as_deref().unwrap_or("").trim();
                        if fb.is_empty() {
                            wsl_home.clone()
                        } else {
                            join_posix_rel(wsl_home, fb)
                        }
                    }
                    _ => wsl_home.clone(),
                };
                for path in expand_single_wildcard(&wsl_base, &spec.rel) {
                    candidates.push((
                        path,
                        if spec.auxiliary {
                            spec.kind.clone()
                        } else {
                            "wsl".to_string()
                        },
                        if spec.auxiliary {
                            format!("WSL · {}", spec.label)
                        } else {
                            "WSL 目录".to_string()
                        },
                    ));
                }
            }
        }

        for (path, kind, label) in candidates {
            if !path.is_dir() {
                continue;
            }
            let dedup = canonical_dedup_key(&path);
            let target_set = if spec.auxiliary {
                &mut seen_aux
            } else {
                &mut seen_primary
            };
            if !target_set.insert(dedup) {
                continue;
            }
            guard.allow_path(&path);
            let item = DiscoveredRoot {
                path: path.to_string_lossy().to_string(),
                kind,
                kind_label: label,
                custom: false,
                exists: true,
            };
            if spec.auxiliary {
                auxiliary.push(item);
            } else {
                primary.push(item);
            }
        }
    }

    for raw in custom_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        let exists = path.is_dir();
        let dedup = canonical_dedup_key(&path);
        if !seen_primary.insert(dedup) {
            continue;
        }
        if exists {
            guard.allow_path(&path);
        }
        primary.push(DiscoveredRoot {
            path: path.to_string_lossy().to_string(),
            kind: "custom".to_string(),
            kind_label: "自定义目录".to_string(),
            custom: true,
            exists,
        });
    }

    ResolvedRootSet {
        primary,
        auxiliary,
        guard,
    }
}

fn canonical_dedup_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical_match_key(&resolved)
}

fn normalize_for_guard(path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(path).ok()?;
    Some(canonical_match_key(&resolved))
}

fn resolve_canonical_target(target: &Path) -> Result<PathBuf, String> {
    if target.exists() {
        return std::fs::canonicalize(target).map_err(|err| format!("无法访问路径：{err}"));
    }
    let mut cur = target;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !cur.exists() {
        let name = cur
            .file_name()
            .ok_or_else(|| "目标路径无效".to_string())?;
        let name_str = name.to_string_lossy();
        if name_str == ".." {
            return Err("路径不允许包含上级目录跳转".into());
        }
        tail.push(name.to_os_string());
        cur = cur
            .parent()
            .ok_or_else(|| "目标路径的父目录不存在".to_string())?;
    }
    let mut base = std::fs::canonicalize(cur).map_err(|err| format!("无法解析父目录：{err}"))?;
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    Ok(base)
}

fn canonical_match_key(path: &Path) -> String {
    let text = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        let stripped = text
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| text.strip_prefix(r"\\?\").map(ToString::to_string))
            .unwrap_or(text);
        stripped
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        text.trim_end_matches('/').to_string()
    }
}

fn path_within_prefix(target: &str, prefix: &str) -> bool {
    if target == prefix {
        return true;
    }
    let Some(rest) = target.strip_prefix(prefix) else {
        return false;
    };
    rest.starts_with('/')
}
