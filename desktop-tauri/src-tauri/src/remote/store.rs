//! 桌面连接档案独立于网关数据库：远端模式不需要启动本机网关，整库备份也不会带走其他服务器的登录态。
use crate::server::core::{
    agents::files::write_atomic,
    crypto::{self, SecretScope},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    sync::{Mutex, MutexGuard, OnceLock},
};

pub const LOCAL: &str = "local";
const CHANGED: &str = "服务器已切换，请重新操作";

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty", rename = "entryPath")]
    pub entry_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    sealed: String,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Credential {
    pub label: String,
    pub key: String,
    pub access: String,
    pub refresh: String,
    pub expires_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientChannels {
    pub stable: bool,
    pub beta: bool,
}

pub const CLIENT_UPDATE_MIN_INTERVAL: u64 = 1;
pub const CLIENT_UPDATE_MAX_INTERVAL: u64 = 1440;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientUpdateSchedule {
    pub enabled: bool,
    pub interval: u64,
}

impl Default for ClientUpdateSchedule {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: crate::server::config::DEFAULT_UPDATE_CHECK_MINUTES as u64,
        }
    }
}

impl ClientUpdateSchedule {
    pub fn normalized(self) -> Self {
        Self {
            enabled: self.enabled,
            interval: self
                .interval
                .clamp(CLIENT_UPDATE_MIN_INTERVAL, CLIENT_UPDATE_MAX_INTERVAL),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Profiles {
    servers: Vec<Profile>,
    last: String,
    next: Option<String>,
    auto_connect_last: bool,
    remember_remote_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_update_channels: Option<ClientChannels>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_update_schedule: Option<ClientUpdateSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_update_proxy: Option<Value>,
}
impl Default for Profiles {
    fn default() -> Self {
        Self {
            servers: vec![],
            last: LOCAL.into(),
            next: None,
            auto_connect_last: true,
            remember_remote_session: true,
            client_update_channels: None,
            client_update_schedule: None,
            client_update_proxy: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct Runtime {
    profiles: Profiles,
    active: String,
    generation: u64,
    session_revision: u64,
    switching: bool,
    credentials: HashMap<String, Credential>,
}

static STATE: OnceLock<Mutex<Runtime>> = OnceLock::new();
static CLIENT_VERSION: OnceLock<String> = OnceLock::new();

pub fn set_client_version(version: String) {
    let trimmed = version.trim();
    if !trimmed.is_empty() {
        let _ = CLIENT_VERSION.set(trimmed.to_string());
    }
}

pub fn client_version() -> &'static str {
    CLIENT_VERSION
        .get()
        .map(String::as_str)
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

pub fn client_update_channels() -> Option<ClientChannels> {
    lock().ok().and_then(|s| s.profiles.client_update_channels)
}

pub fn set_client_update_channels(stable: bool, beta: bool) -> Result<ClientChannels, String> {
    let normalized = ClientChannels {
        stable: stable || !beta,
        beta,
    };
    change(|s| {
        s.profiles.client_update_channels = Some(normalized);
        Ok(normalized)
    })
}

pub fn client_update_schedule() -> ClientUpdateSchedule {
    lock()
        .ok()
        .and_then(|s| s.profiles.client_update_schedule)
        .unwrap_or_default()
        .normalized()
}

pub fn set_client_update_schedule(
    enabled: Option<bool>,
    interval: Option<u64>,
) -> Result<ClientUpdateSchedule, String> {
    change(|s| {
        let prev = s
            .profiles
            .client_update_schedule
            .unwrap_or_default()
            .normalized();
        let next = ClientUpdateSchedule {
            enabled: enabled.unwrap_or(prev.enabled),
            interval: interval.unwrap_or(prev.interval),
        }
        .normalized();
        s.profiles.client_update_schedule = Some(next);
        Ok(next)
    })
}

pub fn client_update_proxy() -> Option<Value> {
    lock()
        .ok()
        .and_then(|s| s.profiles.client_update_proxy.clone())
}

pub fn set_client_update_proxy(proxy: Option<Value>) -> Result<Option<Value>, String> {
    change(|s| {
        s.profiles.client_update_proxy = proxy.clone();
        Ok(proxy)
    })
}
fn file() -> std::path::PathBuf {
    crate::gateway::config_dir().join("desktop-connections.json")
}
fn lock() -> Result<MutexGuard<'static, Runtime>, String> {
    STATE
        .get()
        .ok_or("桌面连接尚未初始化")?
        .lock()
        .map_err(|_| "桌面连接状态不可用".into())
}

pub fn initialize() -> Result<bool, String> {
    let mut profiles: Profiles = match fs::read(file()) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "无法读取桌面服务器列表，请检查 desktop-connections.json")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Profiles::default(),
        Err(e) => return Err(format!("无法读取服务器列表：{e}")),
    };
    let next = profiles.next.take();
    let active = next.clone().unwrap_or_else(|| {
        if profiles.auto_connect_last {
            profiles.last.clone()
        } else {
            LOCAL.into()
        }
    });
    if active != LOCAL && !profiles.servers.iter().any(|p| p.id == active) {
        return Err("上次选择的服务器不在列表中".into());
    }
    let mut credentials = HashMap::new();
    for profile in &profiles.servers {
        if normalize(&profile.base)? != profile.base {
            return Err("已保存的服务器地址无效".into());
        }
        if profiles.remember_remote_session && !profile.sealed.is_empty() {
            if let Ok(bytes) = crypto::open(&profile.sealed, SecretScope::DesktopConnections) {
                if let Ok((base, credential)) =
                    serde_json::from_slice::<(String, Credential)>(&bytes)
                {
                    if base == profile.base {
                        credentials.insert(profile.id.clone(), credential);
                    }
                }
            }
        }
    }
    if next.is_some() {
        persist(&profiles)?;
    }
    STATE
        .set(Mutex::new(Runtime {
            profiles,
            active,
            generation: 1,
            session_revision: 1,
            credentials,
            switching: false,
        }))
        .map_err(|_| "桌面连接已初始化".to_string())?;
    Ok(next.is_some())
}

fn persist(profiles: &Profiles) -> Result<(), String> {
    let path = file();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    write_atomic(
        &path,
        &serde_json::to_vec(profiles).map_err(|e| e.to_string())?,
    )
}

// 写盘成功后才发布内存状态；锁内不做网络请求。
pub fn change<T>(f: impl FnOnce(&mut Runtime) -> Result<T, String>) -> Result<T, String> {
    let mut state = lock()?;
    let mut next = state.clone();
    let result = f(&mut next)?;
    persist(&next.profiles)?;
    *state = next;
    Ok(result)
}

pub fn remote() -> bool {
    STATE
        .get()
        .is_some_and(|s| s.lock().map(|s| s.active != LOCAL).unwrap_or(true))
}
pub fn snapshot() -> Result<Value, String> {
    Ok(lock()?.public())
}
pub fn page() -> String {
    lock()
        .map(|s| s.page())
        .unwrap_or_else(|_| "index.html".into())
}
pub fn current(expected: Option<&str>) -> Result<(Profile, String, Option<Credential>), String> {
    let state = lock()?;
    state.check(expected)?;
    let p = state.profile(&state.active)?.clone();
    Ok((
        p.clone(),
        state.identity(),
        state.credentials.get(&p.id).cloned(),
    ))
}
pub fn check(expected: Option<&str>) -> Result<(), String> {
    lock()?.check(expected)
}
pub fn session_revision() -> u64 {
    lock().map(|s| s.session_revision).unwrap_or(0)
}
pub fn base_for_connection(expected: Option<&str>) -> Result<String, String> {
    Ok(current(expected)?.0.base)
}
/// 返回当前已登录远端服务器的档案与连接标识（未登录、正在切换或本机模式返回 None）。
pub fn active_authenticated() -> Option<(Profile, String)> {
    let state = lock().ok()?;
    if state.switching || state.active == LOCAL {
        return None;
    }
    let profile = state.profile(&state.active).ok()?.clone();
    state.credentials.get(&profile.id)?;
    Some((profile, state.identity()))
}

pub fn normalize(raw: &str) -> Result<String, String> {
    let error = "请输入有效的 HTTP(S) 服务器地址，例如 192.168.1.10:3065";
    let raw = raw.trim();
    let value = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("http://{raw}")
    };
    let authority = value
        .split_once("://")
        .ok_or(error)?
        .1
        .trim_end_matches('/');
    if authority.is_empty()
        || authority.contains(['/', '?', '#', '@', '\\'])
        || authority.chars().any(char::is_whitespace)
        || authority.ends_with(':')
    {
        return Err(error.into());
    }
    let url = url::Url::parse(&value).map_err(|_| error)?;
    if !matches!(url.scheme(), "http" | "https") || url.port() == Some(0) {
        return Err(error.into());
    }
    let host = url.host_str().ok_or(error)?;
    let explicit = authority
        .strip_prefix('[')
        .and_then(|v| v.split_once(']').map(|(_, rest)| !rest.is_empty()))
        .unwrap_or_else(|| authority.contains(':'));
    let port = if url.scheme() == "http" && !explicit {
        Some(3065)
    } else {
        url.port_or_known_default()
    };
    Ok(match (url.scheme(), port) {
        // 保留显式 80，以免第二次规范化时按默认网关端口补成 3065。
        ("https", Some(443)) => format!("https://{host}"),
        (scheme, Some(port)) => format!("{scheme}://{host}:{port}"),
        _ => return Err(error.into()),
    })
}

pub fn normalize_entry_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('/').trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    crate::server::access::safe_entry::normalize_entry_path(trimmed)
}

/// 解析用户输入的服务器地址与可选安全入口：
/// 若地址框中直接粘贴了单段路径（如 `https://gw.example.com/secret-8a3f`）且安全入口框留空，
/// 自动将其拆分为 `(规范化基址, 安全入口)`。
pub fn parse_base_and_entry(raw_base: &str, raw_entry: &str) -> Result<(String, String), String> {
    let explicit_entry = normalize_entry_path(raw_entry)?;
    if let Ok(base) = normalize(raw_base) {
        return Ok((base, explicit_entry));
    }
    let trimmed = raw_base.trim();
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    if let Ok(url) = url::Url::parse(&candidate) {
        if matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
        {
            let seg = url.path().trim_matches('/');
            if !seg.is_empty() && !seg.contains('/') {
                if let Ok(parsed_entry) = normalize_entry_path(seg) {
                    let host = url.host_str().ok_or("请输入有效的 HTTP(S) 服务器地址，例如 192.168.1.10:3065")?;
                    let host_part = if host.contains(':') && !host.starts_with('[') {
                        format!("[{host}]")
                    } else {
                        host.to_string()
                    };
                    let origin = match url.port() {
                        Some(port) => format!("{}://{host_part}:{port}", url.scheme()),
                        None => format!("{}://{host_part}", url.scheme()),
                    };
                    let base = normalize(&origin)?;
                    let final_entry = if explicit_entry.is_empty() {
                        parsed_entry
                    } else {
                        explicit_entry
                    };
                    return Ok((base, final_entry));
                }
            }
        }
    }
    Err("请输入有效的 HTTP(S) 服务器地址，例如 192.168.1.10:3065".into())
}

impl Runtime {
    pub fn identity(&self) -> String {
        if self.active == LOCAL {
            LOCAL.into()
        } else {
            format!("{}:{}", self.active, self.generation)
        }
    }
    pub fn check(&self, expected: Option<&str>) -> Result<(), String> {
        if self.switching || expected.unwrap_or(LOCAL) != self.identity() {
            Err(CHANGED.into())
        } else {
            Ok(())
        }
    }
    pub fn base(&self, id: &str) -> Result<&str, String> {
        Ok(&self.profile(id)?.base)
    }
    fn profile(&self, id: &str) -> Result<&Profile, String> {
        self.profiles
            .servers
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| "未找到服务器".into())
    }
    pub fn public(&self) -> Value {
        let servers: Vec<_> = self
            .profiles
            .servers
            .iter()
            .map(|p| {
                let c = self.credentials.get(&p.id);
                json!({
                    "id": p.id,
                    "name": p.name,
                    "base": p.base,
                    "entryPath": p.entry_path,
                    "authLabel": c.map(|c| &c.label),
                    "authKind": c.map(|c| if c.key.is_empty() { "admin" } else { "api-key" }),
                })
            })
            .collect();
        json!({"activeServerId":self.active,"connection":self.identity(),"servers":servers,"autoConnectLast":self.profiles.auto_connect_last,
            "rememberRemoteSession":self.profiles.remember_remote_session,"localPort":crate::gateway::proxy_port(),"localVersion":client_version()})
    }
    pub fn page(&self) -> String {
        let Ok(p) = self.profile(&self.active) else {
            return "index.html".into();
        };
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer
            .append_pair("connection", &self.identity())
            .append_pair("server", &p.id)
            .append_pair("base", &p.base)
            .append_pair("name", &p.name);
        if !p.entry_path.is_empty() {
            serializer.append_pair("entry", &p.entry_path);
        }
        let query = serializer.finish();
        let entry = if self.credentials.contains_key(&p.id) {
            "index.html"
        } else {
            "login.html"
        };
        format!("{entry}?{query}")
    }
    pub fn save(
        &mut self,
        id: Option<&str>,
        name: &str,
        raw: &str,
        raw_entry: &str,
    ) -> Result<String, String> {
        let (base, entry_path) = parse_base_and_entry(raw, raw_entry)?;
        let name = name.trim();
        if name.chars().count() > 100 {
            return Err("服务器名称不能超过 100 个字符".into());
        }
        if self
            .profiles
            .servers
            .iter()
            .any(|p| p.base == base && Some(p.id.as_str()) != id)
        {
            return Err("列表中已存在相同地址的服务器".into());
        }
        if let Some(id) = id {
            let p = self
                .profiles
                .servers
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or("未找到服务器")?;
            let base_changed = p.base != base;
            let entry_changed = p.entry_path != entry_path;
            if base_changed {
                p.sealed.clear();
                self.credentials.remove(id);
                if self.active == id {
                    self.generation += 1;
                    self.session_revision = self.session_revision.wrapping_add(1);
                }
            } else if entry_changed && self.active == id {
                self.session_revision = self.session_revision.wrapping_add(1);
            }
            p.name = name.into();
            p.base = base;
            p.entry_path = entry_path;
            Ok(id.into())
        } else {
            let mut bytes = [0; 12];
            getrandom::getrandom(&mut bytes).map_err(|e| e.to_string())?;
            let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            self.profiles.servers.push(Profile {
                id: id.clone(),
                base,
                name: name.into(),
                entry_path,
                sealed: String::new(),
            });
            Ok(id)
        }
    }
    pub fn sync_active_entry(&mut self, raw_entry: &str) -> Result<Value, String> {
        let entry_path = normalize_entry_path(raw_entry)?;
        if self.active == LOCAL {
            return Ok(self.public());
        }
        let active_id = self.active.clone();
        let p = self
            .profiles
            .servers
            .iter_mut()
            .find(|p| p.id == active_id)
            .ok_or("未找到服务器")?;
        if p.entry_path != entry_path {
            p.entry_path = entry_path;
            self.session_revision = self.session_revision.wrapping_add(1);
        }
        Ok(self.public())
    }
    pub fn credential(&mut self, id: &str, c: Option<Credential>) -> Result<(), String> {
        let p = self
            .profiles
            .servers
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("未找到服务器")?;
        p.sealed = match &c {
            Some(c) if self.profiles.remember_remote_session => crypto::seal(
                &serde_json::to_vec(&(&p.base, c)).map_err(|e| e.to_string())?,
                SecretScope::DesktopConnections,
            )?,
            _ => String::new(),
        };
        if let Some(c) = c {
            self.credentials.insert(id.into(), c);
        } else {
            self.credentials.remove(id);
        }
        self.session_revision = self.session_revision.wrapping_add(1);
        Ok(())
    }
    pub fn prefs(&mut self, last: bool, remember: bool) -> Result<(), String> {
        let was_remembered = self.profiles.remember_remote_session;
        self.profiles.auto_connect_last = last;
        if !remember {
            for p in &mut self.profiles.servers {
                p.sealed.clear();
            }
            self.credentials.retain(|id, _| id == &self.active);
        }
        self.profiles.remember_remote_session = remember;
        if remember && !was_remembered {
            let id = self.active.clone();
            if let Some(c) = self.credentials.get(&id).cloned() {
                self.credential(&id, Some(c))?;
            }
        }
        Ok(())
    }
    pub fn select(&mut self, id: &str, remove: Option<&str>) -> Result<bool, String> {
        if id != LOCAL {
            self.profile(id)?;
        }
        let restart = (id == LOCAL) != (self.active == LOCAL);
        if restart {
            self.switching = true;
            self.profiles.next = Some(id.into());
        }
        if !self.profiles.remember_remote_session {
            self.credentials.clear();
        }
        if !restart {
            self.active = id.into();
            self.generation += 1;
        }
        self.session_revision = self.session_revision.wrapping_add(1);
        self.profiles.last = id.into();
        if let Some(old) = remove {
            self.remove(old)?;
        }
        Ok(restart)
    }
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.profile(id)?;
        if self.active == id && !self.switching {
            return Err("请先切回本机再删除当前服务器".into());
        }
        self.credentials.remove(id);
        self.profiles.servers.retain(|p| p.id != id);
        if self.profiles.last == id {
            self.profiles.last = LOCAL.into();
        }
        Ok(())
    }
}

pub fn base_of(id: &str) -> Result<String, String> {
    Ok(lock()?.profile(id)?.base.clone())
}

pub fn base_and_entry_of(id: &str) -> Result<(String, String), String> {
    let guard = lock()?;
    let p = guard.profile(id)?;
    Ok((p.base.clone(), p.entry_path.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_canonical_and_do_not_accept_paths_or_credentials() {
        for (input, expected) in [
            (" 192.168.1.10/ ", "http://192.168.1.10:3065"),
            ("http://nas:80", "http://nas:80"),
            ("https://NAS:443/", "https://nas"),
            ("[::1]:13065", "http://[::1]:13065"),
        ] {
            assert_eq!(normalize(input).unwrap(), expected);
            assert_eq!(normalize(expected).unwrap(), expected);
        }
        for invalid in [
            "ftp://host",
            "https://u:p@host",
            "host/path",
            "host?token=x",
            "host:0",
            "host:",
        ] {
            assert!(normalize(invalid).is_err());
        }
    }

    #[test]
    fn changing_the_active_address_forgets_its_sign_in_and_rejects_old_requests() {
        let mut state = Runtime::default();
        let id = state.save(None, "NAS", "nas:13065", "").unwrap();
        state.active = id.clone();
        state.credentials.insert(id.clone(), Credential::default());
        state.profiles.servers[0].sealed = "old ciphertext".into();
        let old_page = state.identity();
        state.save(Some(&id), "NAS", "nas:14065", "").unwrap();
        assert!(state.check(Some(&old_page)).is_err());
        assert!(!state.credentials.contains_key(&id));
        assert!(state.profiles.servers[0].sealed.is_empty());
        assert!(state.page().starts_with("login.html?"));
    }

    #[test]
    fn startup_page_routes_unauthenticated_remote_to_login_and_local_to_index() {
        let mut state = Runtime::default();
        state.active = LOCAL.into();
        assert_eq!(state.page(), "index.html");

        let id = state.save(None, "Cloud", "https://gw.example.com", "secret-gate-99").unwrap();
        state.active = id.clone();
        state.generation = 1;
        assert!(state.page().starts_with("login.html?"));
        assert!(state.page().contains("entry=secret-gate-99"));

        state.credentials.insert(id, Credential::default());
        assert!(state.page().starts_with("index.html?"));
    }

    #[test]
    fn parse_base_and_entry_splits_single_segment_entry_urls() {
        assert_eq!(
            parse_base_and_entry("https://gw.example.com/secret-8a3f", "").unwrap(),
            ("https://gw.example.com".to_string(), "secret-8a3f".to_string())
        );
        assert_eq!(
            parse_base_and_entry("192.168.1.10:3065/my-entry-99", "").unwrap(),
            ("http://192.168.1.10:3065".to_string(), "my-entry-99".to_string())
        );
        assert_eq!(
            parse_base_and_entry("https://gw.example.com", "/custom-entry-12").unwrap(),
            ("https://gw.example.com".to_string(), "custom-entry-12".to_string())
        );
        assert!(parse_base_and_entry("https://gw.example.com/api", "").is_err());
    }

    #[test]
    fn session_revision_bumps_on_credential_base_and_server_changes() {
        let mut state = Runtime::default();
        let id = state.save(None, "Cloud", "https://gw.example.com", "").unwrap();
        state.active = id.clone();
        let r0 = state.session_revision;

        state.credential(&id, Some(Credential { key: "sk-test".into(), ..Default::default() })).unwrap();
        let r1 = state.session_revision;
        assert!(r1 > r0);

        state.save(Some(&id), "Cloud", "https://gw2.example.com", "").unwrap();
        let r2 = state.session_revision;
        assert!(r2 > r1);

        let id2 = state.save(None, "NAS", "http://192.168.1.2:3065", "").unwrap();
        state.select(&id2, None).unwrap();
        let r3 = state.session_revision;
        assert!(r3 > r2);
    }

    #[test]
    fn client_update_schedule_clamps_bounds_and_defaults_enabled() {
        let def = ClientUpdateSchedule::default();
        assert!(def.enabled);
        assert!(def.interval >= CLIENT_UPDATE_MIN_INTERVAL && def.interval <= CLIENT_UPDATE_MAX_INTERVAL);

        assert_eq!(
            ClientUpdateSchedule { enabled: false, interval: 0 }.normalized(),
            ClientUpdateSchedule { enabled: false, interval: CLIENT_UPDATE_MIN_INTERVAL }
        );
        assert_eq!(
            ClientUpdateSchedule { enabled: true, interval: 99_999 }.normalized(),
            ClientUpdateSchedule { enabled: true, interval: CLIENT_UPDATE_MAX_INTERVAL }
        );
    }
}
