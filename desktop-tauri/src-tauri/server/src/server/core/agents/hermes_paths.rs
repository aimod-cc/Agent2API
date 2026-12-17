//! Hermes Agent 路径与多 Profile 发现。
//!
//! 遵循 NousResearch/hermes-agent 的目录约定：
//! - 环境变量 `HERMES_HOME` 优先；
//! - Windows 默认 `%LOCALAPPDATA%\hermes`，Unix 默认 `~/.hermes`（支持 `HERMES_DATA_DIR_SUFFIX`）；
//! - 命名 Profile 位于 `<root>/profiles/<name>/`，激活状态记录于 `<root>/active_profile`；
//! - 每个 Profile 独立拥有 `config.yaml`、`.env`、`SOUL.md` 与 `skills/`。

use std::path::{Path, PathBuf};

use super::{dsh_paths::ConfigTarget, files, paths};

pub const CONFIG_FILE: &str = "config.yaml";

pub struct Detection {
    pub path: PathBuf,
    pub detected: bool,
    pub evidence: Vec<String>,
    pub targets: Vec<ConfigTarget>,
}

pub fn validate_path(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == CONFIG_FILE || name == "config.yml")
}

pub fn default_root() -> PathBuf {
    let suffix = std::env::var("HERMES_DATA_DIR_SUFFIX").unwrap_or_default();
    let folder = if cfg!(windows) {
        format!("hermes{suffix}")
    } else {
        format!(".hermes{suffix}")
    };
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| paths::home().join("AppData").join("Local"))
            .join(folder)
    } else {
        paths::home().join(folder)
    }
}

fn env_hermes_home() -> Option<PathBuf> {
    let raw = std::env::var("HERMES_HOME").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    paths::expand(trimmed).ok()
}

/// 若路径位于 `<root>/profiles/<name>`（或指向其下的 `config.yaml`），归约到 `<root>`。
pub fn layout_root_for(dir: &Path) -> PathBuf {
    if dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "profiles")
    {
        if let Some(root) = dir.parent().and_then(Path::parent) {
            return root.to_path_buf();
        }
    }
    dir.to_path_buf()
}

pub fn home_for(config_path: &Path) -> PathBuf {
    let parent = config_path.parent().unwrap_or(Path::new("."));
    layout_root_for(parent)
}

pub fn root() -> PathBuf {
    match env_hermes_home() {
        Some(dir) => layout_root_for(&dir),
        None => default_root(),
    }
}

pub fn active_profile(root: &Path) -> String {
    let file = root.join("active_profile");
    let Ok(Some(bytes)) = files::read_limited(&file, 4 * 1024) else {
        return "default".into();
    };
    let text = String::from_utf8_lossy(&bytes);
    let name = text.trim_start_matches('\u{feff}').trim();
    if name.is_empty() {
        "default".into()
    } else {
        name.to_string()
    }
}

pub fn profile_name(config_path: &Path, layout_root: &Path) -> String {
    let parent = config_path.parent().unwrap_or(Path::new("."));
    if parent == layout_root {
        return "default".into();
    }
    if parent
        .parent()
        .is_some_and(|dir| dir == layout_root.join("profiles"))
    {
        return parent
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "custom".into());
    }
    parent
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "custom".into())
}

pub fn label(profile: &str, active: &str) -> String {
    let base = match profile {
        "default" => "默认 Profile".to_string(),
        other => other.to_string(),
    };
    if profile == active {
        format!("{base}（当前）")
    } else {
        base
    }
}

pub fn default_config_path() -> PathBuf {
    if let Some(env_home) = env_hermes_home() {
        return env_home.join(CONFIG_FILE);
    }
    let layout = default_root();
    let active = active_profile(&layout);
    if active != "default" {
        let profile_dir = layout.join("profiles").join(&active);
        if profile_dir.is_dir() {
            return profile_dir.join(CONFIG_FILE);
        }
    }
    layout.join(CONFIG_FILE)
}

fn named_profile_dirs(layout_root: &Path) -> Vec<PathBuf> {
    let profiles_dir = layout_root.join("profiles");
    let Ok(entries) = std::fs::read_dir(&profiles_dir) else {
        return Vec::new();
    };
    let mut dirs = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() || kind.is_symlink())
        })
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| !name.starts_with('.') && !name.is_empty())
        })
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    dirs.sort();
    dirs
}

fn make_target(path: PathBuf, profile: String, active: &str) -> ConfigTarget {
    ConfigTarget {
        label: label(&profile, active),
        path,
        profile,
        version: String::new(),
        layout: "profile",
        version_source: PathBuf::new(),
    }
}

pub fn detect(binary: Option<&Path>, selected: Option<&Path>) -> Detection {
    let env_home = env_hermes_home();
    let layout_root = selected
        .map(home_for)
        .unwrap_or_else(|| match env_home.as_deref() {
            Some(dir) => layout_root_for(dir),
            None => default_root(),
        });
    let active = active_profile(&layout_root);
    let named = named_profile_dirs(&layout_root);

    let default_cfg = layout_root.join(CONFIG_FILE);
    let mut targets = Vec::new();
    targets.push(make_target(default_cfg.clone(), "default".into(), &active));
    for dir in &named {
        let name = dir
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.is_empty() && name != "default" {
            targets.push(make_target(dir.join(CONFIG_FILE), name, &active));
        }
    }

    let chosen = if let Some(path) = selected {
        path.to_path_buf()
    } else if let Some(ref dir) = env_home {
        dir.join(CONFIG_FILE)
    } else if active != "default" && layout_root.join("profiles").join(&active).is_dir() {
        layout_root
            .join("profiles")
            .join(&active)
            .join(CONFIG_FILE)
    } else {
        default_cfg.clone()
    };

    if !targets.iter().any(|target| target.path == chosen) {
        let name = profile_name(&chosen, &layout_root);
        targets.push(make_target(chosen.clone(), name, &active));
    }

    let mut evidence = Vec::new();
    if chosen.is_file() {
        evidence.push(format!("发现配置文件: {}", chosen.display()));
    }
    let env_file = chosen.with_file_name(".env");
    if env_file.is_file() {
        evidence.push(format!("发现环境配置文件: {}", env_file.display()));
    }
    let soul_file = chosen.with_file_name("SOUL.md");
    if soul_file.is_file() {
        evidence.push(format!("发现提示词文件: {}", soul_file.display()));
    }
    if !named.is_empty() {
        evidence.push(format!("发现 {} 个命名 Profile", named.len()));
    }
    if selected.is_some() {
        evidence.push("使用手动指定的配置路径".into());
    }
    if let Some(binary) = binary {
        evidence.push(format!("发现客户端程序: {}", binary.display()));
    }

    let detected = !evidence.is_empty();
    let config_targets = if targets.len() > 1 || detected {
        targets
    } else {
        Vec::new()
    };

    Detection {
        path: chosen,
        detected,
        evidence,
        targets: config_targets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    #[test]
    fn discovers_default_and_named_profiles_with_active_profile() {
        test_support::isolated(
            concat!(module_path!(), "::discovers_default_and_named_profiles_with_active_profile"),
            || {
                let root = crate::paths::config_dir().join("hermes-home");
                let work = root.join("profiles").join("work");
                std::fs::create_dir_all(&work).unwrap();
                std::fs::write(root.join("config.yaml"), "model:\n  default: gpt-4o\n").unwrap();
                std::fs::write(work.join("config.yaml"), "model:\n  default: claude-opus-4-6\n")
                    .unwrap();
                std::fs::write(root.join("active_profile"), "work\n").unwrap();

                std::env::set_var("HERMES_HOME", &root);
                // When HERMES_HOME is explicitly set to root, chosen is root/config.yaml,
                // and both default + work profiles are listed as targets.
                let found = detect(None, None);
                assert!(found.detected);
                assert_eq!(found.path, root.join("config.yaml"));
                assert_eq!(found.targets.len(), 2);
                assert_eq!(found.targets[0].profile, "default");
                assert_eq!(found.targets[1].profile, "work");
                assert!(found.targets[1].label.contains("当前"));

                // Selecting the named profile explicitly preserves all sibling targets.
                let selected_work = work.join("config.yaml");
                let found_work = detect(None, Some(&selected_work));
                assert_eq!(found_work.path, selected_work);
                assert_eq!(found_work.targets.len(), 2);
                std::env::remove_var("HERMES_HOME");
            },
        );
    }

    #[test]
    fn validates_hermes_config_filenames() {
        assert!(validate_path(Path::new("/tmp/.hermes/config.yaml")));
        assert!(validate_path(Path::new("/tmp/.hermes/profiles/work/config.yml")));
        assert!(!validate_path(Path::new("/tmp/.hermes/settings.json")));
    }
}
