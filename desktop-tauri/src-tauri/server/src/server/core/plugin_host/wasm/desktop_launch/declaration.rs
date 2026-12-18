use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const CAPABILITY: &str = "desktop.launch.v1";
pub const CHECK: &str = "desktop.launch.check";
pub const PREPARE: &str = "desktop.launch.prepare";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub version: u32,
    pub clients: Vec<Client>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub id: String,
    pub label: String,
    pub platform: String,
    pub executables: Vec<String>,
    pub locations: Vec<Location>,
    pub identity: Identity,
    #[serde(default)]
    pub switch_only: bool,
    #[serde(default)]
    pub hot_switch: Option<HotSwitch>,
    #[serde(default)]
    pub proxy_launch: Option<ProxyLaunch>,
    pub resources: Vec<Resource>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyLaunch {
    pub kind: ProxyLaunchKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyLaunchKind {
    ChromiumEnv,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HotSwitch {
    pub service_executables: Vec<String>,
    #[serde(default = "default_respawn_timeout_ms")]
    pub respawn_timeout_ms: u64,
}

fn default_respawn_timeout_ms() -> u64 { 15_000 }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub root: Root,
    pub path: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    Home,
    AppData,
    LocalAppData,
    ProgramFiles,
    ProgramFilesX86,
    Installation,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Identity {
    JsonProduct { path: String, field: String, values: Vec<String> },
    PeProduct { values: Vec<String>, minimum_version: [u16; 3], absent: Vec<String> },
    Authenticode { signers: Vec<String> },
    ElfExecutable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub id: String,
    pub label: String,
    pub storage: Storage,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BaseLocation {
    pub location: Location,
    pub field: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Storage {
    JsonFile {
        location: Location,
        #[serde(default)]
        base_from: Option<BaseLocation>,
        fields: Vec<String>,
        #[serde(default)]
        prefixes: Vec<String>,
        #[serde(default)]
        create: bool,
    },
    Sqlite { location: Location, #[serde(default)] variants: Vec<Location>, table: String, key_column: String, value_column: String, keys: Vec<String> },
    Keyring { target: String, username: String },
    PresenceFile { location: Location },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialPlan {
    pub version: u32,
    pub client: String,
    pub expect: Value,
    pub changes: Vec<Change>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub resource: String,
    pub value: Value,
}

impl Drop for CredentialPlan {
    fn drop(&mut self) {
        super::wipe(&mut self.expect);
        for change in &mut self.changes { super::wipe(&mut change.value); }
    }
}

pub fn identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && !matches!(value, "__proto__" | "prototype" | "constructor")
}

pub fn json_field(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && value.trim() == value && !value.chars().any(char::is_control)
        && !matches!(value, "__proto__" | "prototype" | "constructor")
}

pub fn json_prefix(value: &str) -> bool {
    json_field(value) && value.len() >= 2 && value.ends_with(':')
}

pub fn text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

pub fn relative(value: &str) -> bool {
    !(value.is_empty() || value.len() > 1024 || value.contains(['\\', ':', '\0', '<', '>', '"', '|', '?', '*']))
        && !value.chars().any(char::is_control)
        && value.split('/').all(|part| {
            let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            !part.is_empty() && part != "." && part != ".." && !part.ends_with(['.', ' '])
                && !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !((base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4 && matches!(base.as_bytes()[3], b'1'..=b'9'))
        })
}

fn names(values: &[String], maximum: usize) -> bool {
    !values.is_empty() && values.len() <= maximum && values.iter().all(|value| text(value, 256))
        && values.iter().collect::<HashSet<_>>().len() == values.len()
}

fn resource_location(location: &Location) -> bool {
    if !relative(&location.path) || matches!(location.root, Root::ProgramFiles | Root::ProgramFilesX86) { return false; }
    let mut parts = location.path.split('/');
    let first = parts.next().unwrap_or("").to_ascii_lowercase();
    if first == ".zcode" {
        return parts.next().is_some_and(|second| second.eq_ignore_ascii_case("v2")) && parts.next().is_some();
    }
    !matches!(first.as_str(), "microsoft" | "windows" | "programs" | "temp" | ".ssh" | ".aws" | ".azure" | ".gnupg" | ".agent2api" | "google" | "mozilla")
        && location.path.split('/').count() >= 2
}

fn linux_root_allowed(root: Root, allow_installation: bool) -> bool {
    matches!(root, Root::Home) || (allow_installation && matches!(root, Root::Installation))
}

impl Declaration {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.clients.is_empty() || self.clients.len() > 8 { return Err("本机客户端声明的版本或数量无效".into()); }
        let mut clients = HashSet::new();
        for client in &self.clients {
            let is_windows = client.platform == "windows";
            let is_linux = client.platform == "linux";
            if !identifier(&client.id) || !clients.insert(&client.id) || !text(&client.label, 128)
                || (!is_windows && !is_linux) || !names(&client.executables, 8)
                || client.executables.iter().any(|name| !relative(name) || name.contains('/') || (is_windows && !name.to_ascii_lowercase().ends_with(".exe")))
                || client.locations.is_empty() || client.locations.len() > 16
                || client.locations.iter().any(|location| !relative(&location.path) || matches!(location.root, Root::Installation) || (is_linux && !linux_root_allowed(location.root, false)))
            { return Err("本机客户端名称、平台或程序范围无效".into()); }
            if is_linux && !client.switch_only {
                return Err("Linux 客户端目前仅支持仅切换凭证模式".into());
            }
            match &client.identity {
                Identity::JsonProduct { path, field, values } if relative(path) && identifier(field) && names(values, 8) => {},
                Identity::PeProduct { values, absent, .. } if is_windows && names(values, 8) && !absent.is_empty() && absent.len() <= 8 && absent.iter().all(|path| relative(path)) => {},
                Identity::Authenticode { signers } if is_windows && names(signers, 8) => {},
                Identity::ElfExecutable if is_linux => {},
                _ => return Err("本机客户端身份校验声明无效".into()),
            }
            if client.switch_only && (client.hot_switch.is_some() || client.proxy_launch.is_some()) {
                return Err("仅切换凭证的客户端不支持在线重载或代理启动".into());
            }
            if let Some(hot_switch) = &client.hot_switch {
                if !names(&hot_switch.service_executables, 8)
                    || hot_switch.service_executables.iter().any(|name| !relative(name) || name.contains('/') || !name.to_ascii_lowercase().ends_with(".exe")
                        || client.executables.iter().any(|main_name| main_name.eq_ignore_ascii_case(name)))
                    || !(1_000..=30_000).contains(&hot_switch.respawn_timeout_ms)
                {
                    return Err("本机客户端在线切换配置无效".into());
                }
            }
            let mut resources = HashSet::new();
            if client.resources.is_empty() || client.resources.len() > 8 { return Err("本机凭证资源数量无效".into()); }
            for resource in &client.resources {
                if !identifier(&resource.id) || !resources.insert(&resource.id) || !text(&resource.label, 128) { return Err("本机凭证资源标识无效".into()); }
                match &resource.storage {
                    Storage::JsonFile { location, base_from, fields, prefixes, .. }
                        if resource_location(location)
                            && (!is_linux || linux_root_allowed(location.root, true))
                            && base_from.as_ref().is_none_or(|base| resource_location(&base.location) && (!is_linux || linux_root_allowed(base.location.root, true)) && identifier(&base.field))
                            && names(fields, 32)
                            && fields.iter().all(|field| json_field(field))
                            && prefixes.len() <= 16
                            && prefixes.iter().all(|prefix| json_prefix(prefix))
                            && prefixes.iter().collect::<HashSet<_>>().len() == prefixes.len()
                            && fields.iter().all(|field| !prefixes.iter().any(|prefix| field.starts_with(prefix))) => {},
                    Storage::Sqlite { location, variants, table, key_column, value_column, keys } if resource_location(location)
                        && (!is_linux || linux_root_allowed(location.root, true))
                        && variants.len() <= 8 && variants.iter().all(|loc| resource_location(loc) && (!is_linux || linux_root_allowed(loc.root, true)))
                        && [table, key_column, value_column].iter().all(|value| identifier(value)) && names(keys, 32) => {},
                    Storage::Keyring { target, username } if is_windows && text(target, 256) && target.contains(':') && text(username, 128) => {},
                    Storage::PresenceFile { location } if resource_location(location) && (!is_linux || linux_root_allowed(location.root, true)) => {},
                    _ => return Err("本机凭证写入范围无效".into()),
                }
            }
        }
        Ok(())
    }

    pub fn summary(&self) -> Value {
        json!({ "version": self.version, "clients": self.clients.iter().map(|client| json!({
            "id": client.id, "label": client.label, "platform": client.platform,
        })).collect::<Vec<_>>() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_switch_only_authenticode_client_and_rejects_conflicts() {
        let valid: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli",
                "label": "Antigravity CLI (agy)",
                "platform": "windows",
                "switch_only": true,
                "executables": ["agy.exe"],
                "locations": [{"root": "local_app_data", "path": "agy/bin/agy.exe"}],
                "identity": {"kind": "authenticode", "signers": ["Google LLC"]},
                "resources": [{"id": "oauth", "label": "Antigravity 登录凭证", "storage": {"kind": "keyring", "target": "gemini:antigravity", "username": "antigravity"}}]
            }]
        })).expect("valid cli declaration");
        valid.validate().expect("cli declaration should validate");
        assert_eq!(valid.summary(), json!({
            "version": 1,
            "clients": [{"id": "cli", "label": "Antigravity CLI (agy)", "platform": "windows"}]
        }));

        #[cfg(windows)]
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let agy = std::path::PathBuf::from(local).join("agy").join("bin").join("agy.exe");
            if agy.is_file() {
                let detected = super::super::paths::detect(&valid.clients[0], "")
                    .expect("detect local agy.exe");
                let detected_path = detected.as_deref().expect("local agy.exe should be detected");
                assert!(
                    super::super::paths::same(detected_path, &agy),
                    "expected {}, got {}",
                    agy.display(),
                    detected_path.display()
                );
            }
        }

        let conflict: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli",
                "label": "Antigravity CLI (agy)",
                "platform": "windows",
                "switch_only": true,
                "executables": ["agy.exe"],
                "locations": [{"root": "local_app_data", "path": "agy/bin/agy.exe"}],
                "identity": {"kind": "authenticode", "signers": ["Google LLC"]},
                "proxy_launch": {"kind": "chromium_env"},
                "resources": [{"id": "oauth", "label": "Antigravity 登录凭证", "storage": {"kind": "keyring", "target": "gemini:antigravity", "username": "antigravity"}}]
            }]
        })).expect("conflict cli declaration");
        assert!(conflict.validate().unwrap_err().contains("仅切换凭证"));
    }

    #[test]
    fn validates_linux_switch_only_cli_and_rejects_invalid_linux_declarations() {
        let valid: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli-linux",
                "label": "Antigravity CLI (agy)",
                "platform": "linux",
                "switch_only": true,
                "executables": ["agy"],
                "locations": [{"root": "home", "path": ".local/bin/agy"}],
                "identity": {"kind": "elf_executable"},
                "resources": [{
                    "id": "oauth",
                    "label": "Antigravity CLI 登录凭证",
                    "storage": {
                        "kind": "json_file",
                        "location": {"root": "home", "path": ".gemini/antigravity-cli/antigravity-oauth-token"},
                        "create": true,
                        "fields": ["token", "auth_method", "id_token", "id_token_email"]
                    }
                }]
            }]
        })).expect("valid linux cli declaration");
        valid.validate().expect("linux cli declaration should validate");
        assert_eq!(valid.summary(), json!({
            "version": 1,
            "clients": [{"id": "cli-linux", "label": "Antigravity CLI (agy)", "platform": "linux"}]
        }));

        let not_switch_only: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli-linux",
                "label": "Antigravity CLI (agy)",
                "platform": "linux",
                "executables": ["agy"],
                "locations": [{"root": "home", "path": ".local/bin/agy"}],
                "identity": {"kind": "elf_executable"},
                "resources": [{
                    "id": "oauth",
                    "label": "Antigravity CLI 登录凭证",
                    "storage": {
                        "kind": "json_file",
                        "location": {"root": "home", "path": ".gemini/antigravity-cli/antigravity-oauth-token"},
                        "create": true,
                        "fields": ["token", "auth_method"]
                    }
                }]
            }]
        })).expect("non-switch-only linux");
        assert!(not_switch_only.validate().unwrap_err().contains("仅切换凭证"));

        let keyring_linux: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli-linux",
                "label": "Antigravity CLI (agy)",
                "platform": "linux",
                "switch_only": true,
                "executables": ["agy"],
                "locations": [{"root": "home", "path": ".local/bin/agy"}],
                "identity": {"kind": "elf_executable"},
                "resources": [{
                    "id": "oauth",
                    "label": "Antigravity CLI 登录凭证",
                    "storage": {"kind": "keyring", "target": "gemini:antigravity", "username": "antigravity"}
                }]
            }]
        })).expect("keyring on linux");
        assert!(keyring_linux.validate().is_err());
    }

    #[test]
    fn validates_presence_file_on_windows_and_linux_and_rejects_unsafe_paths() {
        let win_decl: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "classic",
                "label": "Antigravity",
                "platform": "windows",
                "executables": ["Antigravity.exe"],
                "locations": [{"root": "local_app_data", "path": "Programs/Antigravity/Antigravity.exe"}],
                "identity": {"kind": "pe_product", "values": ["Antigravity"], "minimum_version": [2, 0, 0], "absent": ["resources/app/product.json"]},
                "resources": [
                    {"id": "oauth", "label": "Antigravity 登录凭证", "storage": {"kind": "keyring", "target": "gemini:antigravity", "username": "antigravity"}},
                    {"id": "unified_session", "label": "统一登录标记", "storage": {"kind": "presence_file", "location": {"root": "home", "path": ".gemini/antigravity-unified-session"}}},
                    {"id": "unified_oauth", "label": "统一登录凭证", "storage": {"kind": "keyring", "target": "gemini:antigravity-unified", "username": "antigravity-unified"}}
                ]
            }]
        })).expect("windows presence_file");
        win_decl.validate().expect("windows presence_file should validate");

        let linux_decl: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli-linux",
                "label": "Antigravity CLI (agy)",
                "platform": "linux",
                "switch_only": true,
                "executables": ["agy"],
                "locations": [{"root": "home", "path": ".local/bin/agy"}],
                "identity": {"kind": "elf_executable"},
                "resources": [
                    {"id": "oauth", "label": "Antigravity CLI 登录凭证", "storage": {"kind": "json_file", "location": {"root": "home", "path": ".gemini/antigravity-cli/antigravity-oauth-token"}, "create": true, "fields": ["token", "auth_method"]}},
                    {"id": "unified_session", "label": "统一登录标记", "storage": {"kind": "presence_file", "location": {"root": "home", "path": ".gemini/antigravity-unified-session"}}}
                ]
            }]
        })).expect("linux presence_file");
        linux_decl.validate().expect("linux presence_file should validate");

        let unsafe_decl: Declaration = serde_json::from_value(json!({
            "version": 1,
            "clients": [{
                "id": "cli-linux",
                "label": "Antigravity CLI (agy)",
                "platform": "linux",
                "switch_only": true,
                "executables": ["agy"],
                "locations": [{"root": "home", "path": ".local/bin/agy"}],
                "identity": {"kind": "elf_executable"},
                "resources": [
                    {"id": "bad", "label": "bad", "storage": {"kind": "presence_file", "location": {"root": "home", "path": ".ssh/authorized_keys"}}}
                ]
            }]
        })).expect("unsafe presence_file");
        assert!(unsafe_decl.validate().is_err());
    }
}
