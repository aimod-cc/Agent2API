use std::path::{Component, Path, PathBuf};

use super::declaration::{BaseLocation, Client, Identity, Location, Root};
use crate::server::core::agents::files;

fn local_path(path: &Path) -> Result<PathBuf, String> {
    if !cfg!(windows) { return Ok(path.to_path_buf()); }
    let text = path.to_str().ok_or("本机客户端路径无效")?;
    let text = text.strip_prefix("\\\\?\\").unwrap_or(text);
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || !matches!(bytes[2], b'\\' | b'/')
        || text[2..].contains([':', '<', '>', '"', '|', '?', '*']) || text.chars().any(char::is_control) {
        return Err("本机客户端必须位于本地磁盘".into());
    }
    for part in text[3..].split(['\\', '/']).filter(|part| !part.is_empty()) {
        let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if part == "." || part == ".." || part.ends_with(['.', ' '])
            || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4 && matches!(base.as_bytes()[3], b'1'..=b'9') {
            return Err("本机客户端路径无效".into());
        }
    }
    Ok(PathBuf::from(text))
}

pub fn same(a: &Path, b: &Path) -> bool {
    if !cfg!(windows) { return a == b; }
    match (local_path(a), local_path(b)) {
        (Ok(a), Ok(b)) => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}

pub fn checked(path: &Path, missing: bool) -> Result<PathBuf, String> {
    let path = local_path(path)?;
    if !path.is_absolute() || path.components().any(|part| matches!(part, Component::ParentDir | Component::CurDir)) {
        return Err("本机客户端路径无效".into());
    }
    let mut current = Some(path.as_path());
    while let Some(part) = current {
        match std::fs::symlink_metadata(part) {
            Ok(meta) => {
                if meta.file_type().is_symlink() { return Err("本机客户端路径不能经过链接".into()); }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 { return Err("本机客户端路径不能经过重定向目录".into()); }
                }
            }
            Err(error) if missing && error.kind() == std::io::ErrorKind::NotFound => {},
            Err(_) => return Err("本机客户端文件不存在或不可读".into()),
        }
        current = part.parent().filter(|parent| !parent.as_os_str().is_empty());
    }
    local_path(&files::target(&path)?)
}

pub fn root(root: Root, executable: Option<&Path>) -> Result<PathBuf, String> {
    let name = match root {
        Root::Home => if cfg!(windows) { "USERPROFILE" } else { "HOME" },
        Root::AppData => "APPDATA", Root::LocalAppData => "LOCALAPPDATA",
        Root::ProgramFiles => "ProgramFiles", Root::ProgramFilesX86 => "ProgramFiles(x86)",
        Root::Installation => return executable.and_then(Path::parent).map(Path::to_path_buf).ok_or_else(|| "客户端安装目录不可用".into()),
    };
    std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute())
        .ok_or_else(|| "当前用户的客户端目录不可用".into())
}

pub fn location(location: &Location, executable: Option<&Path>) -> Result<PathBuf, String> {
    let root = root(location.root, executable)?;
    let mut path = root;
    for part in location.path.split('/') { path.push(part); }
    checked(&path, true)
}

pub fn location_with_base(target: &Location, base_from: Option<&BaseLocation>, executable: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(base) = base_from {
        let setting_path = location(&base.location, executable)?;
        if setting_path.is_file() {
            if let Some(bytes) = files::read_limited(&setting_path, 256 * 1024)? {
                let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "客户端设置文件格式不支持")?;
                if let Some(dir) = value.get(&base.field).and_then(serde_json::Value::as_str).map(str::trim).filter(|dir| !dir.is_empty()) {
                    let mut path = checked(Path::new(dir), true)?;
                    for part in target.path.split('/') { path.push(part); }
                    return checked(&path, true);
                }
            }
        }
    }
    location(target, executable)
}

fn verify_elf_executable(path: &Path) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("当前平台不支持校验 Linux 客户端程序".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|_| "无法读取客户端程序权限".to_string())?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err("客户端程序缺少可执行权限".into());
        }
    }
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|_| "客户端程序不可读")?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|_| "客户端程序不是有效的 Linux 可执行文件")?;
    if &magic != b"\x7fELF" {
        return Err("所选程序不是有效的 Linux 可执行文件".into());
    }
    Ok(())
}

fn resolve_candidate(path: &Path) -> Result<PathBuf, String> {
    if !cfg!(windows) {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return std::fs::canonicalize(path).map_err(|_| "客户端程序链接无法解析".into());
            }
        }
    }
    Ok(path.to_path_buf())
}

pub fn identity(client: &Client, executable: &Path) -> Result<(), String> {
    let checked = checked(executable, false)?;
    if !checked.is_file() || !executable.file_name().and_then(|name| name.to_str()).is_some_and(|name|
        client.executables.iter().any(|allowed| name.eq_ignore_ascii_case(allowed))) {
        return Err("所选程序不是插件声明的客户端".into());
    }
    match &client.identity {
        Identity::JsonProduct { path, field, values } => {
            let path = location(&Location { root: Root::Installation, path: path.clone() }, Some(executable))?;
            let bytes = files::read_limited(&path, 256 * 1024)?.ok_or("客户端身份文件不存在")?;
            let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "客户端身份文件格式不支持")?;
            if !value[field].as_str().is_some_and(|name| values.iter().any(|allowed| name.eq_ignore_ascii_case(allowed))) {
                return Err("客户端身份不符，未切换凭证".into());
            }
        }
        Identity::PeProduct { values, minimum_version, absent } => {
            for path in absent {
                let path = location(&Location { root: Root::Installation, path: path.clone() }, Some(executable))?;
                if path.exists() { return Err("该程序使用另一种客户端布局，请选择对应客户端类型".into()); }
            }
            let (product, version) = super::windows::product(executable)?;
            if !values.iter().any(|value| product.eq_ignore_ascii_case(value)) || version < *minimum_version {
                return Err("客户端身份或版本不支持，未切换凭证".into());
            }
        }
        Identity::Authenticode { signers } => {
            super::windows::verify_authenticode(&checked, signers)?;
        }
        Identity::ElfExecutable => {
            verify_elf_executable(&checked)?;
        }
    }
    Ok(())
}

pub fn resolve_override(client: &Client, override_path: &str) -> Result<PathBuf, String> {
    let path = resolve_candidate(&PathBuf::from(override_path))?;
    identity(client, &path)?;
    checked(&path, false)
}

fn is_agy_cli_client(client: &Client) -> bool {
    matches!(client.id.as_str(), "cli" | "cli-linux")
        && client
            .executables
            .iter()
            .any(|name| name.eq_ignore_ascii_case("agy") || name.eq_ignore_ascii_case("agy.exe"))
}

fn try_detected_candidate(client: &Client, candidate: &Path, canonicalize_non_windows: bool) -> Option<PathBuf> {
    let resolved = if !cfg!(windows) && canonicalize_non_windows {
        std::fs::canonicalize(candidate).ok()?
    } else {
        resolve_candidate(candidate).ok()?
    };
    if resolved.is_file() && identity(client, &resolved).is_ok() {
        return checked(&resolved, false).ok();
    }
    None
}

pub fn detect(client: &Client, override_path: &str) -> Result<Option<PathBuf>, String> {
    if !override_path.is_empty() {
        return resolve_override(client, override_path).map(Some);
    }
    for path in super::windows::running_executables(&client.executables, client.switch_only)? {
        if identity(client, &path).is_ok() { return checked(&path, false).map(Some); }
    }
    for candidate in &client.locations {
        let Ok(path) = location(candidate, None) else { continue; };
        if path.exists() && identity(client, &path).is_ok() { return checked(&path, false).map(Some); }
    }
    if cfg!(windows) {
        for drive in b'C'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", drive as char));
            if !root.exists() { continue; }
            for candidate in &client.locations {
                let Some(dir) = (match candidate.root {
                    Root::ProgramFiles => Some("Program Files"),
                    Root::ProgramFilesX86 => Some("Program Files (x86)"),
                    _ => None,
                }) else { continue; };
                let mut path = root.join(dir);
                for part in candidate.path.split('/') { path.push(part); }
                if path.exists() && identity(client, &path).is_ok() { return checked(&path, false).map(Some); }
            }
        }
        if let Some(raw_path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&raw_path) {
                if !dir.is_absolute() { continue; }
                for name in &client.executables {
                    let path = dir.join(name);
                    if path.is_file() && identity(client, &path).is_ok() {
                        return checked(&path, false).map(Some);
                    }
                }
            }
        }
    } else if cfg!(target_os = "linux") {
        let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).filter(|dir| dir.is_absolute()).collect())
            .unwrap_or_default();
        let usr_local = PathBuf::from("/usr/local/bin");
        if !search_dirs.contains(&usr_local) {
            search_dirs.push(usr_local);
        }
        for dir in search_dirs {
            for name in &client.executables {
                let candidate = dir.join(name);
                let Ok(resolved) = resolve_candidate(&candidate) else { continue; };
                if resolved.is_file() && identity(client, &resolved).is_ok() {
                    return checked(&resolved, false).map(Some);
                }
            }
        }
    }
    if is_agy_cli_client(client) {
        if let Some(env_path) = std::env::var("AGY_PATH")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        {
            if let Some(found) = try_detected_candidate(client, Path::new(&env_path), true) {
                return Ok(Some(found));
            }
        }
        let managed = super::super::antigravity_acp::managed_binary_path();
        if let Some(found) = try_detected_candidate(client, &managed, true) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_client(id: &str, executables: &[&str]) -> Client {
        Client {
            id: id.into(),
            label: id.into(),
            platform: "linux".into(),
            executables: executables.iter().map(|s| (*s).into()).collect(),
            locations: Vec::new(),
            identity: Identity::ElfExecutable,
            switch_only: true,
            hot_switch: None,
            proxy_launch: None,
            resources: Vec::new(),
        }
    }

    #[test]
    fn is_agy_cli_client_matches_only_cli_variants() {
        assert!(is_agy_cli_client(&stub_client("cli-linux", &["agy"])));
        assert!(is_agy_cli_client(&stub_client("cli", &["agy.exe"])));
        assert!(!is_agy_cli_client(&stub_client("classic", &["Antigravity.exe"])));
        assert!(!is_agy_cli_client(&stub_client("ide", &["Antigravity IDE.exe"])));
        assert!(!is_agy_cli_client(&stub_client("cli", &["codex.exe"])));
    }
}
