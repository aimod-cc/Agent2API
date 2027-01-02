//! 外部进程类插件（External Process Plugin）。
//!
//! 与 WASM 提供商插件并列的一种本地插件形态：
//!   - 上传一个 zip，根目录包含 `external.json`、当前平台的可执行文件与可选 `ui/` 静态页；
//!   - 宿主把包解压到 `{config_dir}/external-plugins/<id>/app/`，为其生成令牌并通过
//!     manifest 声明的环境变量传入，拉起外部进程，退出/停用/卸载时终止；
//!   - 插件可以声明 `ui` 页面，复用既有 `packs[].ui[]` 契约出现在侧栏（iframe）。
//!     页面资源由宿主从包内 `ui/` 提供；页面发往 `/plugins/<id>/ui/api/...` 的请求
//!     由宿主反向代理到该外部进程的 `127.0.0.1:<port>/api/...`。
//!
//! 该模块只理解通用 manifest 与生命周期，不包含任何具体插件的业务逻辑。

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read};
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::server::core::plugin_host;

pub const MANIFEST_FILE: &str = "external.json";
pub const MAX_EXTERNAL_PACK_BYTES: usize = 96 * 1024 * 1024;
const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const START_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    /// target（如 linux-x64 / windows-x64 / macos-arm64）→ app 目录内的可执行文件相对路径。
    #[serde(default)]
    pub entry: BTreeMap<String, String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub port: u16,
    #[serde(default)]
    pub token_env: Option<String>,
    #[serde(default)]
    pub data_dir_env: Option<String>,
    #[serde(default)]
    pub port_env: Option<String>,
    #[serde(default)]
    pub host_env: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub ui: Vec<ExternalUi>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalUi {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "default_ui_entry")]
    pub entry: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub order: i32,
    /// 若设置，宿主把生成的控制令牌以 `?<token_param>=<token>` 追加到页面 URL。
    #[serde(default)]
    pub token_param: Option<String>,
}

fn default_ui_entry() -> String {
    "index.html".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ExternalState {
    enabled: bool,
    token: String,
    installed_at: i64,
    sha256: String,
    version: String,
}

#[derive(Clone, Debug)]
struct InstalledExternal {
    dir: PathBuf,
    app_dir: PathBuf,
    manifest: ExternalManifest,
    state: ExternalState,
}

pub struct PreparedExternal {
    bytes: Vec<u8>,
    manifest: ExternalManifest,
    sha256: String,
}

fn processes() -> &'static Mutex<BTreeMap<String, Child>> {
    static PROCESSES: OnceLock<Mutex<BTreeMap<String, Child>>> = OnceLock::new();
    PROCESSES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn host_url_slot() -> &'static Mutex<Option<String>> {
    static HOST_URL: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    HOST_URL.get_or_init(|| Mutex::new(None))
}

/// 网关启动时登记本机管理面地址，供外部进程插件回调宿主 API。
pub fn set_host_url(port: u16) {
    *host_url_slot().lock().unwrap_or_else(|e| e.into_inner()) =
        Some(format!("http://127.0.0.1:{port}"));
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn external_root() -> PathBuf {
    crate::paths::config_dir().join("external-plugins")
}

fn plugin_dir(id: &str) -> PathBuf {
    external_root().join(id)
}

fn app_dir(id: &str) -> PathBuf {
    plugin_dir(id).join("app")
}

fn data_dir(id: &str) -> PathBuf {
    plugin_dir(id).join("data")
}

fn state_path(id: &str) -> PathBuf {
    plugin_dir(id).join("state.json")
}

fn current_target() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        other => other,
    };
    let os = match std::env::consts::OS {
        "macos" => "macos",
        other => other,
    };
    format!("{os}-{arch}")
}

fn is_safe_relative(value: &str) -> bool {
    if value.trim().is_empty()
        || value.contains('\\')
        || value.contains(':')
        || value.starts_with('/')
    {
        return false;
    }
    if value
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return false;
    }
    let path = Path::new(value);
    !path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
}

fn validate_manifest(manifest: &ExternalManifest) -> Result<(), String> {
    let id = manifest.id.trim();
    if id.is_empty()
        || id.len() > 48
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err("external.json: id 只能包含字母、数字、-、_、. 且不超过 48 个字符".to_string());
    }
    if manifest.name.trim().is_empty() || manifest.name.chars().count() > 80 {
        return Err("external.json: name 为空或超过 80 字符".to_string());
    }
    if manifest.version.trim().is_empty()
        || manifest.version.len() > 40
        || !manifest
            .version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
    {
        return Err("external.json: version 无效".to_string());
    }
    if manifest.port == 0 {
        return Err("external.json: port 必须在 1-65535 之间".to_string());
    }
    if manifest.entry.is_empty() {
        return Err("external.json: entry 至少需要声明一个平台".to_string());
    }
    for (target, path) in &manifest.entry {
        if !target
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            || !is_safe_relative(path)
        {
            return Err(format!("external.json: entry.{target} 路径无效"));
        }
    }
    if manifest.args.len() > 32 || manifest.args.iter().any(|a| a.len() > 512) {
        return Err("external.json: args 过多或过长".to_string());
    }
    for key in [
        &manifest.token_env,
        &manifest.data_dir_env,
        &manifest.port_env,
        &manifest.host_env,
    ]
    .into_iter()
    .flatten()
    {
        if key.len() > 64 || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err("external.json: 环境变量名无效".to_string());
        }
    }
    if manifest.env.len() > 32
        || manifest.env.iter().any(|(k, v)| {
            k.len() > 64
                || v.len() > 4096
                || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    {
        return Err("external.json: env 无效".to_string());
    }
    let mut ui_ids = std::collections::BTreeSet::new();
    for page in &manifest.ui {
        let id = page.id.trim();
        if id.is_empty()
            || id.len() > 48
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!("external.json: ui.id 无效: {id}"));
        }
        if !ui_ids.insert(id.to_string()) {
            return Err(format!("external.json: ui.id 重复: {id}"));
        }
        if page.title.trim().is_empty() || page.title.chars().count() > 80 {
            return Err(format!("external.json: ui[{id}] title 无效"));
        }
        if !is_safe_relative(&page.entry) {
            return Err(format!("external.json: ui[{id}] entry 路径无效"));
        }
        if let Some(param) = &page.token_param {
            if param.is_empty()
                || param.len() > 32
                || !param
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err("external.json: ui.token_param 无效".to_string());
            }
        }
    }
    Ok(())
}

fn read_manifest_from_zip(bytes: &[u8]) -> Result<ExternalManifest, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("不是有效的 zip 插件包：{e}"))?;
    if archive.len() > MAX_ENTRIES {
        return Err("插件包文件数量过多".to_string());
    }
    let mut file = archive
        .by_name(MANIFEST_FILE)
        .map_err(|_| "不是外部进程类插件包：缺少 external.json".to_string())?;
    let mut text = String::new();
    file.take(128 * 1024)
        .read_to_string(&mut text)
        .map_err(|_| "external.json 不是有效文本".to_string())?;
    let manifest: ExternalManifest =
        serde_json::from_str(&text).map_err(|e| format!("external.json 无效：{e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn looks_like_external_zip(bytes: &[u8]) -> bool {
    zip::ZipArchive::new(Cursor::new(bytes))
        .ok()
        .and_then(|mut archive| archive.by_name(MANIFEST_FILE).ok().map(|_| ()))
        .is_some()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("生成插件令牌失败：{e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn prepare_zip(
    bytes: &[u8],
    expected_id: Option<&str>,
    expected_version: Option<&str>,
) -> Result<PreparedExternal, String> {
    if bytes.is_empty() || bytes.len() > MAX_EXTERNAL_PACK_BYTES {
        return Err(format!(
            "外部进程插件包必须为非空且不超过 {} MiB 的 zip",
            MAX_EXTERNAL_PACK_BYTES / (1024 * 1024)
        ));
    }
    let manifest = read_manifest_from_zip(bytes)?;
    if let Some(expected) = expected_id {
        if manifest.id != expected {
            return Err("插件包 id 与预览时不一致".to_string());
        }
    }
    if let Some(expected) = expected_version {
        if manifest.version != expected {
            return Err("插件包版本与预览时不一致".to_string());
        }
    }
    let target = current_target();
    let entry = manifest
        .entry
        .get(&target)
        .ok_or_else(|| format!("该插件包不包含当前平台（{target}）的可执行文件"))?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("不是有效的 zip 插件包：{e}"))?;
    if archive.by_name(entry).is_err() {
        return Err(format!("插件包缺少入口文件：{entry}"));
    }
    for page in &manifest.ui {
        let path = format!("ui/{}", page.entry.trim_start_matches('/'));
        if archive.by_name(&path).is_err() {
            return Err(format!("插件包缺少界面文件：{path}"));
        }
    }
    Ok(PreparedExternal {
        bytes: bytes.to_vec(),
        manifest,
        sha256: sha256_hex(bytes),
    })
}

pub fn preview(prepared: &PreparedExternal) -> Value {
    let manifest = &prepared.manifest;
    let previous = installed(manifest.id.trim());
    json!({
        "id": manifest.id.trim(),
        "name": manifest.name.trim(),
        "version": manifest.version.trim(),
        "description": manifest.description.clone().unwrap_or_default(),
        "signed": false,
        "sha256": prepared.sha256,
        "previousVersion": previous.as_ref().map(|p| p.manifest.version.clone()),
        "enabled": previous.as_ref().map(|p| p.state.enabled).unwrap_or(true),
        "kind": "external",
        "platforms": manifest.entry.keys().cloned().collect::<Vec<_>>(),
        "ui": manifest.ui.iter().map(|page| json!({ "id": page.id, "title": page.title })).collect::<Vec<_>>(),
        "origins": [],
        "requires": [],
    })
}

fn extract_zip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("不是有效的 zip 插件包：{e}"))?;
    if archive.len() > MAX_ENTRIES {
        return Err("插件包文件数量过多".to_string());
    }
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取插件包失败：{e}"))?;
        let Some(relative) = entry.enclosed_name() else {
            return Err("插件包包含非法路径".to_string());
        };
        if entry.is_dir() {
            fs::create_dir_all(dest.join(&relative))
                .map_err(|e| format!("创建插件目录失败：{e}"))?;
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > MAX_UNCOMPRESSED_BYTES {
            return Err("插件包解压后体积超过上限".to_string());
        }
        let out = dest.join(&relative);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建插件目录失败：{e}"))?;
        }
        let mut file = File::create(&out).map_err(|e| format!("写入插件文件失败：{e}"))?;
        std::io::copy(&mut entry, &mut file).map_err(|e| format!("解压插件文件失败：{e}"))?;
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o111);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

fn chmod_bin_tree(root: &Path) {
    let bin = root.join("bin");
    if !bin.is_dir() {
        return;
    }
    let mut stack = vec![bin];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                make_executable(&path);
            }
        }
    }
}

fn read_state(id: &str) -> Option<ExternalState> {
    fs::read_to_string(state_path(id))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn write_state(id: &str, state: &ExternalState) -> Result<(), String> {
    fs::create_dir_all(plugin_dir(id)).map_err(|e| format!("创建插件目录失败：{e}"))?;
    let path = state_path(id);
    let tmp = plugin_dir(id).join(format!(".state-{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(state).map_err(|e| e.to_string())?)
        .map_err(|e| format!("写入插件状态失败：{e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("保存插件状态失败：{e}"))
}

fn installed(id: &str) -> Option<InstalledExternal> {
    let dir = plugin_dir(id);
    let app = dir.join("app");
    let text = fs::read_to_string(app.join(MANIFEST_FILE)).ok()?;
    let manifest: ExternalManifest = serde_json::from_str(&text).ok()?;
    let state = read_state(id).unwrap_or_else(|| ExternalState {
        enabled: true,
        token: String::new(),
        installed_at: now_ms(),
        sha256: String::new(),
        version: manifest.version.clone(),
    });
    Some(InstalledExternal {
        dir,
        app_dir: app,
        manifest,
        state,
    })
}

fn list_installed() -> Vec<InstalledExternal> {
    let root = external_root();
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if let Some(item) = installed(&name) {
            if item.manifest.id == name {
                out.push(item);
            }
        }
    }
    out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    out
}

pub fn is_external_plugin(id: &str) -> bool {
    installed(id).is_some()
}

fn process_running(id: &str) -> bool {
    let mut map = processes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(child) = map.get_mut(id) else {
        return false;
    };
    match child.try_wait() {
        Ok(None) => true,
        _ => {
            map.remove(id);
            false
        }
    }
}

fn port_open(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(250),
    )
    .is_ok()
}

fn log_line(message: &str) {
    crate::server::logging::log("[ExternalPlugins]", message);
}

fn start_plugin(id: &str) -> Result<(), String> {
    let item = installed(id).ok_or_else(|| "外部插件不存在".to_string())?;
    if !item.state.enabled {
        return Ok(());
    }
    if process_running(id) {
        return Ok(());
    }
    let target = current_target();
    let entry_rel = item
        .manifest
        .entry
        .get(&target)
        .ok_or_else(|| format!("插件包不包含当前平台（{target}）的可执行文件"))?;
    if !is_safe_relative(entry_rel) {
        return Err("外部插件入口路径无效".to_string());
    }
    let entry = item.app_dir.join(entry_rel);
    if !entry.is_file() {
        return Err(format!("外部插件入口不存在：{}", entry_rel));
    }
    make_executable(&entry);
    let port = item.manifest.port;
    if port_open(port) {
        return Err(format!("外部插件端口 127.0.0.1:{port} 已被占用"));
    }
    fs::create_dir_all(data_dir(id)).map_err(|e| format!("创建插件数据目录失败：{e}"))?;
    let log_path = item.dir.join("plugin.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("打开插件日志失败：{e}"))?;
    let log_err = log
        .try_clone()
        .map_err(|e| format!("打开插件日志失败：{e}"))?;
    let mut command = Command::new(&entry);
    command
        .args(&item.manifest.args)
        .current_dir(&item.app_dir)
        .env("PLUGIN_ID", id)
        .env("PLUGIN_DATA_DIR", data_dir(id))
        .env("PLUGIN_TOKEN", &item.state.token)
        .env("PLUGIN_PORT", port.to_string())
        .env("PLUGIN_DIR", &item.app_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    if let Some(name) = &item.manifest.token_env {
        command.env(name, &item.state.token);
    }
    if let Some(name) = &item.manifest.data_dir_env {
        command.env(name, data_dir(id));
    }
    if let Some(name) = &item.manifest.port_env {
        command.env(name, port.to_string());
    }
    if let Some(name) = &item.manifest.host_env {
        command.env(name, "127.0.0.1");
    }
    if let Some(url) = host_url_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
    {
        command.env("AGENT2API_BASE_URL", url);
    }
    let app_dir_str = item.app_dir.to_string_lossy().to_string();
    for (key, value) in &item.manifest.env {
        command.env(
            key,
            value
                .replace("{dir}", &app_dir_str)
                .replace("{data}", &data_dir(id).to_string_lossy()),
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("启动外部插件失败：{e}"))?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "外部插件进程提前退出（{status}），请查看插件目录中的 plugin.log"
            ));
        }
        if port_open(port) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "外部插件未能在 {} 秒内监听 127.0.0.1:{port}",
            START_TIMEOUT.as_secs()
        ));
    }
    processes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string(), child);
    log_line(&format!("✅ 已启动外部插件「{id}」（127.0.0.1:{port}）"));
    Ok(())
}

pub fn stop_plugin(id: &str) {
    let child = processes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    let Some(mut child) = child else { return };
    let pid = child.id();
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn start_all_async() {
    let items = list_installed();
    if items.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for item in items {
            let id = item.manifest.id.clone();
            if !item.state.enabled || item.state.token.is_empty() {
                continue;
            }
            if let Err(error) = start_plugin(&id) {
                log_line(&format!("⚠️ 外部插件「{id}」启动失败：{error}"));
            }
        }
    });
}

pub fn shutdown_all() {
    let ids: Vec<String> = processes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    for id in ids {
        stop_plugin(&id);
    }
}

pub fn install_zip(prepared: PreparedExternal) -> Result<plugin_host::PackSummary, String> {
    let manifest = prepared.manifest.clone();
    let id = manifest.id.trim().to_string();
    if plugin_host::list_packs().iter().any(|pack| pack.id == id) && !is_external_plugin(&id) {
        return Err(format!("插件 id「{id}」已被其他插件包占用"));
    }
    stop_plugin(&id);
    let root = external_root();
    let dir = plugin_dir(&id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建插件目录失败：{e}"))?;
    let staging = dir.join(format!(".staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let staging_app = staging.join("app");
    fs::create_dir_all(&staging_app).map_err(|e| format!("创建插件目录失败：{e}"))?;
    if let Err(error) = extract_zip(&prepared.bytes, &staging_app) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    chmod_bin_tree(&staging_app);
    for rel in manifest.entry.values() {
        make_executable(&staging_app.join(rel));
    }
    let previous = read_state(&id);
    let final_app = app_dir(&id);
    if final_app.exists() {
        fs::remove_dir_all(&final_app).map_err(|e| format!("替换旧版插件失败：{e}"))?;
    }
    fs::rename(&staging_app, &final_app).map_err(|e| format!("安装插件文件失败：{e}"))?;
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(data_dir(&id)).map_err(|e| format!("创建插件数据目录失败：{e}"))?;
    let state = ExternalState {
        enabled: true,
        token: previous
            .as_ref()
            .map(|s| s.token.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or(new_token()?),
        installed_at: now_ms(),
        sha256: prepared.sha256.clone(),
        version: manifest.version.clone(),
    };
    write_state(&id, &state)?;
    if let Err(error) = start_plugin(&id) {
        log_line(&format!("⚠️ 外部插件「{id}」已安装但启动失败：{error}"));
    }
    pack_summaries()
        .into_iter()
        .find(|pack| pack.id == id)
        .ok_or_else(|| "安装后读取不到外部插件条目".to_string())
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<(), String> {
    let Some(mut item) = installed(id) else {
        return Err("外部插件不存在".to_string());
    };
    item.state.enabled = enabled;
    write_state(id, &item.state)?;
    if enabled {
        start_plugin(id)
    } else {
        stop_plugin(id);
        Ok(())
    }
}

pub fn uninstall(id: &str) -> Result<(), String> {
    stop_plugin(id);
    let dir = plugin_dir(id);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("删除外部插件失败：{e}"))?;
    }
    log_line(&format!("🗑️ 已卸载外部插件「{id}」"));
    Ok(())
}

pub fn restart(id: &str) -> Result<(), String> {
    let Some(item) = installed(id) else {
        return Err("外部插件不存在".to_string());
    };
    if !item.state.enabled {
        return Ok(());
    }
    stop_plugin(id);
    start_plugin(id)
}

pub fn proxy_target(id: &str) -> Option<String> {
    let item = installed(id)?;
    Some(format!("http://127.0.0.1:{}", item.manifest.port))
}

/// Resolve a static file inside the external plugin's `ui/` directory.
pub fn ui_file(id: &str, rest: &str) -> Option<PathBuf> {
    let item = installed(id)?;
    let rest = rest.trim_start_matches('/');
    let relative = if rest.is_empty() { "index.html" } else { rest };
    if !is_safe_relative(relative) {
        return None;
    }
    let ui_root = item.app_dir.join("ui");
    let path = ui_root.join(relative);
    if path.is_file() {
        Some(path)
    } else {
        None
    }
}

/// Synthesize PackSummary entries so existing plugin list/nav/iframe contracts pick up
/// external plugins without changing the frontend.
pub fn pack_summaries() -> Vec<plugin_host::PackSummary> {
    list_installed()
        .into_iter()
        .map(|item| {
            let id = item.manifest.id.trim().to_string();
            let running = process_running(&id);
            let ui = item
                .manifest
                .ui
                .iter()
                .map(|page| {
                    let mut url =
                        format!("/plugins/{}/ui/{}", id, page.entry.trim_start_matches('/'));
                    if let Some(param) = page.token_param.as_deref().filter(|p| !p.is_empty()) {
                        if !item.state.token.is_empty() {
                            url.push(if url.contains('?') { '&' } else { '?' });
                            url.push_str(param);
                            url.push('=');
                            url.push_str(&item.state.token);
                        }
                    }
                    plugin_host::PackUiSummary {
                        id: page.id.clone(),
                        title: page.title.clone(),
                        icon: page.icon.clone(),
                        url,
                        group: page.group.clone(),
                        order: page.order,
                    }
                })
                .collect();
            plugin_host::PackSummary {
                id,
                name: item.manifest.name.trim().to_string(),
                description: item.manifest.description.clone(),
                version: item.manifest.version.trim().to_string(),
                support_state: plugin_host::PackSupportState::Supported,
                required_version: None,
                update_required: false,
                upgrade_app_required: false,
                compatibility_error: None,
                unavailable_reason: None,
                enabled: item.state.enabled,
                signed: false,
                installed_at: item.state.installed_at,
                providers: Vec::new(),
                host: Some(json!({
                    "running": running,
                    "ready": running,
                    "providers": 0,
                    "crashes": 0,
                    "disabled": !item.state.enabled,
                    "lastError": Value::Null,
                })),
                startup: None,
                provider_category: plugin_host::ProviderCategory::Agent,
                entry_present: item
                    .manifest
                    .entry
                    .get(&current_target())
                    .map(|rel| item.app_dir.join(rel).is_file())
                    .unwrap_or(false),
                protocol: 1,
                homepage: None,
                funding: Vec::new(),
                icon: None,
                source: plugin_host::PackInstallSource::Local,
                wasm_origins: Vec::new(),
                wasm_requires: Vec::new(),
                ui,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn sample_manifest(target: &str, id: &str, version: &str) -> String {
        json!({
            "id": id,
            "name": "Demo External",
            "version": version,
            "description": "test plugin",
            "entry": { target: "bin/demo" },
            "args": ["--port", "{port}"],
            "port": 18999,
            "tokenEnv": "DEMO_TOKEN",
            "dataDirEnv": "DEMO_DATA_DIR",
            "portEnv": "DEMO_PORT",
            "hostEnv": "DEMO_HOST",
            "env": { "DEMO_RESOURCE": "{dir}/bin/demo" },
            "ui": [{ "id": "demo", "title": "Demo", "entry": "index.html", "group": "g-forward", "order": 1, "tokenParam": "token" }]
        })
        .to_string()
    }

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, data) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn relative_paths_are_confined() {
        assert!(is_safe_relative("bin/linux-x64/tool"));
        assert!(is_safe_relative("index.html"));
        for bad in [
            "",
            "../x",
            "/etc/passwd",
            "a/../../b",
            "C:\\x",
            "bin\\tool",
            "a//b",
            "./x",
            "a/./b",
            "a/",
        ] {
            assert!(!is_safe_relative(bad), "should reject {bad:?}");
        }
    }

    #[test]
    fn manifest_validation_rejects_bad_fields() {
        let target = current_target();
        let manifest: ExternalManifest =
            serde_json::from_str(&sample_manifest(&target, "demo-ext", "1.0.0")).unwrap();
        assert!(validate_manifest(&manifest).is_ok());

        let mut bad = manifest.clone();
        bad.id = "../escape".to_string();
        assert!(validate_manifest(&bad).is_err());

        let mut bad = manifest.clone();
        bad.port = 0;
        assert!(validate_manifest(&bad).is_err());

        let mut bad = manifest.clone();
        bad.ui.push(bad.ui[0].clone());
        assert!(validate_manifest(&bad).is_err());

        let mut bad = manifest.clone();
        bad.entry.clear();
        assert!(validate_manifest(&bad).is_err());
    }

    #[test]
    fn prepares_zip_for_current_platform() {
        let target = current_target();
        let manifest = sample_manifest(&target, "demo-ext", "1.0.0");
        let bytes = build_zip(&[
            ("external.json", manifest.as_bytes()),
            ("bin/demo", b"#!/bin/sh\nexit 0\n"),
            ("ui/index.html", b"<!doctype html><title>demo</title>"),
        ]);
        assert!(looks_like_external_zip(&bytes));
        let prepared = prepare_zip(&bytes, Some("demo-ext"), Some("1.0.0")).unwrap();
        assert_eq!(prepared.manifest.id, "demo-ext");
        assert_eq!(prepared.manifest.port, 18999);
        assert_eq!(prepared.sha256, sha256_hex(&bytes));
    }

    #[test]
    fn rejects_wrong_id_version_or_missing_files() {
        let target = current_target();
        let manifest = sample_manifest(&target, "demo-ext", "1.0.0");
        let bytes = build_zip(&[
            ("external.json", manifest.as_bytes()),
            ("bin/demo", b"binary"),
            ("ui/index.html", b"html"),
        ]);
        assert!(prepare_zip(&bytes, Some("other-id"), Some("1.0.0")).is_err());
        assert!(prepare_zip(&bytes, Some("demo-ext"), Some("2.0.0")).is_err());

        let missing_entry = build_zip(&[
            ("external.json", manifest.as_bytes()),
            ("ui/index.html", b"html"),
        ]);
        assert!(prepare_zip(&missing_entry, None, None).is_err());
        let missing_ui = build_zip(&[
            ("external.json", manifest.as_bytes()),
            ("bin/demo", b"binary"),
        ]);
        assert!(prepare_zip(&missing_ui, None, None).is_err());
    }

    #[test]
    fn rejects_missing_platform_binary() {
        let manifest = sample_manifest("plan9-x", "demo-ext", "1.0.0");
        let bytes = build_zip(&[
            ("external.json", manifest.as_bytes()),
            ("bin/demo", b"binary"),
            ("ui/index.html", b"html"),
        ]);
        let error = prepare_zip(&bytes, None, None).err().unwrap_or_default();
        assert!(error.contains("当前平台"), "unexpected error: {error}");
    }
}
