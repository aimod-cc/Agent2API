use std::path::PathBuf;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ,
    REG_VALUE_TYPE,
};

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn text(key: &Key, name: &str) -> Option<String> {
    let name = wide(name);
    let mut kind = REG_VALUE_TYPE::default();
    let mut bytes = 0u32;
    unsafe {
        if RegQueryValueExW(
            key.0,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut bytes),
        )
        .0 != 0
            || !matches!(kind, REG_SZ | REG_EXPAND_SZ)
            || bytes > 65536
            || bytes % 2 != 0
        {
            return None;
        }
        let mut data = vec![0u16; bytes as usize / 2 + 1];
        if RegQueryValueExW(
            key.0,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(data.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .0 != 0
        {
            return None;
        }
        let end = data
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(data.len());
        String::from_utf16(&data[..end]).ok()
    }
}

fn is_dsh_display_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("deepseek harness")
        || lower.contains("deepseek-harness")
        || matches!(lower.as_str(), "dsh" | "dsh desktop" | "dsh next" | "dsh-desktop")
}

fn extract_exe_dir(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split_once('"').map(|(path, _)| path).unwrap_or(rest)
    } else {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe") {
            let end = pos + 4;
            if end == trimmed.len()
                || trimmed.as_bytes()[end].is_ascii_whitespace()
                || trimmed.as_bytes()[end] == b','
            {
                &trimmed[..end]
            } else {
                trimmed
            }
        } else {
            trimmed
        }
    };
    let cleaned = candidate
        .rsplit_once(',')
        .filter(|(_, index)| index.trim().parse::<i32>().is_ok())
        .map(|(path, _)| path)
        .unwrap_or(candidate)
        .trim()
        .trim_matches('"');
    let path = PathBuf::from(cleaned);
    if path.is_absolute()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(PathBuf::from);
    }
    None
}

fn read_registry_dir(hive: HKEY, subkey: &str, value_name: &str, is_exe_cmd: bool) -> Option<PathBuf> {
    let subkey = wide(subkey);
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let mut handle = HKEY::default();
        unsafe {
            if RegOpenKeyExW(
                hive,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_READ | view,
                &mut handle,
            )
            .0 != 0
            {
                continue;
            }
        }
        let key = Key(handle);
        let value = if value_name.is_empty() {
            text_default(&key)
        } else {
            text(&key, value_name)
        };
        if let Some(raw) = value {
            if is_exe_cmd {
                if let Some(dir) = extract_exe_dir(&raw) {
                    return Some(dir);
                }
            } else if !raw.trim().is_empty() {
                return Some(PathBuf::from(raw.trim().trim_matches('"')));
            }
        }
    }
    None
}

fn text_default(key: &Key) -> Option<String> {
    let mut kind = REG_VALUE_TYPE::default();
    let mut bytes = 0u32;
    unsafe {
        if RegQueryValueExW(
            key.0,
            PCWSTR::null(),
            None,
            Some(&mut kind),
            None,
            Some(&mut bytes),
        )
        .0 != 0
            || !matches!(kind, REG_SZ | REG_EXPAND_SZ)
            || bytes > 65536
            || bytes % 2 != 0
        {
            return None;
        }
        let mut data = vec![0u16; bytes as usize / 2 + 1];
        if RegQueryValueExW(
            key.0,
            PCWSTR::null(),
            None,
            Some(&mut kind),
            Some(data.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .0 != 0
        {
            return None;
        }
        let end = data
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(data.len());
        String::from_utf16(&data[..end]).ok()
    }
}

pub fn desktop_roots() -> Vec<PathBuf> {
    let uninstall = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall");
    let mut roots = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for subkey in [
            "Software\\Classes\\dsh\\shell\\open\\command",
            "Software\\Classes\\deepseek-harness\\shell\\open\\command",
        ] {
            if let Some(dir) = read_registry_dir(hive, subkey, "", true) {
                roots.push(dir);
            }
        }
        for subkey in [
            "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\DeepSeek Harness.exe",
            "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\dsh-desktop.exe",
        ] {
            if let Some(dir) = read_registry_dir(hive, subkey, "Path", false) {
                roots.push(dir);
            }
            if let Some(dir) = read_registry_dir(hive, subkey, "", true) {
                roots.push(dir);
            }
        }
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut handle = HKEY::default();
            unsafe {
                if RegOpenKeyExW(
                    hive,
                    PCWSTR(uninstall.as_ptr()),
                    None,
                    KEY_READ | view,
                    &mut handle,
                )
                .0 != 0
                {
                    continue;
                }
            }
            let parent = Key(handle);
            for index in 0..4096 {
                let mut name = [0u16; 512];
                let mut length = name.len() as u32;
                let status = unsafe {
                    RegEnumKeyExW(
                        parent.0,
                        index,
                        Some(PWSTR(name.as_mut_ptr())),
                        &mut length,
                        None,
                        None,
                        None,
                        None,
                    )
                };
                if status.0 == 259 {
                    break;
                }
                if status.0 != 0 {
                    continue;
                }
                let mut handle = HKEY::default();
                unsafe {
                    if RegOpenKeyExW(
                        parent.0,
                        PCWSTR(name.as_ptr()),
                        None,
                        KEY_READ | view,
                        &mut handle,
                    )
                    .0 != 0
                    {
                        continue;
                    }
                }
                let key = Key(handle);
                if !text(&key, "DisplayName").is_some_and(|name| is_dsh_display_name(&name)) {
                    continue;
                }
                if let Some(dir) = text(&key, "InstallLocation").filter(|dir| !dir.trim().is_empty()) {
                    roots.push(PathBuf::from(dir.trim().trim_matches('"')));
                }
                for value_name in ["DisplayIcon", "UninstallString", "QuietUninstallString"] {
                    if let Some(raw) = text(&key, value_name) {
                        if let Some(dir) = extract_exe_dir(&raw) {
                            roots.push(dir);
                        }
                    }
                }
            }
        }
    }
    roots.sort();
    roots.dedup();
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_dsh_display_name_variants_case_insensitively() {
        assert!(is_dsh_display_name("DeepSeek Harness"));
        assert!(is_dsh_display_name("DeepSeek Harness 0.2.2-rc.5"));
        assert!(is_dsh_display_name("deepseek-harness"));
        assert!(is_dsh_display_name("DSH Desktop"));
        assert!(!is_dsh_display_name("DeepSeek Chat"));
        assert!(!is_dsh_display_name("VS Code"));
    }

    #[test]
    fn extracts_directory_from_quoted_and_unquoted_exe_commands() {
        assert_eq!(
            extract_exe_dir(r#""D:\Program Files\deepseek\Uninstall DeepSeek Harness.exe" /allusers /S"#),
            Some(PathBuf::from(r"D:\Program Files\deepseek"))
        );
        assert_eq!(
            extract_exe_dir(r"D:\Apps\DSH\DeepSeek Harness.exe,0"),
            Some(PathBuf::from(r"D:\Apps\DSH"))
        );
        assert_eq!(
            extract_exe_dir(r"D:\Apps\DSH\DeepSeek Harness.exe --open-url"),
            Some(PathBuf::from(r"D:\Apps\DSH"))
        );
        assert_eq!(extract_exe_dir("msiexec.exe /x {1234}"), None);
        assert_eq!(extract_exe_dir(""), None);
    }
}
