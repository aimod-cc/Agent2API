//! 本机采集插件的包清单、权限声明、注册表、ZIP 验签与安装管理。
//!
//! ── 设计原则 ──────────────────────────────────────────────────
//! 1. 与提供商 WASM 插件共享相同的 Ed25519 官方公钥与跨平台 `wasm32-unknown-unknown` 形态，
//!    但**独立存放**在 `{config_dir}/local-collectors/`，不进入提供商账号/模型转发链路。
//! 2. **绝对零联网**：拒绝声明任何网络、写盘或凭据能力，只允许受控的只读文件/数据库能力。
//! 3. **声明式目录范围**：所有默认扫描目录必须在 `wasm.json` 的 `allowed_roots` 中声明，
//!    运行时由主程序 `PathGuard` 强制拦截任何越界路径访问。

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::server::core::plugin_host::wasm::manifest::{
    check_min_app_version_for, normalize_min_app_version, HostCompatibility,
};
use crate::server::core::plugin_host::{PackInstallSource, OFFICIAL_PUBKEYS};
use crate::server::core::update::{compare_versions, CURRENT_VERSION};
use crate::server::logging;

pub const COLLECTOR_TARGET: &str = "wasm32-unknown-unknown";
pub const COLLECTOR_CATEGORY: &str = "local_collector";
pub const COLLECTOR_ABI: u32 = 1;
pub const COLLECTOR_PROTOCOL: u32 = 1;
pub const MAX_COLLECTOR_ZIP_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_COLLECTOR_ZIP_ENTRIES: usize = 128;
pub const MIN_MEMORY_MIB: usize = 8;
pub const DEFAULT_MEMORY_MIB: usize = 128;
pub const MAX_MEMORY_MIB: usize = 256;

/// 本机采集插件唯一允许声明的宿主只读能力集合（严格不包含任何联网或写盘能力）。
pub const COLLECTOR_CAPABILITIES: &[&str] = &[
    "collector.fs.v1",
    "collector.sqlite.v1",
    "clock.v1",
    "runtime.platform.v1",
];

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

fn default_true() -> bool {
    true
}

fn default_memory_mib() -> usize {
    DEFAULT_MEMORY_MIB
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorDescriptor {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub default_enabled: bool,
    #[serde(default)]
    pub path_hint: String,
    #[serde(default)]
    pub path_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorSignature {
    pub algorithm: String,
    #[serde(alias = "key_id")]
    pub key_id: String,
    #[serde(default)]
    pub target: Option<String>,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorPackManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub category: String,
    pub protocol: u32,
    pub collector: CollectorDescriptor,
    pub entry: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub icons: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// 该采集包要求的最低主程序语义化版本（可选；兼容 `min_app_version`）。
    #[serde(default, alias = "min_app_version")]
    pub min_app_version: Option<String>,
    #[serde(default)]
    pub signature: Option<CollectorSignature>,
}

/// 静态声明允许只读访问的本机根目录规则。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowedRootSpec {
    /// 基准位置：`home` | `app_config` | `app_data` | `local_app_data` | `env_or_home`
    pub base: String,
    /// 当 `base == "env_or_home"` 时的环境变量名（仅允许安全后缀，如 `CODEX_HOME`）。
    #[serde(default)]
    pub env: Option<String>,
    /// 当 `base == "env_or_home"` 且环境变量未设置时，相对 home 的回落目录。
    #[serde(default)]
    pub fallback_rel: Option<String>,
    /// 相对于基准目录的 POSIX 相对路径（可为空，可含单段 `*` 通配，严禁 `..`）。
    #[serde(default)]
    pub rel: String,
    /// 来源类型标识（如 `desktop`、`cli`、`wsl`、`account_state`）。
    pub kind: String,
    /// 来源展示文案（如「桌面版」「CLI」）。
    pub label: String,
    /// Windows 下是否同步探测 WSL 发行版 home 中的同相对路径。
    #[serde(default)]
    pub wsl: bool,
    /// 辅助状态目录（如只读账号状态库），不计入主数据目录展示，但纳入只读白名单。
    #[serde(default)]
    pub auxiliary: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CollectorWasmManifest {
    pub abi: u32,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub allowed_roots: Vec<AllowedRootSpec>,
    #[serde(default = "default_memory_mib")]
    pub memory_mib: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledCollectorPack {
    pub id: String,
    pub collector_id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub entry: String,
    pub icons: Option<String>,
    pub homepage: Option<String>,
    pub path_hint: String,
    pub path_note: String,
    pub default_enabled: bool,
    pub enabled: bool,
    pub signed: bool,
    pub verified: bool,
    pub source: String,
    #[serde(default)]
    pub source_info: Option<PackInstallSource>,
    pub sha256: String,
    pub installed_at: i64,
    pub requires: Vec<String>,
    pub allowed_roots: Vec<AllowedRootSpec>,
    pub memory_mib: usize,
}

impl InstalledCollectorPack {
    pub fn effective_source(&self) -> PackInstallSource {
        self.source_info.clone().unwrap_or_else(|| {
            if self.signed || self.source == "official" {
                PackInstallSource::Official
            } else {
                PackInstallSource::Local
            }
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorRegistry {
    #[serde(default)]
    pub packs: Vec<InstalledCollectorPack>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureState {
    Verified,
    Unsigned,
    Invalid,
}

pub struct PreparedCollectorZip {
    staging: PathBuf,
    manifest: CollectorPackManifest,
    wasm_manifest: CollectorWasmManifest,
    entry: String,
    sha256: String,
    signed: bool,
    source: String,
    source_info: Option<PackInstallSource>,
}

impl Drop for PreparedCollectorZip {
    fn drop(&mut self) {
        if self.staging.exists() {
            let _ = std::fs::remove_dir_all(&self.staging);
        }
    }
}

pub fn collectors_dir() -> PathBuf {
    crate::paths::config_dir().join("local-collectors")
}

pub fn registry_path() -> PathBuf {
    collectors_dir().join("collectors.json")
}

pub fn pack_version_dir(pack_id: &str, version: &str) -> PathBuf {
    collectors_dir().join(pack_id).join(version)
}

pub fn pack_wasm_path(pack: &InstalledCollectorPack) -> PathBuf {
    pack_version_dir(&pack.id, &pack.version).join(&pack.entry)
}

pub fn pack_wasm_manifest(pack: &InstalledCollectorPack) -> CollectorWasmManifest {
    CollectorWasmManifest {
        abi: COLLECTOR_ABI,
        verified: pack.verified,
        requires: pack.requires.clone(),
        allowed_roots: pack.allowed_roots.clone(),
        memory_mib: pack.memory_mib.clamp(MIN_MEMORY_MIB, MAX_MEMORY_MIB),
    }
}

impl CollectorRegistry {
    pub fn load() -> Self {
        let path = registry_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(registry) => registry,
            Err(err) => {
                logging::log("[LocalDirect]", &format!("采集插件注册表损坏，按空表处理：{err}"));
                Self::default()
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = collectors_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("创建本机采集插件目录失败：{err}"))?;
        let path = registry_path();
        let tmp = dir.join(format!("collectors.json.tmp.{}", std::process::id()));
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| format!("序列化采集插件注册表失败：{err}"))?;
        std::fs::write(&tmp, text).map_err(|err| format!("写入采集插件注册表失败：{err}"))?;
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        std::fs::rename(&tmp, &path)
            .map_err(|err| format!("更新采集插件注册表失败：{err}"))?;
        Ok(())
    }
}

pub fn list_installed() -> Vec<InstalledCollectorPack> {
    CollectorRegistry::load()
        .packs
        .into_iter()
        .filter(|pack| pack_wasm_path(pack).is_file())
        .collect()
}

pub fn find_by_pack_id(pack_id: &str) -> Option<InstalledCollectorPack> {
    list_installed().into_iter().find(|p| p.id == pack_id)
}

pub fn find_by_collector_id(collector_id: &str) -> Option<InstalledCollectorPack> {
    list_installed()
        .into_iter()
        .find(|p| p.collector_id == collector_id)
}

pub fn resolve_icon_file(pack_id: &str) -> Option<(PathBuf, &'static str)> {
    let pack = find_by_pack_id(pack_id)?;
    let icons_rel = pack.icons.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    if !is_safe_rel_path(icons_rel) {
        return None;
    }
    let dir = pack_version_dir(&pack.id, &pack.version).join(icons_rel);
    if !dir.is_dir() {
        return None;
    }
    let preferred = [
        "icon.svg", "icon.png", "icon.webp", "logo.svg", "logo.png", "logo.webp",
    ];
    for name in preferred {
        let cand = dir.join(name);
        if cand.is_file() {
            return mime_for_icon(&cand).map(|mime| (cand, mime));
        }
    }
    let entries = std::fs::read_dir(&dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(mime) = mime_for_icon(&p) {
                return Some((p, mime));
            }
        }
    }
    None
}

fn mime_for_icon(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("svg") => Some("image/svg+xml"),
        Some("png") => Some("image/png"),
        Some("webp") => Some("image/webp"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        _ => None,
    }
}

pub fn is_valid_slug(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn is_safe_rel_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return false;
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return false;
    }
    trimmed
        .split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

pub fn is_safe_env_var(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return false;
    }
    if matches!(
        trimmed,
        "PATH"
            | "HOME"
            | "USERPROFILE"
            | "APPDATA"
            | "LOCALAPPDATA"
            | "SYSTEMROOT"
            | "WINDIR"
            | "TEMP"
            | "TMP"
            | "COMSPEC"
            | "PATHEXT"
            | "SSH_AUTH_SOCK"
    ) {
        return false;
    }
    trimmed.ends_with("_HOME")
        || trimmed.ends_with("_DIR")
        || trimmed.ends_with("_ROOT")
        || trimmed.ends_with("_DATA_DIR")
        || trimmed.ends_with("_CONFIG_DIR")
}

/// 快速判断上传的 ZIP 是否为「本机采集插件」包（不干扰提供商与定时任务插件校验）。
pub fn looks_like_collector_zip(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_COLLECTOR_ZIP_BYTES {
        return false;
    }
    let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
        return false;
    };
    if archive.len() == 0 || archive.len() > MAX_COLLECTOR_ZIP_ENTRIES {
        return false;
    }
    let mut pack_json_raw: Option<String> = None;
    let mut pack_json_count = 0usize;
    for idx in 0..archive.len() {
        let Ok(file) = archive.by_index(idx) else {
            return false;
        };
        if file.is_dir() {
            continue;
        }
        let name = file.name().replace('\\', "/");
        if name.contains("..") || name.starts_with('/') {
            return false;
        }
        if name == "pack.json" {
            pack_json_count += 1;
            if pack_json_count > 1 {
                return false;
            }
            let mut text = String::new();
            if file.take(64 * 1024).read_to_string(&mut text).is_err() {
                return false;
            }
            pack_json_raw = Some(text);
        }
    }
    let Some(raw) = pack_json_raw else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    val["category"].as_str() == Some(COLLECTOR_CATEGORY)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in trimmed.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        out[idx] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

fn verify_collector_signature(
    manifest: &CollectorPackManifest,
    wasm_bytes: &[u8],
    wasm_json_bytes: &[u8],
) -> (SignatureState, Option<String>) {
    let Some(sig) = manifest.signature.as_ref() else {
        return (SignatureState::Unsigned, None);
    };
    if let Some(target) = sig.target.as_deref() {
        if target != COLLECTOR_TARGET {
            return (SignatureState::Unsigned, None);
        }
    }
    if !sig.algorithm.eq_ignore_ascii_case("ed25519") {
        return (
            SignatureState::Invalid,
            Some(format!("不支持的插件签名算法：{}", sig.algorithm)),
        );
    }
    let Some((_, pub_hex)) = OFFICIAL_PUBKEYS
        .iter()
        .find(|(id, _)| *id == sig.key_id)
    else {
        return (
            SignatureState::Invalid,
            Some(format!(
                "签名密钥 {} 不在当前版本的受信任列表里（可能需要更新主程序）",
                sig.key_id
            )),
        );
    };
    let Some(pub_bytes) = decode_hex_32(pub_hex) else {
        return (SignatureState::Invalid, Some("内置官方公钥格式无效".into()));
    };
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pub_bytes) else {
        return (SignatureState::Invalid, Some("内置官方公钥无法加载".into()));
    };
    let Ok(sig_bytes) = base64::engine::general_purpose::STANDARD.decode(sig.value.trim()) else {
        return (SignatureState::Invalid, Some("插件签名不是合法的 base64".into()));
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_bytes.try_into() else {
        return (SignatureState::Invalid, Some("插件签名长度必须为 64 字节".into()));
    };
    let signature = Signature::from_bytes(&sig_arr);

    let payload = format!(
        "agent2api-collector-v1\nid={}\nversion={}\nprotocol={}\ncollector={}\ntarget={}\nbinary={}\nwasm={}\n",
        manifest.id,
        manifest.version,
        manifest.protocol,
        manifest.collector.id,
        COLLECTOR_TARGET,
        sha256_hex(wasm_bytes),
        sha256_hex(wasm_json_bytes),
    );
    match verifying_key.verify(payload.as_bytes(), &signature) {
        Ok(()) => (SignatureState::Verified, None),
        Err(_) => (
            SignatureState::Invalid,
            Some("插件数字签名校验失败，包内容可能被篡改".into()),
        ),
    }
}

fn validate_allowed_roots(roots: &[AllowedRootSpec]) -> Result<(), String> {
    if roots.is_empty() {
        return Err("采集插件必须在 wasm.json 中声明至少一条 allowed_roots 目录范围".into());
    }
    if roots.len() > 32 {
        return Err("采集插件声明的目录规则不能超过 32 条".into());
    }
    for spec in roots {
        match spec.base.as_str() {
            "home" | "app_config" | "app_data" | "local_app_data" => {}
            "env_or_home" => {
                let env_name = spec
                    .env
                    .as_deref()
                    .ok_or_else(|| "env_or_home 目录规则缺少 env 名称".to_string())?;
                if !is_safe_env_var(env_name) {
                    return Err(format!("不允许读取该环境变量作为采集根目录：{env_name}"));
                }
                if let Some(fb) = spec.fallback_rel.as_deref().filter(|s| !s.is_empty()) {
                    if !is_safe_rel_path(fb) {
                        return Err(format!("无效的回落相对路径：{fb}"));
                    }
                }
            }
            other => {
                return Err(format!("不支持的目录基准类型：{other}"));
            }
        }
        if !spec.rel.is_empty() {
            if !is_safe_rel_path(&spec.rel) {
                return Err(format!("目录规则包含非法相对路径：{}", spec.rel));
            }
            let wildcard_count = spec.rel.split('/').filter(|seg| *seg == "*").count();
            if wildcard_count > 1
                || spec
                    .rel
                    .split('/')
                    .any(|seg| seg.contains('*') && seg != "*")
            {
                return Err(format!("目录通配符仅允许单段 `*`：{}", spec.rel));
            }
        }
        if spec.kind.trim().is_empty() || spec.label.trim().is_empty() {
            return Err("目录规则缺少 kind 或 label".into());
        }
    }
    Ok(())
}

const MAX_COLLECTOR_REQUIRES_ENTRIES: usize = 256;

/// 按当前主程序版本与只读采集能力集合做兼容性预检。
/// - `collector.*` 未知能力引导升级主程序；
/// - 任何非 `collector.*` 的能力（如 `http.v1`、`websocket.v1` 等联网或提供商能力）仍严词拒绝。
pub fn check_collector_host_compatibility(
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: &[String],
    min_app_version: Option<&str>,
) -> HostCompatibility {
    check_collector_host_compatibility_for_version(
        CURRENT_VERSION,
        protocol,
        abi,
        requires,
        min_app_version,
    )
}

pub(crate) fn check_collector_host_compatibility_for_version(
    current_version: &str,
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: &[String],
    min_app_version: Option<&str>,
) -> HostCompatibility {
    let normalized_min = normalize_min_app_version(min_app_version);
    if let Some(proto_ver) = protocol {
        if proto_ver > COLLECTOR_PROTOCOL {
            return HostCompatibility::fail(
                true,
                Vec::new(),
                normalized_min,
                format!(
                    "当前软件版本过低，该采集插件要求协议版本 {proto_ver}（当前支持 {COLLECTOR_PROTOCOL}），请先升级主程序"
                ),
            );
        }
        if proto_ver < COLLECTOR_PROTOCOL {
            return HostCompatibility::fail(
                false,
                Vec::new(),
                normalized_min,
                format!(
                    "当前采集插件版本过旧，要求协议版本 {proto_ver}（当前支持 {COLLECTOR_PROTOCOL}），请更新插件到最新版本"
                ),
            );
        }
    }
    if let Err(reason) = check_min_app_version_for(current_version, min_app_version) {
        return HostCompatibility::fail(true, Vec::new(), normalized_min, reason);
    }
    if let Some(declared_abi) = abi {
        if declared_abi > COLLECTOR_ABI {
            return HostCompatibility::fail(
                true,
                Vec::new(),
                normalized_min,
                format!(
                    "当前软件版本过低，该采集插件需要 ABI {declared_abi}（当前支持 {COLLECTOR_ABI}），请先升级主程序"
                ),
            );
        }
        if declared_abi < COLLECTOR_ABI {
            return HostCompatibility::fail(
                false,
                Vec::new(),
                normalized_min,
                format!(
                    "当前采集插件版本过旧，需要 ABI {declared_abi}（当前支持 {COLLECTOR_ABI}），请更新插件到最新版本"
                ),
            );
        }
    }
    if requires.len() > MAX_COLLECTOR_REQUIRES_ENTRIES {
        return HostCompatibility::fail(
            false,
            Vec::new(),
            normalized_min,
            "采集插件能力声明过多".to_string(),
        );
    }
    let mut missing_collector_caps = Vec::new();
    for cap in requires {
        if COLLECTOR_CAPABILITIES.contains(&cap.as_str()) {
            continue;
        }
        if cap.starts_with("collector.") {
            if !missing_collector_caps.contains(cap) {
                missing_collector_caps.push(cap.clone());
            }
        } else {
            return HostCompatibility::fail(
                false,
                Vec::new(),
                normalized_min,
                format!(
                    "本机采集插件不允许申请能力「{cap}」（采集插件严格断网、仅支持受控只读能力）"
                ),
            );
        }
    }
    if !missing_collector_caps.is_empty() {
        let joined = missing_collector_caps
            .iter()
            .take(8)
            .map(|s| s.chars().filter(|c| !c.is_control()).take(80).collect::<String>())
            .collect::<Vec<_>>()
            .join("、");
        return HostCompatibility::fail(
            true,
            missing_collector_caps,
            normalized_min,
            format!("当前软件版本过低，不支持该采集插件所需能力（{joined}），请先升级主程序"),
        );
    }
    HostCompatibility::ok(normalized_min)
}

fn validate_wasm_manifest(wasm: &CollectorWasmManifest) -> Result<(), String> {
    let compat = check_collector_host_compatibility(None, Some(wasm.abi), &wasm.requires, None);
    if !compat.compatible {
        return Err(compat.reason.unwrap_or_else(|| "采集插件与当前主程序不兼容".into()));
    }
    if !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&wasm.memory_mib) {
        return Err(format!(
            "采集插件内存上限必须在 {MIN_MEMORY_MIB}–{MAX_MEMORY_MIB} MiB 之间"
        ));
    }
    let seen: HashSet<&str> = wasm.requires.iter().map(String::as_str).collect();
    if !seen.contains("collector.fs.v1") && !seen.contains("collector.sqlite.v1") {
        return Err("采集插件至少需要声明 collector.fs.v1 或 collector.sqlite.v1".into());
    }
    validate_allowed_roots(&wasm.allowed_roots)?;
    Ok(())
}

/// 校验并暂存采集插件 ZIP，供安装前预览与原子落盘使用。
pub fn prepare_zip_bytes(
    bytes: &[u8],
    expected_id: Option<&str>,
    expected_version: Option<&str>,
    require_signed: bool,
) -> Result<PreparedCollectorZip, String> {
    if bytes.is_empty() || bytes.len() > MAX_COLLECTOR_ZIP_BYTES {
        return Err(format!(
            "本机采集插件包必须为非空且不超过 {} MiB 的 zip",
            MAX_COLLECTOR_ZIP_BYTES / (1024 * 1024)
        ));
    }
    let staging = collectors_dir().join(".staging").join(format!(
        "col-{}-{}-{}",
        std::process::id(),
        logging::now_ms(),
        STAGING_SEQ.fetch_add(1, Ordering::Relaxed),
    ));
    std::fs::create_dir_all(&staging)
        .map_err(|err| format!("创建临时解包目录失败：{err}"))?;

    let result = (|| -> Result<PreparedCollectorZip, String> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|err| format!("无法解析插件 ZIP 包：{err}"))?;
        if archive.len() == 0 || archive.len() > MAX_COLLECTOR_ZIP_ENTRIES {
            return Err("插件包文件数量无效或超出上限".into());
        }
        let mut total_unpacked: u64 = 0;
        let max_unpacked: u64 = 48 * 1024 * 1024;
        for idx in 0..archive.len() {
            let mut file = archive
                .by_index(idx)
                .map_err(|err| format!("读取 ZIP 条目失败：{err}"))?;
            let raw_name = file.name().replace('\\', "/");
            if raw_name.is_empty() || raw_name.ends_with('/') {
                continue;
            }
            if !is_safe_rel_path(&raw_name) {
                return Err(format!("插件包包含非法路径：{raw_name}"));
            }
            if raw_name == "ui" || raw_name.starts_with("ui/") {
                return Err("本机采集插件禁止携带可执行网页或 ui/ 目录".into());
            }
            let out_path = staging.join(&raw_name);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("解包创建目录失败：{err}"))?;
            }
            let mut buf = Vec::new();
            let limit = (max_unpacked.saturating_sub(total_unpacked)) + 1;
            file.by_ref()
                .take(limit)
                .read_to_end(&mut buf)
                .map_err(|err| format!("解压条目失败：{err}"))?;
            total_unpacked = total_unpacked.saturating_add(buf.len() as u64);
            if total_unpacked > max_unpacked {
                return Err("插件包解压后体积超出 48 MiB 安全上限".into());
            }
            std::fs::write(&out_path, &buf)
                .map_err(|err| format!("写入解包文件失败：{err}"))?;
        }

        let pack_raw = std::fs::read_to_string(staging.join("pack.json"))
            .map_err(|_| "本机采集插件缺少 pack.json".to_string())?;
        let manifest: CollectorPackManifest = serde_json::from_str(&pack_raw)
            .map_err(|err| format!("pack.json 格式无效：{err}"))?;

        if manifest.category != COLLECTOR_CATEGORY {
            return Err("pack.json 的 category 必须为 local_collector".into());
        }
        let pack_compat = check_collector_host_compatibility(
            Some(manifest.protocol),
            None,
            &[],
            manifest.min_app_version.as_deref(),
        );
        if !pack_compat.compatible {
            return Err(pack_compat.reason.unwrap_or_else(|| "采集插件与当前主程序不兼容".into()));
        }
        if !is_valid_slug(&manifest.id) {
            return Err("插件包 id 只能包含小写字母、数字和短横线".into());
        }
        if !is_valid_slug(&manifest.collector.id) {
            return Err("collector.id 只能包含小写字母、数字和短横线".into());
        }
        if manifest.name.trim().is_empty() || manifest.collector.name.trim().is_empty() {
            return Err("插件名称不能为空".into());
        }
        if compare_versions(&manifest.version, &manifest.version).is_none() {
            return Err("插件版本号不是合法的语义化版本".into());
        }
        if expected_id.is_some_and(|id| id != manifest.id)
            || expected_version.is_some_and(|ver| ver != manifest.version)
        {
            return Err("插件包 id 或版本与预览/发行版声明不一致，已拒绝安装".into());
        }
        if manifest.entry.len() != 1 {
            return Err("本机采集插件只能声明一个 wasm32-unknown-unknown 跨平台入口".into());
        }
        let entry = manifest
            .entry
            .get(COLLECTOR_TARGET)
            .cloned()
            .ok_or_else(|| format!("插件缺少 {COLLECTOR_TARGET} 入口"))?;
        if !is_safe_rel_path(&entry) {
            return Err("插件入口路径无效".into());
        }
        if let Some(icons) = manifest.icons.as_deref().filter(|s| !s.is_empty()) {
            if !is_safe_rel_path(icons) {
                return Err("图标目录必须是包内相对路径".into());
            }
        }

        let wasm_json_bytes = std::fs::read(staging.join("wasm.json"))
            .map_err(|_| "本机采集插件缺少 wasm.json 权限清单".to_string())?;
        if wasm_json_bytes.len() > 32 * 1024 {
            return Err("wasm.json 权限清单超过 32 KiB 上限".into());
        }
        // 安装校验前先解析顶层对象核对 ABI 与能力（未知 collector.* 引导升级主程序，联网能力严词拒绝）。
        let raw_wasm: Value = serde_json::from_slice(&wasm_json_bytes)
            .map_err(|err| format!("wasm.json 格式无效：{err}"))?;
        let wasm_obj = raw_wasm
            .as_object()
            .ok_or_else(|| "wasm.json 顶层必须是 JSON 对象".to_string())?;
        let pre_abi = wasm_obj
            .get("abi")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let pre_requires: Vec<String> = wasm_obj
            .get("requires")
            .and_then(Value::as_array)
            .filter(|arr| arr.iter().all(Value::is_string))
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let pre_compat = check_collector_host_compatibility(
            Some(manifest.protocol),
            pre_abi,
            &pre_requires,
            manifest.min_app_version.as_deref(),
        );
        if !pre_compat.compatible {
            return Err(pre_compat.reason.unwrap_or_else(|| "采集插件与当前主程序不兼容".into()));
        }
        let wasm_manifest: CollectorWasmManifest = serde_json::from_slice(&wasm_json_bytes)
            .map_err(|err| format!("wasm.json 格式无效：{err}"))?;
        validate_wasm_manifest(&wasm_manifest)?;

        let wasm_bytes = std::fs::read(staging.join(&entry))
            .map_err(|_| format!("找不到入口 Wasm 模块：{entry}"))?;
        if wasm_bytes.len() < 8 || &wasm_bytes[..8] != b"\0asm\x01\0\0\0" {
            return Err("入口文件不是有效的 WebAssembly 模块".into());
        }
        super::sandbox::validate_wasm_module(&wasm_bytes)?;

        let (sig_state, sig_err) =
            verify_collector_signature(&manifest, &wasm_bytes, &wasm_json_bytes);
        if sig_state == SignatureState::Invalid {
            return Err(sig_err.unwrap_or_else(|| "插件数字签名校验失败".into()));
        }
        if require_signed && sig_state != SignatureState::Verified {
            return Err("此安装方式仅接受官方签名校验通过的本机采集插件".into());
        }
        let signed = sig_state == SignatureState::Verified;
        let source = if signed {
            "official".to_string()
        } else {
            "local".to_string()
        };
        let source_info = Some(if signed {
            PackInstallSource::Official
        } else {
            PackInstallSource::Local
        });

        Ok(PreparedCollectorZip {
            staging: staging.clone(),
            manifest,
            wasm_manifest,
            entry,
            sha256: sha256_hex(bytes),
            signed,
            source,
            source_info,
        })
    })();

    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

pub fn check_source_conflict(
    pack_id: &str,
    collector_id: Option<&str>,
    incoming: &PackInstallSource,
    version: Option<&str>,
) -> Result<Option<String>, String> {
    let registry = CollectorRegistry::load();
    if let Some(cid) = collector_id {
        if let Some(conflict) = registry
            .packs
            .iter()
            .find(|p| p.collector_id == cid && p.id != pack_id)
        {
            return Err(format!(
                "采集对象「{cid}」已由插件「{}」接管，请先卸载原插件",
                conflict.id
            ));
        }
    }
    let Some(prev) = registry.packs.iter().find(|p| p.id == pack_id) else {
        return Ok(None);
    };
    let existing = prev.effective_source();
    if matches!(existing, PackInstallSource::Official)
        && !matches!(incoming, PackInstallSource::Official | PackInstallSource::Local)
    {
        return Err("该插件已由官方来源安装，不能从第三方来源覆盖更新；如需更换来源请先卸载原插件".to_string());
    }
    if !matches!(incoming, PackInstallSource::Local)
        && !matches!(existing, PackInstallSource::Local)
        && !existing.same_origin(incoming)
    {
        return Err("该插件已由其他来源安装，不能跨来源直接覆盖；如需更换来源请先卸载原插件".to_string());
    }
    if let Some(ver) = version {
        if !matches!(incoming, PackInstallSource::Local)
            && compare_versions(ver, &prev.version) == Some(-1)
        {
            return Err(format!(
                "已安装更高版本（v{}），不能降级到 v{ver}",
                prev.version
            ));
        }
    }
    Ok(Some(prev.version.clone()))
}

impl PreparedCollectorZip {
    pub fn id(&self) -> &str { &self.manifest.id }
    pub fn collector_id(&self) -> &str { &self.manifest.collector.id }
    pub fn name(&self) -> &str { self.manifest.name.trim() }
    pub fn description(&self) -> &str { self.manifest.description.trim() }
    pub fn version(&self) -> &str { &self.manifest.version }
    pub fn signed(&self) -> bool { self.signed }
    pub fn sha256(&self) -> &str { &self.sha256 }
    pub fn homepage(&self) -> Option<&str> { self.manifest.homepage.as_deref() }
    pub fn requires(&self) -> &[String] { &self.wasm_manifest.requires }
    pub fn allowed_roots(&self) -> &[AllowedRootSpec] { &self.wasm_manifest.allowed_roots }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    pub fn with_source_info(mut self, info: PackInstallSource) -> Self {
        self.source = match &info {
            PackInstallSource::Official => "official",
            PackInstallSource::CommunityWasm { .. } => "community",
            PackInstallSource::CustomSource { .. } => "custom_source",
            PackInstallSource::GithubRepo { .. } => "github_repo",
            PackInstallSource::Local => "local",
        }
        .to_string();
        self.source_info = Some(info);
        self
    }

    pub fn preview(&self) -> Value {
        let registry = CollectorRegistry::load();
        let previous = registry.packs.iter().find(|p| p.id == self.manifest.id);
        let readable_roots: Vec<Value> = self
            .wasm_manifest
            .allowed_roots
            .iter()
            .map(|r| {
                json!({
                    "base": r.base,
                    "env": r.env,
                    "rel": r.rel,
                    "kind": r.kind,
                    "label": r.label,
                    "wsl": r.wsl,
                    "auxiliary": r.auxiliary,
                })
            })
            .collect();
        json!({
            "id": self.manifest.id,
            "collectorId": self.manifest.collector.id,
            "name": self.manifest.name,
            "description": self.manifest.description,
            "version": self.manifest.version,
            "signed": self.signed,
            "sha256": self.sha256,
            "previousVersion": previous.map(|p| p.version.as_str()),
            "enabled": previous.map(|p| p.enabled).unwrap_or(self.manifest.collector.default_enabled),
            "kind": COLLECTOR_CATEGORY,
            "requires": self.wasm_manifest.requires,
            "allowedRoots": readable_roots,
            "offlineOnly": true,
        })
    }

    pub fn install(self) -> Result<InstalledCollectorPack, String> {
        self.install_with_db_sync(true)
    }

    pub fn install_with_db_sync(mut self, sync_db: bool) -> Result<InstalledCollectorPack, String> {
        let incoming_source = self.source_info.clone().unwrap_or_else(|| {
            if self.signed || self.source == "official" {
                PackInstallSource::Official
            } else {
                PackInstallSource::Local
            }
        });
        check_source_conflict(
            &self.manifest.id,
            Some(&self.manifest.collector.id),
            &incoming_source,
            Some(&self.manifest.version),
        )?;
        let mut registry = CollectorRegistry::load();

        let target_dir = pack_version_dir(&self.manifest.id, &self.manifest.version);
        if let Some(parent) = target_dir.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建插件目标目录失败：{err}"))?;
        }
        if target_dir.exists() {
            let _ = std::fs::remove_dir_all(&target_dir);
        }
        std::fs::rename(&self.staging, &target_dir).or_else(|_| {
            copy_dir_recursive(&self.staging, &target_dir)?;
            let _ = std::fs::remove_dir_all(&self.staging);
            Ok::<(), String>(())
        })?;
        // 阻止 Drop 删除已搬走的目录
        self.staging = PathBuf::new();

        let previous = registry.packs.iter().find(|p| p.id == self.manifest.id).cloned();
        let enabled = previous
            .as_ref()
            .map(|p| p.enabled)
            .unwrap_or(self.manifest.collector.default_enabled);

        let record = InstalledCollectorPack {
            id: self.manifest.id.clone(),
            collector_id: self.manifest.collector.id.clone(),
            name: self.manifest.name.trim().to_string(),
            description: self.manifest.description.trim().to_string(),
            version: self.manifest.version.clone(),
            entry: self.entry.clone(),
            icons: self.manifest.icons.clone(),
            homepage: self.manifest.homepage.clone(),
            path_hint: self.manifest.collector.path_hint.trim().to_string(),
            path_note: self.manifest.collector.path_note.trim().to_string(),
            default_enabled: self.manifest.collector.default_enabled,
            enabled,
            signed: self.signed,
            verified: self.wasm_manifest.verified,
            source: self.source.clone(),
            source_info: Some(incoming_source),
            sha256: self.sha256.clone(),
            installed_at: logging::now_ms(),
            requires: self.wasm_manifest.requires.clone(),
            allowed_roots: self.wasm_manifest.allowed_roots.clone(),
            memory_mib: self.wasm_manifest.memory_mib,
        };

        // 握手一次 `collector.info`，确认模块实际可加载运行
        let wasm_path = pack_wasm_path(&record);
        let guard = super::roots::PathGuard::empty();
        super::sandbox::invoke_collector(
            &wasm_path,
            &pack_wasm_manifest(&record),
            &guard,
            "collector.info",
            json!({}),
            super::sandbox::INFO_FUEL_BUDGET,
        )
        .map_err(|err| {
            let _ = std::fs::remove_dir_all(&target_dir);
            format!("采集插件自检失败：{err}")
        })?;

        if let Some(pos) = registry.packs.iter().position(|p| p.id == record.id) {
            let old_ver = registry.packs[pos].version.clone();
            registry.packs[pos] = record.clone();
            registry.save()?;
            if old_ver != record.version {
                let old_dir = pack_version_dir(&record.id, &old_ver);
                let _ = std::fs::remove_dir_all(old_dir);
            }
        } else {
            registry.packs.push(record.clone());
            registry.save()?;
        }

        if sync_db {
            // 确保本地设置表里同步注册该 collector_id
            super::settings::ensure_collector_entry(&record.collector_id, record.enabled);
        }
        super::sandbox::invalidate_cache_for(&wasm_path);
        super::notify_settings_changed();
        Ok(record)
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|err| format!("创建目录失败：{err}"))?;
    let entries = std::fs::read_dir(src).map_err(|err| format!("读取临时目录失败：{err}"))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|err| format!("复制插件文件失败：{err}"))?;
        }
    }
    Ok(())
}

pub fn set_pack_enabled(pack_id: &str, enabled: bool) -> Result<InstalledCollectorPack, String> {
    set_pack_enabled_with_db_sync(pack_id, enabled, true)
}

pub fn set_pack_enabled_with_db_sync(
    pack_id: &str,
    enabled: bool,
    sync_db: bool,
) -> Result<InstalledCollectorPack, String> {
    let mut registry = CollectorRegistry::load();
    let Some(pack) = registry.packs.iter_mut().find(|p| p.id == pack_id) else {
        return Err(format!("未找到本机采集插件：{pack_id}"));
    };
    pack.enabled = enabled;
    let updated = pack.clone();
    registry.save()?;
    if sync_db {
        super::settings::set_collector_enabled(&updated.collector_id, enabled);
    }
    super::notify_settings_changed();
    Ok(updated)
}

/// 导出已安装的本机采集插件包为 ZIP 字节与建议文件名。
pub fn export_pack_zip(pack_id: &str) -> Result<(String, Vec<u8>), String> {
    let clean = pack_id.trim();
    if !is_valid_slug(clean) {
        return Err("插件标识无效".to_string());
    }
    let Some(pack) = find_by_pack_id(clean) else {
        return Err("未找到对应的已安装采集插件".to_string());
    };
    let dir = pack_version_dir(&pack.id, &pack.version);
    let bytes = crate::server::core::plugin_host::export::zip_dir_bytes(
        &dir,
        MAX_COLLECTOR_ZIP_BYTES,
        MAX_COLLECTOR_ZIP_ENTRIES,
    )?;
    let filename =
        crate::server::core::plugin_host::export::safe_zip_filename(&pack.id, &pack.version);
    Ok((filename, bytes))
}

pub fn uninstall_pack(pack_id: &str) -> Result<InstalledCollectorPack, String> {
    let mut registry = CollectorRegistry::load();
    let Some(pos) = registry.packs.iter().position(|p| p.id == pack_id) else {
        return Err(format!("未找到本机采集插件：{pack_id}"));
    };
    let removed = registry.packs.remove(pos);
    registry.save()?;
    let wasm_path = pack_wasm_path(&removed);
    super::sandbox::invalidate_cache_for(&wasm_path);
    let pack_root = collectors_dir().join(&removed.id);
    if pack_root.exists() {
        let _ = std::fs::remove_dir_all(&pack_root);
    }
    super::notify_settings_changed();
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_compat_checks_min_app_version_and_abi() {
        let too_old = check_collector_host_compatibility_for_version(
            "3.7.6",
            Some(1),
            Some(1),
            &["collector.fs.v1".into()],
            Some("3.8.0"),
        );
        assert!(!too_old.compatible);
        assert!(too_old.upgrade_app_required);
        assert!(too_old.reason.as_deref().unwrap_or("").contains("请先升级主程序"));

        let abi_hi = check_collector_host_compatibility_for_version(
            "3.7.6",
            Some(1),
            Some(2),
            &["collector.fs.v1".into()],
            None,
        );
        assert!(!abi_hi.compatible);
        assert!(abi_hi.upgrade_app_required);

        let abi_lo = check_collector_host_compatibility_for_version(
            "3.7.6",
            Some(1),
            Some(0),
            &["collector.fs.v1".into()],
            None,
        );
        assert!(!abi_lo.compatible);
        assert!(!abi_lo.upgrade_app_required);
    }

    #[test]
    fn collector_compat_guides_upgrade_for_unknown_collector_cap_and_rejects_network_cap() {
        let future_collector = check_collector_host_compatibility_for_version(
            "3.7.6",
            Some(1),
            Some(1),
            &["collector.fs.v1".into(), "collector.git.v1".into()],
            None,
        );
        assert!(!future_collector.compatible);
        assert!(future_collector.upgrade_app_required);
        assert_eq!(future_collector.missing_capabilities, vec!["collector.git.v1".to_string()]);
        assert!(future_collector.reason.as_deref().unwrap_or("").contains("请先升级主程序"));

        let network = check_collector_host_compatibility_for_version(
            "3.7.6",
            Some(1),
            Some(1),
            &["collector.fs.v1".into(), "http.v1".into()],
            None,
        );
        assert!(!network.compatible);
        assert!(!network.upgrade_app_required);
        assert!(network.reason.as_deref().unwrap_or("").contains("不允许申请能力"));
    }

    #[test]
    fn collector_pack_manifest_accepts_min_app_version_aliases() {
        let camel: CollectorPackManifest = serde_json::from_value(json!({
            "id": "demo-col",
            "name": "Demo",
            "version": "1.0.0",
            "category": "local_collector",
            "protocol": 1,
            "minAppVersion": "3.8.0",
            "collector": { "id": "demo", "name": "Demo" },
            "entry": { "wasm32-unknown-unknown": "demo.wasm" }
        }))
        .expect("camelCase");
        assert_eq!(camel.min_app_version.as_deref(), Some("3.8.0"));

        let snake: CollectorPackManifest = serde_json::from_value(json!({
            "id": "demo-col",
            "name": "Demo",
            "version": "1.0.0",
            "category": "local_collector",
            "protocol": 1,
            "min_app_version": "3.9.0",
            "collector": { "id": "demo", "name": "Demo" },
            "entry": { "wasm32-unknown-unknown": "demo.wasm" }
        }))
        .expect("snake_case");
        assert_eq!(snake.min_app_version.as_deref(), Some("3.9.0"));
    }
}
