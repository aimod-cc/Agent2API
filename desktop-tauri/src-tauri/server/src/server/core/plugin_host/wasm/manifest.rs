use std::io::Read;
use std::path::{Path, PathBuf};

use agent2api_provider_protocol as proto;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::server::core::update::{compare_versions, CURRENT_VERSION};

pub const TARGET: &str = "wasm32-unknown-unknown";
pub const ABI: u32 = 1;
pub const CAPABILITIES: &[&str] = &[
    "http.v1", "http.timeout.v1", "websocket.v1", "accounts.cas.v1", "settings.v1", "sessions.v1",
    "clock.v1", "random.v1", "locks.v1", "catalog.v1", "chat.stream.v1",
    "login.forms.v1", "checkin.rolling.v1", "errors.v1", "accounts.identity.v1",
    "catalog.accounts.v1", "state.v1", "resources.v1", "images.v1", "videos.v1", "tasks.v1",
    "login.interaction.v1", "login.callback.v1", "login.captcha.geetest.v1", "login.captcha.alicom4.v1",
    "login.captcha.tcaptcha.v1", "login.captcha.geetest4.v1", "login.captcha.yidun.v1",
    "login.captcha.dingxiang.v1", "login.captcha.turnstile.v1", "login.captcha.recaptcha.v1",
    "login.captcha.hcaptcha.v1", "native.helpers.v1",
    "settings.schema.v1", "login.sms.v1", "login.sms.alicom4.v1", "login.device.v1", "resources.fetch-public.v1", "protocol.convert.v1",
    "http.account-origin.v1", "runtime.platform.v1", "verification.account.v1", "verification.claim.v1",
    "runtime.architecture.v1", "runtime.client-fingerprint.v1", "request.context.v1",
    "login.managed.v1", "login.loopback.v1", "login.captcha.aliyun.v1",
    "resources.inbound-images.v1", "login.desktop.chatglm.v1", "http.catpaw-turn.v1",
    "claim.doubao-tasks.v1", "http.managed-task.v1",
    "http.codearts-session.v1", "login.codearts.v1", "desktop.credentials.v1", "http.doubao-turn.v1",
    "crypto.deepseek-pow.v1", "crypto.monkeycode-cap.v1", "crypto.pow.v1",
    "desktop.launch.v1", "resources.cookie-file.v1", "credential.kiro-external-refresh.v1",
    "antigravity.acp.v1", "login.webview-capture.v1", "desktop.credentials.declarative.v1",
];
/// 已从主程序下线的旧能力名：旧版插件若仍声明这些能力，可明确引导用户更新插件。
const RETIRED_CAPABILITIES: &[&str] = &[
    "credentials.legacy-import.v1",
    "credential.codearts-refresh.v1",
];
/// `requires` 数组防 DoS 硬上限：远大于已知能力数量，避免新插件声明新增能力时被误判为「声明过多」。
const MAX_REQUIRES_ENTRIES: usize = 256;
/// `Manifest` 已知顶层字段白名单，用于在反序列化前/失败后识别新版插件新增的未知配置项。
const KNOWN_MANIFEST_FIELDS: &[&str] = &[
    "abi",
    "requires",
    "origins",
    "account_origin",
    "desktop_launch",
    "managed_login",
    "webview_capture",
    "desktop_credentials",
    "managed_task",
    "helpers",
    "memory_mib",
    "concurrency",
    "concurrency_hard_limit",
    "sanitize_rules",
    "verified",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCompatibility {
    pub compatible: bool,
    pub upgrade_app_required: bool,
    pub missing_capabilities: Vec<String>,
    pub min_app_version: Option<String>,
    pub reason: Option<String>,
}

impl HostCompatibility {
    pub(crate) fn ok(min_app_version: Option<String>) -> Self {
        Self {
            compatible: true,
            upgrade_app_required: false,
            missing_capabilities: Vec::new(),
            min_app_version,
            reason: None,
        }
    }

    pub(crate) fn fail(
        upgrade_app_required: bool,
        missing_capabilities: Vec<String>,
        min_app_version: Option<String>,
        reason: String,
    ) -> Self {
        Self {
            compatible: false,
            upgrade_app_required,
            missing_capabilities,
            min_app_version,
            reason: Some(reason),
        }
    }
}

pub(crate) fn normalize_min_app_version(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    compare_versions(clean, clean)?;
    Some(clean.to_string())
}

pub(crate) fn check_min_app_version_for(current_version: &str, min_app_version: Option<&str>) -> Result<Option<String>, String> {
    let Some(clean_min) = normalize_min_app_version(min_app_version) else {
        return Ok(None);
    };
    let clean_cur = current_version
        .trim()
        .strip_prefix('v')
        .or_else(|| current_version.trim().strip_prefix('V'))
        .unwrap_or(current_version.trim());
    if compare_versions(clean_cur, &clean_min) == Some(-1) {
        return Err(format!(
            "当前软件版本（v{clean_cur}）过低，该插件需要主程序 v{clean_min} 及以上版本，请先升级主程序"
        ));
    }
    Ok(Some(clean_min))
}

fn format_display_list(items: &[String]) -> String {
    items
        .iter()
        .take(8)
        .map(|s| s.chars().filter(|c| !c.is_control()).take(80).collect::<String>())
        .collect::<Vec<_>>()
        .join("、")
}

pub(crate) fn check_host_compatibility_for_version(
    current_version: &str,
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: &[String],
    min_app_version: Option<&str>,
) -> HostCompatibility {
    let normalized_min = normalize_min_app_version(min_app_version);
    if let Some(proto_ver) = protocol {
        if proto_ver > proto::PROTOCOL_VERSION {
            return HostCompatibility::fail(
                true,
                Vec::new(),
                normalized_min,
                format!(
                    "当前软件版本过低，该插件要求协议版本 {proto_ver}（当前支持 {}），请先升级主程序",
                    proto::PROTOCOL_VERSION
                ),
            );
        }
        if proto_ver < proto::PROTOCOL_VERSION {
            return HostCompatibility::fail(
                false,
                Vec::new(),
                normalized_min,
                format!(
                    "当前插件版本过旧，要求协议版本 {proto_ver}（当前支持 {}），请更新插件到最新版本",
                    proto::PROTOCOL_VERSION
                ),
            );
        }
    }
    if let Err(reason) = check_min_app_version_for(current_version, min_app_version) {
        return HostCompatibility::fail(true, Vec::new(), normalized_min, reason);
    }
    if let Some(declared_abi) = abi {
        if declared_abi > ABI {
            return HostCompatibility::fail(
                true,
                Vec::new(),
                normalized_min,
                format!(
                    "当前软件版本过低，该插件需要 Wasm 接口 {declared_abi}（当前支持 {ABI}），请先升级主程序"
                ),
            );
        }
        if declared_abi < ABI {
            return HostCompatibility::fail(
                false,
                Vec::new(),
                normalized_min,
                format!(
                    "当前插件版本过旧，需要 Wasm 接口 {declared_abi}（当前支持 {ABI}），请更新插件到最新版本"
                ),
            );
        }
    }
    if requires.len() > MAX_REQUIRES_ENTRIES {
        return HostCompatibility::fail(
            false,
            Vec::new(),
            normalized_min,
            "Wasm 能力声明过多".to_string(),
        );
    }
    let mut missing = Vec::new();
    let mut retired = Vec::new();
    for cap in requires {
        if CAPABILITIES.contains(&cap.as_str()) {
            continue;
        }
        if RETIRED_CAPABILITIES.contains(&cap.as_str()) {
            if !retired.contains(cap) {
                retired.push(cap.clone());
            }
        } else if !missing.contains(cap) {
            missing.push(cap.clone());
        }
    }
    if !missing.is_empty() {
        let joined = format_display_list(&missing);
        return HostCompatibility::fail(
            true,
            missing,
            normalized_min,
            format!("当前软件版本过低，不支持该插件所需能力（{joined}），请先升级主程序"),
        );
    }
    if !retired.is_empty() {
        let joined = format_display_list(&retired);
        return HostCompatibility::fail(
            false,
            Vec::new(),
            normalized_min,
            format!("当前插件版本过旧，所依赖的旧能力（{joined}）已下线，请更新插件到最新版本"),
        );
    }
    HostCompatibility::ok(normalized_min)
}

pub fn check_host_compatibility(
    protocol: Option<u32>,
    abi: Option<u32>,
    requires: &[String],
    min_app_version: Option<&str>,
) -> HostCompatibility {
    check_host_compatibility_for_version(CURRENT_VERSION, protocol, abi, requires, min_app_version)
}

pub fn error_requires_app_upgrade(msg: &str) -> bool {
    msg.contains("请先升级主程序")
        || msg.contains("升级主程序后再安装")
        || (msg.contains("当前软件版本") && msg.contains("过低"))
        || msg.contains("需要主程序 v")
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub abi: u32,
    pub requires: Vec<String>,
    pub origins: Vec<String>,
    #[serde(default)]
    pub account_origin: Option<super::account_origin::Declaration>,
    #[serde(default)]
    pub desktop_launch: Option<super::desktop_launch::declaration::Declaration>,
    #[serde(default)]
    pub managed_login: Option<super::managed_policy::Declaration>,
    #[serde(default)]
    pub webview_capture: Option<super::webview_capture::Declaration>,
    #[serde(default)]
    pub desktop_credentials: Option<super::desktop_credentials::declarative::Declaration>,
    #[serde(default, deserialize_with = "super::managed_task::declaration::optional")]
    pub(crate) managed_task: Option<super::managed_task::declaration::Declaration>,
    #[serde(default)]
    pub helpers: Vec<String>,
    #[serde(default = "memory_default")]
    pub memory_mib: usize,
    #[serde(default = "concurrency_default")]
    pub concurrency: usize,
    #[serde(default)]
    pub concurrency_hard_limit: Option<usize>,
    #[serde(default)]
    pub sanitize_rules: Vec<crate::server::core::sanitize::SanitizeRule>,
    #[serde(default)]
    pub verified: bool,
}

pub const MIN_MEMORY_MIB: usize = 8;
pub const DEFAULT_MEMORY_MIB: usize = 128;
/// `wasm.json` 可以声明的内存上限；声明格式与合法范围不随运行期兜底变化。
pub const MAX_MEMORY_MIB: usize = 256;
/// 对话调用的保底运行内存：宿主兜底抬高，旧包不必改声明。
pub const CONVERSATION_MEMORY_MIB: usize = 256;
/// 单个实例运行内存的封顶：按入站体积放大后最多到这里。
pub const PEAK_MEMORY_MIB: usize = 1024;
/// 每字节入站消息为实例预留的内存倍数：输入副本、解析后的请求树与插件改写出的正文各占一份，另留余量给分配器。
const MEMORY_PER_INPUT_BYTE: usize = 8;

fn memory_default() -> usize { DEFAULT_MEMORY_MIB }
fn concurrency_default() -> usize { 8 }

#[derive(Clone, Debug)]
pub struct Options {
    pub provider: String,
    pub manifest: Manifest,
    /// 插件在 wasm.json 中静态声明的预编译关键词替换规则集（仅对该插件生效）。
    pub sanitize_ruleset: Option<std::sync::Arc<crate::server::core::sanitize::RuleSet>>,
    /// 实际解析的完整wasm.json字节摘要；不代表ZIP归属、安装见证或用户批准。
    source_digest: [u8; 32],
}

pub fn is_wasm(manifest: &proto::PackManifest) -> bool {
    manifest.entry.contains_key(TARGET)
}

pub fn read(dir: &Path, manifest: &proto::PackManifest) -> Result<Option<Options>, String> {
    if !is_wasm(manifest) {
        if dir.join("wasm.json").exists() { return Err("非 Wasm 插件不能声明 Wasm 权限".into()); }
        return Ok(None);
    }
    let file = std::fs::File::open(checked_entry(dir, "wasm.json")?).map_err(|_| "Wasm 插件缺少 wasm.json")?;
    if file.metadata().map_err(|_| "Wasm 权限清单不可读")?.len() > 32 * 1024 {
        return Err("Wasm 权限清单过大".into());
    }
    let mut text = Vec::new();
    file.take(32 * 1024 + 1).read_to_end(&mut text).map_err(|_| "Wasm 权限清单不可读")?;
    if text.len() > 32 * 1024 { return Err("Wasm 权限清单过大".into()); }
    read_bytes(dir, manifest, &text).map(Some)
}

pub(crate) fn read_bytes(dir: &Path, manifest: &proto::PackManifest, text: &[u8]) -> Result<Options, String> {
    read_bytes_for_version(dir, manifest, text, CURRENT_VERSION)
}

pub(crate) fn read_bytes_for_version(
    dir: &Path,
    manifest: &proto::PackManifest,
    text: &[u8],
    current_version: &str,
) -> Result<Options, String> {
    if !is_wasm(manifest) || manifest.entry.len() != 1 || manifest.providers.len() != 1 {
        return Err("Wasm 插件包必须只声明一个提供商和一个跨平台入口".into());
    }
    if !manifest.ui.is_empty() || dir.join("ui").exists() {
        return Err("Wasm 插件只能使用主程序的声明式界面，不能携带可执行网页".into());
    }
    // 第一阶段：严格 JSON 结构校验（32 KiB / UTF-8 / 深度 / 全层级禁重复键）并确认顶层为对象。
    super::managed_task::strict_json::validate(text, 32 * 1024)
        .map_err(|_| "Wasm 权限清单格式无效")?;
    let raw_value: Value = serde_json::from_slice(text).map_err(|_| "Wasm 权限清单格式无效")?;
    let map = raw_value.as_object().ok_or("Wasm 权限清单格式无效")?;

    // 第二阶段：先核对主程序最低版本、ABI 与能力清单，再执行严格字段反序列化，
    // 防止新版插件同时带新能力与新顶层字段时误报为「格式无效」。
    let _ = check_min_app_version_for(current_version, manifest.min_app_version.as_deref())?;
    if let Some(abi_val) = map.get("abi").and_then(Value::as_u64) {
        if abi_val > u64::from(ABI) {
            return Err(format!(
                "当前软件版本过低，该插件需要 Wasm 接口 {abi_val}（当前支持 {ABI}），请先升级主程序"
            ));
        }
        if abi_val < u64::from(ABI) {
            return Err(format!(
                "当前插件版本过旧，需要 Wasm 接口 {abi_val}（当前支持 {ABI}），请更新插件到最新版本"
            ));
        }
    }
    if let Some(req_arr) = map.get("requires").and_then(Value::as_array) {
        if req_arr.len() > MAX_REQUIRES_ENTRIES {
            return Err("Wasm 能力声明过多".into());
        }
        if req_arr.iter().all(Value::is_string) {
            let requires: Vec<String> = req_arr
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect();
            let compat = check_host_compatibility_for_version(
                current_version,
                None,
                None,
                &requires,
                manifest.min_app_version.as_deref(),
            );
            if !compat.compatible {
                return Err(compat.reason.unwrap_or_else(|| "插件与当前软件版本不兼容".into()));
            }
        }
    }

    // 第三阶段：完整严格反序列化（保留 deny_unknown_fields 安全边界）。
    let mut spec: Manifest = match serde_json::from_slice::<super::managed_task::strict_json::Object<Manifest>>(text) {
        Ok(object) => object.0,
        Err(err) => {
            let unknown_keys: Vec<String> = map
                .keys()
                .filter(|key| !KNOWN_MANIFEST_FIELDS.contains(&key.as_str()))
                .cloned()
                .collect();
            if !unknown_keys.is_empty() {
                let joined = format_display_list(&unknown_keys);
                return Err(format!(
                    "Wasm 权限清单包含当前版本不支持的配置项（{joined}），可能是新版插件特性，请先升级主程序"
                ));
            }
            let detail = err.to_string();
            if detail.contains("unknown field") || detail.contains("unknown variant") {
                return Err("Wasm 权限清单包含当前版本尚不支持的新配置项，请先升级主程序后再安装".into());
            }
            return Err("Wasm 权限清单格式无效".into());
        }
    };
    if spec.abi != ABI {
        return Err(if spec.abi > ABI {
            format!("当前软件版本过低，该插件需要 Wasm 接口 {}（当前支持 {ABI}），请先升级主程序", spec.abi)
        } else {
            format!("当前插件版本过旧，需要 Wasm 接口 {}（当前支持 {ABI}），请更新插件到最新版本", spec.abi)
        });
    }
    let compat = check_host_compatibility_for_version(
        current_version,
        None,
        Some(spec.abi),
        &spec.requires,
        manifest.min_app_version.as_deref(),
    );
    if !compat.compatible {
        return Err(compat.reason.unwrap_or_else(|| "插件与当前软件版本不兼容".into()));
    }
    let requires = |name: &str| spec.requires.iter().any(|item| item == name);
    for (capability, dependencies) in [
        ("request.context.v1", &["chat.stream.v1"][..]),
        ("http.timeout.v1", &["http.v1"][..]),
        ("http.doubao-turn.v1", &["http.v1", "http.timeout.v1", "accounts.cas.v1", "chat.stream.v1", "request.context.v1"][..]),
        ("http.codearts-session.v1", &["http.v1", "http.timeout.v1", "accounts.cas.v1", "chat.stream.v1"][..]),
        ("login.codearts.v1", &["login.forms.v1", "sessions.v1"][..]),
        ("desktop.launch.v1", &["accounts.cas.v1"][..]),
        ("antigravity.acp.v1", &["accounts.cas.v1", "chat.stream.v1", "catalog.v1", "login.forms.v1"][..]),
        ("desktop.credentials.v1", &["accounts.cas.v1", "login.forms.v1", "native.helpers.v1"][..]),
        ("desktop.credentials.declarative.v1", &["accounts.cas.v1", "login.forms.v1"][..]),
        ("login.webview-capture.v1", &["login.forms.v1"][..]),
        ("http.managed-task.v1", &["http.v1", "accounts.cas.v1", "chat.stream.v1", "request.context.v1"][..]),
        ("crypto.deepseek-pow.v1", &["http.v1", "http.timeout.v1", "accounts.cas.v1", "chat.stream.v1", "clock.v1"][..]),
        ("crypto.monkeycode-cap.v1", &["http.v1", "http.timeout.v1", "accounts.cas.v1", "clock.v1"][..]),
        ("http.catpaw-turn.v1", &["http.v1", "http.timeout.v1", "accounts.cas.v1", "chat.stream.v1", "request.context.v1"][..]),
        ("http.account-origin.v1", &["http.v1", "accounts.cas.v1"][..]),
        ("settings.schema.v1", &["settings.v1"][..]),
        ("resources.fetch-public.v1", &["resources.v1"][..]),
        ("credential.kiro-external-refresh.v1", &["accounts.cas.v1", "accounts.identity.v1", "locks.v1"][..]),
        ("resources.cookie-file.v1", &["accounts.cas.v1", "login.forms.v1"][..]),
        ("resources.inbound-images.v1", &["resources.v1", "chat.stream.v1"][..]),
        ("login.desktop.chatglm.v1", &["login.forms.v1", "accounts.cas.v1"][..]),
        ("catalog.accounts.v1", &["catalog.v1", "accounts.cas.v1"][..]),
        ("accounts.identity.v1", &["accounts.cas.v1"][..]),
        ("claim.doubao-tasks.v1", &["accounts.cas.v1", "accounts.identity.v1", "http.v1", "http.timeout.v1"][..]),
        ("verification.account.v1", &["accounts.cas.v1", "state.v1"][..]),
        ("verification.claim.v1", &["verification.account.v1"][..]),
        ("login.interaction.v1", &["login.forms.v1", "state.v1"][..]),
        ("login.sms.v1", &["login.forms.v1", "http.v1"][..]),
        ("login.sms.alicom4.v1", &["login.sms.v1"][..]),
        ("login.device.v1", &["login.sms.v1"][..]),
        ("login.managed.v1", &["login.forms.v1", "state.v1"][..]),
        ("login.loopback.v1", &["login.managed.v1"][..]),
    ] {
        if requires(capability) && dependencies.iter().any(|dependency| !requires(dependency)) {
            return Err(format!("Wasm 能力 {capability} 缺少依赖声明"));
        }
    }
    for captcha_cap in [
        "login.captcha.geetest.v1",
        "login.captcha.alicom4.v1",
        "login.captcha.tcaptcha.v1",
        "login.captcha.geetest4.v1",
        "login.captcha.yidun.v1",
        "login.captcha.dingxiang.v1",
        "login.captcha.turnstile.v1",
        "login.captcha.recaptcha.v1",
        "login.captcha.hcaptcha.v1",
    ] {
        if requires(captcha_cap) && !(requires("login.interaction.v1") || requires("login.sms.v1")) {
            return Err(format!("Wasm 能力 {captcha_cap} 需要搭配交互式登录或短信登录能力声明"));
        }
    }
    if requires("login.captcha.aliyun.v1")
        && !(requires("login.managed.v1") || requires("login.interaction.v1") || requires("login.sms.v1"))
    {
        return Err("Wasm 能力 login.captcha.aliyun.v1 需要搭配托管登录、交互式登录或短信登录能力声明".into());
    }
    if (requires("http.codearts-session.v1") || requires("login.codearts.v1")) && manifest.providers[0].id.as_str() != "codearts" {
        return Err("CodeArts 会话和登录能力不能跨提供商使用".into());
    }
    if requires("crypto.deepseek-pow.v1") && manifest.providers[0].id.as_str() != "deepseek-web" {
        return Err("DeepSeek 网页验证计算能力不能跨提供商使用".into());
    }
    if requires("crypto.monkeycode-cap.v1") && !matches!(manifest.providers[0].id.as_str(), "monkeycode" | "monkeycode-intl") {
        return Err("MonkeyCode 官方计算验证不能跨提供商使用".into());
    }
    if requires("desktop.credentials.v1") && super::desktop_credentials::helper(manifest.providers[0].id.as_str())
        .is_none_or(|id| !spec.helpers.iter().any(|helper| helper == id)) {
        return Err("固定本机来源尚未接通或缺少对应读取声明".into());
    }
    if spec.helpers.iter().any(|id| id == super::desktop_credentials::HELPER_RACCOON_REFRESH)
        && (manifest.providers[0].id.as_str() != "raccoon" || !requires("desktop.credentials.v1")) {
        return Err("小浣熊本机续期只能由对应插件通过固定本机凭据入口使用".into());
    }
    for provider in ["kiro", "autoclaw", "autoclaw-intl", "cline-free"] {
        if super::desktop_credentials::refresh::helper(provider).is_some_and(|helper| spec.helpers.iter().any(|id| id == helper))
            && (manifest.providers[0].id.as_str() != provider || !requires("desktop.credentials.v1")) {
            return Err("本机续期辅助只能由对应提供商通过固定本机凭据入口使用".into());
        }
    }
    if spec.helpers.iter().any(|id| id == super::qoder_umid::HELPER)
        && manifest.providers[0].id.as_str() != "qoder-intl" {
        return Err("Qoder设备验证只能由国际版活动入口使用".into());
    }
    for provider in ["qwenwork", "qwenwork-intl", "qoder", "qoder-intl"] {
        if super::client_device::helper(provider).is_some_and(|helper| spec.helpers.iter().any(|id| id == helper))
            && manifest.providers[0].id.as_str() != provider {
            return Err("本机设备编号只能由对应提供商读取".into());
        }
    }
    if spec.helpers.iter().any(|id| id == super::quwork_device::HELPER)
        && manifest.providers[0].id.as_str() != "quwork" {
        return Err("QuWork设备资料只能由对应提供商读取".into());
    }
    if requires("credential.kiro-external-refresh.v1") && manifest.providers[0].id.as_str() != "kiro" {
        return Err("Kiro外部授权续期只能由对应插件使用".into());
    }
    if requires("antigravity.acp.v1") && manifest.providers[0].id.as_str() != "antigravity" {
        return Err("Antigravity 官方 ACP 通道能力不能跨提供商使用".into());
    }
    if requires("resources.cookie-file.v1") && manifest.providers[0].id.as_str() != "kuku" {
        return Err("Cookie数据库文件解析只能由库库插件使用".into());
    }
    if requires("login.desktop.chatglm.v1") && manifest.providers[0].id.as_str() != "chatglm" {
        return Err("本机 ChatGLM 凭据导入能力不能跨提供商使用".into());
    }
    if requires("http.doubao-turn.v1") && manifest.providers[0].id.as_str() != "doubaowork" {
        return Err("豆包工作固定对话能力不能跨提供商使用".into());
    }
    if requires("http.catpaw-turn.v1") && manifest.providers[0].id.as_str() != "catpaw" {
        return Err("CatPaw固定轮次能力不能跨提供商使用".into());
    }
    if requires("claim.doubao-tasks.v1") && manifest.providers[0].id.as_str() != "doubaowork" {
        return Err("豆包任务领奖能力不能跨提供商使用".into());
    }
    if requires("http.managed-task.v1") && (spec.managed_task.as_ref().is_none_or(|declaration| declaration.validate_provider(manifest.providers[0].id.as_str()).is_err())
        || !matches!(manifest.providers[0].id.as_str(), "monkeycode" | "monkeycode-intl")) {
        return Err("固定任务能力必须声明对应地区的 MonkeyCode 任务配置".into());
    }
    if let Some(declaration) = &spec.managed_task {
        declaration.validate_provider(manifest.providers[0].id.as_str())?;
    }
    if requires("desktop.launch.v1") != spec.desktop_launch.is_some() {
        return Err("本机启动必须同时声明能力与客户端范围".into());
    }
    if let Some(declaration) = &spec.desktop_launch { declaration.validate()?; }
    if requires(super::desktop_credentials::declarative::CAPABILITY) != spec.desktop_credentials.is_some() {
        return Err("声明式本机凭据必须同时声明能力与 desktop_credentials 配置".into());
    }
    if let Some(declaration) = &spec.desktop_credentials { declaration.validate()?; }
    if requires("login.managed.v1") != spec.managed_login.is_some() {
        return Err("托管登录必须同时声明能力和受控登录方式".into());
    }
    if let Some(declaration) = &spec.managed_login {
        declaration.validate(manifest.providers[0].id.as_str())?;
        if (!declaration.loopback_profiles.is_empty() || !declaration.custom_loopback_profiles.is_empty())
            && !requires("login.loopback.v1")
        {
            return Err("托管回调配置缺少 loopback 能力".into());
        }
    }
    if requires(super::account_origin::CAPABILITY) != spec.account_origin.is_some() {
        return Err("账号来源权限必须同时声明能力与受控来源规则".into());
    }
    if let Some(declaration) = &mut spec.account_origin {
        declaration.validate()?;
        *declaration = declaration.normalized();
    }
    if requires("http.managed-task.v1") && spec.managed_task.as_ref().is_some_and(|declaration| !declaration.has_profile()) {
        return Err("Wasm 受控任务能力必须声明一个对应地区的固定 profile".into());
    }
    if !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&spec.memory_mib) || !(1..=4096).contains(&spec.concurrency)
        || spec.concurrency_hard_limit.is_some_and(|limit| !(1..=4096).contains(&limit)) {
        return Err(format!("Wasm 资源声明超出允许范围（内存 {MIN_MEMORY_MIB}–{MAX_MEMORY_MIB} MiB，并发 1–4096）"));
    }
    if spec.helpers.len() > 8 || spec.helpers.iter().any(|helper| helper.is_empty() || helper.len() > 80
        || !helper.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
        || !spec.helpers.is_empty() && !spec.requires.iter().any(|capability| capability == "native.helpers.v1") {
        return Err("Wasm 原生辅助能力声明无效".into());
    }
    let origin_limit = if manifest.providers[0].id.as_str() == "kiro" { super::aws_oidc::ORIGINS.len() + 8 } else { 32 };
    if spec.origins.len() > origin_limit { return Err("Wasm 网络地址声明过多".into()); }
    for origin in &spec.origins {
        super::origin_policy::validate_origin_entry(origin)?;
        if spec.account_origin.as_ref().is_some_and(|declaration| super::origin_policy::overlaps_account_origin(origin, declaration)) {
            return Err("账号委托域名不能同时声明为静态网络来源，请使用受控账号来源入口".into());
        }
    }
    if requires(super::webview_capture::CAPABILITY) != spec.webview_capture.is_some() {
        return Err("网页抓登录必须同时声明能力与 webview_capture 规则".into());
    }
    if let Some(declaration) = &spec.webview_capture {
        declaration.validate(&spec.origins)?;
    }
    let sanitize_ruleset = if spec.sanitize_rules.is_empty() {
        None
    } else {
        let compiled = crate::server::core::sanitize::RuleSet::compile_plugin_rules(
            spec.sanitize_rules.clone(),
        )
        .map_err(|error| format!("Wasm 关键词替换规则声明无效：{error}"))?;
        spec.sanitize_rules = compiled.entries().to_vec();
        Some(std::sync::Arc::new(compiled))
    };
    let entry = manifest.entry.get(TARGET).ok_or("Wasm 入口不存在")?;
    if !entry.ends_with(".wasm") { return Err("Wasm 入口必须是 .wasm 文件".into()); }
    checked_entry(dir, entry)?;
    Ok(Options {
        provider: manifest.providers[0].id.0.clone(),
        manifest: spec,
        sanitize_ruleset,
        source_digest: Sha256::digest(text).into(),
    })
}

pub fn checked_entry(dir: &Path, entry: &str) -> Result<PathBuf, String> {
    let root = dir.canonicalize().map_err(|_| "插件目录不可读")?;
    let path = dir.join(entry).canonicalize().map_err(|_| "插件入口不存在")?;
    if !path.starts_with(root) || !path.is_file() { return Err("插件入口必须是包内的普通文件".into()); }
    Ok(path)
}

impl Options {
    #[cfg(test)]
    pub(super) fn for_test(provider: &str, manifest: Manifest) -> Self {
        Self {
            provider: provider.to_string(),
            manifest,
            sanitize_ruleset: None,
            source_digest: [0u8; 32],
        }
    }

    pub(crate) fn source_digest(&self) -> &[u8; 32] { &self.source_digest }

    /// 宿主兜底抬高单次运行内存上限，避免旧包因签名锁定无法修改而卡在 64 MiB。
    /// 再按入站体积放大：普通调用保底 128 MiB、对话调用保底 256 MiB，最大消息（128 MiB）给到 1 GiB；
    /// 包自身声明得更高时仍以声明为准。上限只是封顶，实例仍按实际需要增长，小请求不会多占内存。
    pub(super) fn effective_memory_mib(&self, is_conversation: bool, input_bytes: usize) -> usize {
        let floor = if is_conversation { CONVERSATION_MEMORY_MIB } else { DEFAULT_MEMORY_MIB };
        let scaled = input_bytes.saturating_mul(MEMORY_PER_INPUT_BYTE).div_ceil(1024 * 1024);
        self.manifest.memory_mib.max(floor).max(scaled).min(PEAK_MEMORY_MIB)
    }

    pub fn allows(&self, capability: &str) -> bool {
        self.manifest.requires.iter().any(|item| item == capability)
    }

    pub fn check_url(&self, value: &str, websocket: bool) -> Result<(), proto::WireError> {
        self.check_url_match(value, websocket).map(|_| ())
    }

    pub fn check_url_match(&self, value: &str, websocket: bool) -> Result<super::origin_policy::OriginMatch, proto::WireError> {
        super::origin_policy::check_url(&self.manifest.origins, value, websocket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pack(min_app_version: Option<&str>) -> proto::PackManifest {
        proto::PackManifest {
            id: "demo-pack".into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            protocol: proto::PROTOCOL_VERSION,
            providers: vec![proto::PackProvider {
                id: proto::ProviderId::new("demo"),
                label: "Demo".into(),
                order: 1,
                default_enabled: true,
            }],
            entry: std::collections::BTreeMap::from([(TARGET.to_string(), "plugin.wasm".to_string())]),
            icons: None,
            homepage: None,
            min_app_version: min_app_version.map(str::to_string),
            ui: Vec::new(),
            signature: None,
        }
    }

    fn temp_dir_with_wasm() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("write wasm");
        dir
    }

    #[test]
    fn prioritizes_unknown_requires_over_unknown_top_level_field() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(None);
        let text = br#"{
            "abi": 1,
            "requires": ["http.v1", "future.awesome.v1"],
            "origins": ["https://example.com"],
            "future_config": { "enabled": true }
        }"#;
        let err = read_bytes_for_version(dir.path(), &pack, text, "3.7.6").unwrap_err();
        assert!(err.contains("future.awesome.v1"), "err={err}");
        assert!(err.contains("请先升级主程序"), "err={err}");
        assert!(error_requires_app_upgrade(&err));
        assert!(!err.contains("格式无效"), "err={err}");
    }

    #[test]
    fn reports_unknown_top_level_field_when_requires_all_supported() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(None);
        let text = br#"{
            "abi": 1,
            "requires": ["http.v1"],
            "origins": ["https://example.com"],
            "future_feature_x": true
        }"#;
        let err = read_bytes_for_version(dir.path(), &pack, text, "3.7.6").unwrap_err();
        assert!(err.contains("future_feature_x"), "err={err}");
        assert!(err.contains("不支持的配置项"), "err={err}");
        assert!(err.contains("请先升级主程序"), "err={err}");
        assert!(error_requires_app_upgrade(&err));
    }

    #[test]
    fn reports_unknown_nested_variant_or_field_as_upgrade_required() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(None);
        let text = br#"{
            "abi": 1,
            "requires": ["accounts.cas.v1", "desktop.launch.v1"],
            "origins": [],
            "desktop_launch": {
                "version": 1,
                "clients": [{
                    "id": "c1",
                    "label": "C1",
                    "platform": "windows",
                    "executables": ["demo.exe"],
                    "locations": [{ "root": "future_root", "path": "demo" }],
                    "identity": { "kind": "elf_executable" },
                    "resources": []
                }]
            }
        }"#;
        let err = read_bytes_for_version(dir.path(), &pack, text, "3.7.6").unwrap_err();
        assert!(err.contains("尚不支持的新配置项") || err.contains("请先升级主程序"), "err={err}");
        assert!(error_requires_app_upgrade(&err));
    }

    #[test]
    fn distinguishes_higher_and_lower_abi() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(None);
        let higher = br#"{"abi": 2, "requires": ["http.v1"], "origins": []}"#;
        let err_hi = read_bytes_for_version(dir.path(), &pack, higher, "3.7.6").unwrap_err();
        assert!(err_hi.contains("请先升级主程序"), "err={err_hi}");
        assert!(error_requires_app_upgrade(&err_hi));

        let lower = br#"{"abi": 0, "requires": ["http.v1"], "origins": []}"#;
        let err_lo = read_bytes_for_version(dir.path(), &pack, lower, "3.7.6").unwrap_err();
        assert!(err_lo.contains("请更新插件到最新版本"), "err={err_lo}");
        assert!(!error_requires_app_upgrade(&err_lo));
    }

    #[test]
    fn reports_retired_capability_as_plugin_update() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(None);
        let text = br#"{"abi": 1, "requires": ["http.v1", "credential.codearts-refresh.v1"], "origins": []}"#;
        let err = read_bytes_for_version(dir.path(), &pack, text, "3.7.6").unwrap_err();
        assert!(err.contains("credential.codearts-refresh.v1"), "err={err}");
        assert!(err.contains("已下线"), "err={err}");
        assert!(!error_requires_app_upgrade(&err));
    }

    #[test]
    fn enforces_min_app_version() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(Some("3.8.0"));
        let text = br#"{"abi": 1, "requires": ["http.v1"], "origins": []}"#;
        let err = read_bytes_for_version(dir.path(), &pack, text, "3.7.6").unwrap_err();
        assert!(err.contains("3.7.6") && err.contains("3.8.0"), "err={err}");
        assert!(err.contains("请先升级主程序"), "err={err}");
        assert!(error_requires_app_upgrade(&err));

        let ok = read_bytes_for_version(dir.path(), &pack, text, "3.8.0");
        assert!(ok.is_ok(), "unexpected err: {:?}", ok.err());
    }

    #[test]
    fn rejects_duplicate_keys_and_invalid_syntax_as_invalid_format() {
        let dir = temp_dir_with_wasm();
        let pack = test_pack(None);
        let dup = br#"{"abi": 1, "abi": 1, "requires": ["http.v1"], "origins": []}"#;
        let err_dup = read_bytes_for_version(dir.path(), &pack, dup, "3.7.6").unwrap_err();
        assert_eq!(err_dup, "Wasm 权限清单格式无效");

        let bad_syntax = br#"{"abi": 1, "requires": ["http.v1",]"#;
        let err_syn = read_bytes_for_version(dir.path(), &pack, bad_syntax, "3.7.6").unwrap_err();
        assert_eq!(err_syn, "Wasm 权限清单格式无效");
    }

    #[test]
    fn check_host_compatibility_handles_many_caps_without_early_length_rejection() {
        let mut caps: Vec<String> = CAPABILITIES.iter().map(|s| s.to_string()).collect();
        caps.push("brand.new.cap.v1".to_string());
        let compat = check_host_compatibility_for_version("3.7.6", Some(1), Some(1), &caps, None);
        assert!(!compat.compatible);
        assert!(compat.upgrade_app_required);
        assert_eq!(compat.missing_capabilities, vec!["brand.new.cap.v1".to_string()]);
    }
}
