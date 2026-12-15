//! 外部网页深链接（`agent2api://`）解析、安全校验与队列投递。
//!
//! ── 工作链路 ──────────────────────────────────────────────────
//! 1. **安装注册**：`tauri.conf.json` 的 `plugins.deep-link.desktop.schemes`
//!    驱动 Windows（NSIS）、macOS（Info.plist）与 Linux（.desktop）在打包时
//!    注册 `agent2api://` 协议；Linux AppImage 等未走包管理器安装的形态在
//!    release 启动时按需向当前用户目录补登记一次。
//! 2. **冷启动 / 热启动接收**：
//!    - 冷启动：`app.deep_link().get_current()` 读取初始 URL（Windows/Linux
//!      走命令行参数，macOS 走系统 OpenURL 事件）；
//!    - 热启动：macOS 由 `app.deep_link().on_open_url(...)` 接收系统 Apple Event；
//!      Windows / Linux 由 `tauri-plugin-single-instance` 回调把第二实例传入的
//!      命令行参数转交至本模块的去重队列。
//! 3. **安全与隐私**：
//!    - 原始链接可能包含明文 API Key：**绝不**把原始 URL 或 `apiKey` 打印进
//!      日志，只记录脱敏后的资源类型与目标主机名；
//!    - 所有请求入队暂存，绝不静默写库 —— 统一唤起主窗口并由前端弹出确认窗，
//!      让用户核对后再保存；
//!    - 限制单条 URL 长度、队列深度与短时间重复触发，防止外部网页恶意弹窗轰炸。

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use url::Url;

use crate::server::core::custom_providers;
use crate::server::logging;
use crate::state::AppState;

/// 本应用注册的专属 URL Scheme（全小写）。
pub const SCHEME: &str = "agent2api";

/// 前端事件名：有新的待确认导入请求到达（前端收到后通过命令统一领取）。
const EVENT_DEEP_LINK_IMPORT: &str = "deep-link:import";

/// 单条深链接最大允许字节数（16 KiB，防止恶意超长链接撑爆内存或 UI）。
const MAX_URL_BYTES: usize = 16 * 1024;

/// 待处理队列容量上限（防止外部网页循环触发导致无限弹窗轰炸）。
const MAX_QUEUE_LEN: usize = 16;

/// 短时间重复 URL 去重窗口（同时防范系统事件与参数重复触发）。
const DEDUP_WINDOW: Duration = Duration::from_secs(3);

/// 去重缓存最多保留条数。
const MAX_RECENT_HASHES: usize = 32;

const MAX_NAME_CHARS: usize = 64;
const MAX_ACCOUNT_NAME_CHARS: usize = 100;
const MAX_PRESET_KEY_CHARS: usize = 64;
const MAX_HOMEPAGE_CHARS: usize = 512;
const MAX_API_KEY_CHARS: usize = 4096;
const MAX_BASE_URL_CHARS: usize = 2048;
const MAX_MODEL_ID_CHARS: usize = 128;
const MAX_MODELS_COUNT: usize = 200;

/// 传给前端确认弹窗的结构化导入条目。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeepLinkImportItem {
    pub id: u64,
    pub received_at: i64,
    pub version: String,
    pub resource: String,
    #[serde(flatten)]
    pub payload: DeepLinkPayload,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeepLinkPayload {
    Provider {
        name: String,
        #[serde(rename = "accountName")]
        account_name: Option<String>,
        #[serde(rename = "presetKey")]
        preset_key: Option<String>,
        homepage: Option<String>,
        #[serde(rename = "apiKey")]
        api_key: String,
        #[serde(rename = "noAuth")]
        no_auth: bool,
        models: Vec<String>,
        endpoints: Vec<DeepLinkProviderEndpoint>,
    },
    UnsupportedResource {
        message: String,
    },
    Invalid {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeepLinkProviderEndpoint {
    pub protocol: String,
    pub protocol_explicit: bool,
    pub base_url: String,
    pub suggested_name: String,
}

/// 挂在 `AppState` 上的深链接待处理队列。
#[derive(Default)]
pub struct DeepLinkQueue {
    next_id: AtomicU64,
    inner: Mutex<QueueInner>,
}

#[derive(Default)]
struct QueueInner {
    items: VecDeque<DeepLinkImportItem>,
    recent: VecDeque<([u8; 32], Instant)>,
}

impl DeepLinkQueue {
    /// 解析并入队一条外部 URL。
    ///
    /// 返回 `true` 表示该 URL 属于本应用协议且成功入队（需要唤起主窗口并通知前端）；
    /// 返回 `false` 表示不是本应用协议、短时间内重复到达或队列已满。
    pub fn push_raw_url(&self, raw_url: &str) -> bool {
        let trimmed = raw_url.trim();
        if !is_agent2api_url(trimmed) {
            return false;
        }
        let digest = sha256_bytes(trimmed.as_bytes());
        let now = Instant::now();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            while let Some((_, ts)) = guard.recent.front() {
                if now.saturating_duration_since(*ts) > DEDUP_WINDOW {
                    guard.recent.pop_front();
                } else {
                    break;
                }
            }
            if guard.recent.iter().any(|(hash, _)| hash == &digest) {
                return false;
            }
            if guard.items.len() >= MAX_QUEUE_LEN {
                logging::log_with_level(
                    "[DeepLink]",
                    "⚠️ 待确认的网页导入请求过多，已忽略新增请求，请先处理当前弹窗",
                    "warn",
                );
                return false;
            }
            if guard.recent.len() >= MAX_RECENT_HASHES {
                guard.recent.pop_front();
            }
            guard.recent.push_back((digest, now));
        }

        let id = self.next_id.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        let received_at = logging::now_ms();
        let item = parse_deep_link(trimmed, id, received_at);
        log_parsed_item(&item);

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.items.len() >= MAX_QUEUE_LEN {
            return false;
        }
        guard.items.push_back(item);
        true
    }

    /// 一次性取走全部待确认的导入请求（按到达顺序）。
    pub fn take_all(&self) -> Vec<DeepLinkImportItem> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.items.drain(..).collect()
    }

    /// 当前队列中是否已有待处理的导入请求（冷启动判断是否需要强制显窗用）。
    pub fn has_pending(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        !guard.items.is_empty()
    }
}

/// 统一处理来自冷启动或运行期事件的一批 URL。
///
/// `wake_window` 为 `true` 时（运行期热启动），会立刻唤起主窗口并通知前端拉取；
/// 冷启动期间在窗口创建之前调用时传 `false`，窗口就绪后会通过 `take_deep_link_imports` 领取。
pub fn ingest_urls<S: AsRef<str>>(app: &AppHandle, urls: &[S], wake_window: bool) -> bool {
    let state = app.state::<AppState>();
    if crate::exit::early_failure(&state) {
        return false;
    }
    let mut accepted = false;
    for raw in urls {
        if state.deep_links.push_raw_url(raw.as_ref()) {
            accepted = true;
        }
    }
    if accepted && wake_window {
        crate::tray::show_main_window(app);
        let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, EVENT_DEEP_LINK_IMPORT, ());
    }
    accepted
}

/// 仅供主窗口调用的 Tauri 命令：一次性领取待确认的网页导入请求。
#[tauri::command]
pub fn take_deep_link_imports(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Vec<DeepLinkImportItem> {
    if window.label() != crate::MAIN_WINDOW_LABEL {
        return Vec::new();
    }
    app.state::<AppState>().deep_links.take_all()
}

/// 粗判字符串是否以 `agent2api:` 开头（大小写不敏感）。
pub fn is_agent2api_url(raw: &str) -> bool {
    raw.len() > SCHEME.len()
        && raw[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
        && raw.as_bytes().get(SCHEME.len()) == Some(&b':')
}

/// 供冷启动兜底扫描命令行参数中的 `agent2api://` 链接。
pub fn collect_cli_deep_links() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter(|arg| is_agent2api_url(arg.trim()))
        .collect()
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// 脱敏日志：只记录资源类型、端点数量与主机名，绝不输出完整 URL 或 API Key。
fn log_parsed_item(item: &DeepLinkImportItem) {
    match &item.payload {
        DeepLinkPayload::Provider {
            endpoints,
            preset_key,
            models,
            ..
        } => {
            let hosts: Vec<String> = endpoints
                .iter()
                .filter_map(|ep| {
                    Url::parse(&ep.base_url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_string))
                })
                .collect();
            let host_summary = if hosts.is_empty() {
                preset_key.as_deref().unwrap_or("unknown").to_string()
            } else {
                hosts.join(", ")
            };
            logging::log_with_level(
                "[DeepLink]",
                &format!(
                    "🔗 收到网页导入请求（resource=provider, 端点 {} 个, 目标={}, 预设模型 {} 个）",
                    endpoints.len(),
                    host_summary,
                    models.len()
                ),
                "info",
            );
        }
        DeepLinkPayload::UnsupportedResource { message } => {
            logging::log_with_level(
                "[DeepLink]",
                &format!("⚠️ 收到暂不支持的网页导入类型（resource={}）：{message}", item.resource),
                "warn",
            );
        }
        DeepLinkPayload::Invalid { message } => {
            logging::log_with_level(
                "[DeepLink]",
                &format!("⚠️ 收到无效的网页导入链接：{message}"),
                "warn",
            );
        }
    }
}

/// 解析单条 `agent2api://` 链接为结构化的前端确认载体（纯函数，无副作用）。
pub fn parse_deep_link(raw_url: &str, id: u64, received_at: i64) -> DeepLinkImportItem {
    let trimmed = raw_url.trim();
    if trimmed.len() > MAX_URL_BYTES {
        return invalid_item(id, received_at, "导入链接过长，出于安全考虑已拒绝处理");
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return invalid_item(id, received_at, "导入链接格式无效，无法解析");
    };
    if !parsed.scheme().eq_ignore_ascii_case(SCHEME) {
        return invalid_item(id, received_at, "仅支持 agent2api:// 协议链接");
    }

    let (version, action) = match extract_version_and_action(&parsed) {
        Ok(pair) => pair,
        Err(message) => return unsupported_item(id, received_at, "unknown", "unknown", message),
    };
    if !version.eq_ignore_ascii_case("v1") {
        return unsupported_item(
            id,
            received_at,
            &version,
            "unknown",
            format!("当前版本暂不支持 {version} 导入协议，请先升级 Agent2API"),
        );
    }
    if !action.eq_ignore_ascii_case("import") {
        return unsupported_item(
            id,
            received_at,
            "v1",
            &action,
            format!("不支持的链接动作「{action}」"),
        );
    }

    let params = collect_params(&parsed);
    let resource_raw = first_param(&params, &["resource", "type"])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "provider".to_string());

    if resource_raw != "provider" {
        let label = match resource_raw.as_str() {
            "mcp" => "MCP 工具服务",
            "skill" => "Skill 技能",
            "plugin" => "插件",
            "prompt" => "提示词规则",
            other => other,
        };
        return unsupported_item(
            id,
            received_at,
            "v1",
            &resource_raw,
            format!("当前版本暂不支持通过链接直接导入「{label}」，后续版本将逐步开放"),
        );
    }

    parse_provider_payload(&params, id, received_at)
}

fn extract_version_and_action(url: &Url) -> Result<(String, String), String> {
    let mut segments: Vec<String> = Vec::new();
    if let Some(host) = url.host_str() {
        let host = host.trim();
        if !host.is_empty() {
            segments.push(host.to_string());
        }
    }
    if let Some(path_segments) = url.path_segments() {
        for seg in path_segments {
            let seg = seg.trim();
            if !seg.is_empty() {
                segments.push(seg.to_string());
            }
        }
    }
    match segments.as_slice() {
        [action] if action.eq_ignore_ascii_case("import") => {
            Ok(("v1".to_string(), "import".to_string()))
        }
        [version, action] => Ok((version.clone(), action.clone())),
        [first, ..] if first.eq_ignore_ascii_case("import") => {
            Ok(("v1".to_string(), "import".to_string()))
        }
        [] => Err("导入链接缺少操作路径，应为 agent2api://v1/import?...".to_string()),
        [other] => Err(format!("不支持的链接动作「{other}」")),
        [version, action, ..] => Ok((version.clone(), action.clone())),
    }
}

/// 合并 `?query` 与 `#fragment` 中的表单参数（`query` 优先，`fragment` 补齐缺失项）。
fn collect_params(url: &Url) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(query) = url.query() {
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            let key = k.trim().to_ascii_lowercase();
            if !key.is_empty() {
                pairs.push((key, v.into_owned()));
            }
        }
    }
    if let Some(fragment) = url.fragment() {
        let frag = fragment.trim_start_matches('?');
        if frag.contains('=') {
            for (k, v) in url::form_urlencoded::parse(frag.as_bytes()) {
                let key = k.trim().to_ascii_lowercase();
                if !key.is_empty() && !pairs.iter().any(|(existing, val)| existing == &key && !val.trim().is_empty()) {
                    pairs.push((key, v.into_owned()));
                }
            }
        }
    }
    pairs
}

fn first_param<'a>(params: &'a [(String, String)], keys: &[&str]) -> Option<&'a str> {
    for want in keys {
        for (k, v) in params {
            if k.eq_ignore_ascii_case(want) {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed);
                }
            }
        }
    }
    None
}

fn parse_provider_payload(
    params: &[(String, String)],
    id: u64,
    received_at: i64,
) -> DeepLinkImportItem {
    let raw_name = first_param(params, &["name", "providername", "provider_name"])
        .map(|s| sanitize_text(s, MAX_NAME_CHARS))
        .unwrap_or_default();

    let account_name = first_param(
        params,
        &[
            "accountname",
            "account_name",
            "remark",
            "label",
            "keyname",
            "key_name",
        ],
    )
    .map(|s| sanitize_text(s, MAX_ACCOUNT_NAME_CHARS))
    .filter(|s| !s.is_empty());

    let preset_key = first_param(params, &["preset", "presetkey", "preset_key"])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= MAX_PRESET_KEY_CHARS
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        });

    let homepage = first_param(params, &["homepage", "site", "website"])
        .and_then(|raw| validate_http_url(raw, MAX_HOMEPAGE_CHARS).ok());

    let no_auth = first_param(params, &["noauth", "no_auth"])
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);

    let raw_api_key = if no_auth {
        String::new()
    } else {
        first_param(params, &["apikey", "api_key", "key", "token"])
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    if raw_api_key.chars().count() > MAX_API_KEY_CHARS {
        return invalid_item(id, received_at, "导入链接中的 API Key 超过长度上限");
    }
    if has_disallowed_control_chars(&raw_api_key) {
        return invalid_item(id, received_at, "导入链接中的 API Key 包含非法控制字符");
    }

    let models = parse_models(params);

    // 1. 收集显式多协议端点（如 chat=...&anthropic=...&responses=...&gemini=...）
    const MULTI_ENDPOINT_KEYS: &[(&[&str], &str)] = &[
        (&["chat", "openai", "openai_chat"], custom_providers::PROTOCOL_CHAT_COMPLETIONS),
        (&["responses", "openai_responses"], custom_providers::PROTOCOL_RESPONSES),
        (&["anthropic", "claude"], custom_providers::PROTOCOL_ANTHROPIC),
        (&["gemini"], custom_providers::PROTOCOL_GEMINI),
        (&["images"], custom_providers::PROTOCOL_IMAGES),
        (&["embeddings"], custom_providers::PROTOCOL_EMBEDDINGS),
        (&["rerank"], custom_providers::PROTOCOL_RERANK),
        (&["decisions"], custom_providers::PROTOCOL_DECISIONS),
        (&["systemone"], custom_providers::PROTOCOL_SYSTEMONE),
    ];

    let mut raw_endpoints: Vec<(String, bool, String)> = Vec::new();
    let mut seen_endpoints: HashSet<(String, String)> = HashSet::new();

    for (keys, protocol) in MULTI_ENDPOINT_KEYS {
        if let Some(raw_ep) = first_param(params, keys) {
            let candidate = first_comma_segment(raw_ep);
            match normalize_endpoint_url(candidate, protocol) {
                Ok(base_url) => {
                    let dedup_key = (protocol.to_string(), base_url.to_ascii_lowercase());
                    if seen_endpoints.insert(dedup_key) {
                        raw_endpoints.push((protocol.to_string(), true, base_url));
                    }
                }
                Err(message) => return invalid_item(id, received_at, message),
            }
        }
    }

    // 2. 收集单端点参数（baseUrl / endpoint / url + protocol / apiFormat）
    if let Some(raw_ep) = first_param(params, &["baseurl", "base_url", "endpoint", "url"]) {
        let candidate = first_comma_segment(raw_ep);
        let explicit_proto_raw = first_param(params, &["protocol", "apiformat", "api_format", "format"]);
        let (protocol, protocol_explicit) = match explicit_proto_raw {
            Some(raw_proto) => match map_protocol_alias(raw_proto) {
                Some(mapped) => (mapped.to_string(), true),
                None => {
                    return invalid_item(
                        id,
                        received_at,
                        format!("不支持的接口协议「{}」", sanitize_text(raw_proto, 32)),
                    );
                }
            },
            None => (infer_protocol_from_url(candidate).to_string(), false),
        };
        match normalize_endpoint_url(candidate, &protocol) {
            Ok(base_url) => {
                let dedup_key = (protocol.clone(), base_url.to_ascii_lowercase());
                if seen_endpoints.insert(dedup_key) {
                    raw_endpoints.push((protocol, protocol_explicit, base_url));
                }
            }
            Err(message) => return invalid_item(id, received_at, message),
        }
    }

    if raw_endpoints.is_empty() && preset_key.is_none() {
        return invalid_item(
            id,
            received_at,
            "导入链接缺少有效的接口地址（需提供 baseUrl / endpoint 或协议端点参数）",
        );
    }

    let base_name = if !raw_name.is_empty() {
        raw_name
    } else {
        raw_endpoints
            .first()
            .and_then(|(_, _, base)| default_name_from_url(base))
            .or_else(|| preset_key.clone())
            .unwrap_or_else(|| "导入提供商".to_string())
    };

    let multi = raw_endpoints.len() > 1;
    let endpoints: Vec<DeepLinkProviderEndpoint> = raw_endpoints
        .into_iter()
        .map(|(protocol, protocol_explicit, base_url)| {
            let suggested_name = if multi {
                let suffix = protocol_short_label(&protocol);
                sanitize_text(&format!("{base_name} ({suffix})"), MAX_NAME_CHARS)
            } else {
                base_name.clone()
            };
            DeepLinkProviderEndpoint {
                protocol,
                protocol_explicit,
                base_url,
                suggested_name,
            }
        })
        .collect();

    DeepLinkImportItem {
        id,
        received_at,
        version: "v1".to_string(),
        resource: "provider".to_string(),
        payload: DeepLinkPayload::Provider {
            name: base_name,
            account_name,
            preset_key,
            homepage,
            api_key: raw_api_key,
            no_auth,
            models,
            endpoints,
        },
    }
}

fn invalid_item(id: u64, received_at: i64, message: impl Into<String>) -> DeepLinkImportItem {
    DeepLinkImportItem {
        id,
        received_at,
        version: "v1".to_string(),
        resource: "unknown".to_string(),
        payload: DeepLinkPayload::Invalid {
            message: message.into(),
        },
    }
}

fn unsupported_item(
    id: u64,
    received_at: i64,
    version: &str,
    resource: &str,
    message: impl Into<String>,
) -> DeepLinkImportItem {
    DeepLinkImportItem {
        id,
        received_at,
        version: sanitize_text(version, 16),
        resource: sanitize_text(resource, 32),
        payload: DeepLinkPayload::UnsupportedResource {
            message: message.into(),
        },
    }
}

fn parse_models(params: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (k, v) in params {
        if !matches!(k.as_str(), "models" | "model") {
            continue;
        }
        for piece in v.split([',', '\n', '\r']) {
            let cleaned = piece.trim();
            if cleaned.is_empty()
                || cleaned.chars().count() > MAX_MODEL_ID_CHARS
                || has_disallowed_control_chars(cleaned)
            {
                continue;
            }
            if seen.insert(cleaned.to_string()) {
                out.push(cleaned.to_string());
                if out.len() >= MAX_MODELS_COUNT {
                    return out;
                }
            }
        }
    }
    out
}

fn first_comma_segment(raw: &str) -> &str {
    raw.split(',')
        .map(str::trim)
        .find(|part| !part.is_empty())
        .unwrap_or("")
}

fn map_protocol_alias(raw: &str) -> Option<&'static str> {
    let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        "chat_completions" | "openai" | "openai_chat" | "chat" | "completions" => {
            Some(custom_providers::PROTOCOL_CHAT_COMPLETIONS)
        }
        "responses" | "openai_responses" | "codex" => Some(custom_providers::PROTOCOL_RESPONSES),
        "anthropic" | "claude" | "anthropic_messages" | "messages" => {
            Some(custom_providers::PROTOCOL_ANTHROPIC)
        }
        "gemini" | "gemini_native" | "google" | "google_gemini" => {
            Some(custom_providers::PROTOCOL_GEMINI)
        }
        "images" | "image" => Some(custom_providers::PROTOCOL_IMAGES),
        "embeddings" | "embedding" => Some(custom_providers::PROTOCOL_EMBEDDINGS),
        "rerank" => Some(custom_providers::PROTOCOL_RERANK),
        "decisions" => Some(custom_providers::PROTOCOL_DECISIONS),
        "systemone" => Some(custom_providers::PROTOCOL_SYSTEMONE),
        _ => None,
    }
}

fn infer_protocol_from_url(raw_url: &str) -> &'static str {
    let lower = raw_url.trim().trim_end_matches('/').to_ascii_lowercase();
    if lower.ends_with("/v1/messages")
        || lower.ends_with("/messages")
        || lower.ends_with("/anthropic")
        || lower.contains("api.anthropic.com")
    {
        return custom_providers::PROTOCOL_ANTHROPIC;
    }
    if lower.contains("generativelanguage.googleapis.com")
        || lower.ends_with("/v1beta")
        || lower.contains("/v1beta/models")
    {
        return custom_providers::PROTOCOL_GEMINI;
    }
    if lower.ends_with("/responses") {
        return custom_providers::PROTOCOL_RESPONSES;
    }
    custom_providers::PROTOCOL_CHAT_COMPLETIONS
}

fn protocol_short_label(protocol: &str) -> &'static str {
    match protocol {
        custom_providers::PROTOCOL_CHAT_COMPLETIONS => "OpenAI",
        custom_providers::PROTOCOL_RESPONSES => "Responses",
        custom_providers::PROTOCOL_ANTHROPIC => "Anthropic",
        custom_providers::PROTOCOL_GEMINI => "Gemini",
        custom_providers::PROTOCOL_IMAGES => "Images",
        custom_providers::PROTOCOL_EMBEDDINGS => "Embeddings",
        custom_providers::PROTOCOL_RERANK => "Rerank",
        custom_providers::PROTOCOL_DECISIONS => "Decisions",
        custom_providers::PROTOCOL_SYSTEMONE => "System One",
        _ => "API",
    }
}

fn validate_http_url(raw: &str, max_chars: usize) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("接口地址不能为空".to_string());
    }
    if trimmed.chars().count() > max_chars {
        return Err("接口地址超过长度上限".to_string());
    }
    if has_disallowed_control_chars(trimmed) {
        return Err("接口地址包含非法控制字符".to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "接口地址格式无效，请以 http:// 或 https:// 开头".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("接口地址仅允许 http:// 或 https:// 协议".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("接口地址缺少有效主机名".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("出于安全考虑，接口地址不允许内嵌用户名或密码".to_string());
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// 校验并清理常见的尾路径误拼（如 `/chat/completions`、`/v1/messages`），
/// 保持与 Agent2API 自定义提供商 Base URL 约定一致。
fn normalize_endpoint_url(raw: &str, protocol: &str) -> Result<String, String> {
    let validated = validate_http_url(raw, MAX_BASE_URL_CHARS)?;
    let stripped = strip_known_trailing_endpoint(&validated, protocol);
    custom_providers::normalize_base_url(&stripped)
}

fn strip_known_trailing_endpoint(url: &str, protocol: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if protocol == custom_providers::PROTOCOL_ANTHROPIC {
        for suffix in ["/v1/messages", "/messages"] {
            if lower.ends_with(suffix) {
                return trimmed[..trimmed.len() - suffix.len()]
                    .trim_end_matches('/')
                    .to_string();
            }
        }
        return trimmed.to_string();
    }
    if protocol == custom_providers::PROTOCOL_GEMINI {
        for suffix in ["/v1beta/models", "/v1beta", "/v1alpha/models", "/v1alpha"] {
            if lower.ends_with(suffix) {
                return trimmed[..trimmed.len() - suffix.len()]
                    .trim_end_matches('/')
                    .to_string();
            }
        }
        return trimmed.to_string();
    }
    for suffix in [
        "/chat/completions",
        "/responses",
        "/images/generations",
        "/images/edits",
        "/embeddings",
        "/rerank",
        "/decisions",
        "/systemone",
    ] {
        if lower.ends_with(suffix) {
            return trimmed[..trimmed.len() - suffix.len()]
                .trim_end_matches('/')
                .to_string();
        }
    }
    trimmed.to_string()
}

fn default_name_from_url(base_url: &str) -> Option<String> {
    let parsed = Url::parse(base_url).ok()?;
    let host = parsed.host_str()?.trim();
    if host.is_empty() {
        return None;
    }
    let display = host.strip_prefix("api.").filter(|rest| rest.contains('.')).unwrap_or(host);
    Some(sanitize_text(display, MAX_NAME_CHARS))
}

fn has_disallowed_control_chars(text: &str) -> bool {
    text.chars().any(char::is_control)
}

fn sanitize_text(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_single_provider_link() {
        let url = "agent2api://v1/import?resource=provider&name=QunaAPI&accountName=Codex&protocol=openai_responses&baseUrl=https%3A%2F%2Fqunaapi.com%2Fv1&apiKey=sk-test-123&models=gpt-5.4,codex-mini&homepage=https%3A%2F%2Fqunaapi.com";
        let item = parse_deep_link(url, 1, 1000);
        assert_eq!(item.version, "v1");
        assert_eq!(item.resource, "provider");
        match item.payload {
            DeepLinkPayload::Provider {
                name,
                account_name,
                homepage,
                api_key,
                no_auth,
                models,
                endpoints,
                ..
            } => {
                assert_eq!(name, "QunaAPI");
                assert_eq!(account_name.as_deref(), Some("Codex"));
                assert_eq!(homepage.as_deref(), Some("https://qunaapi.com"));
                assert_eq!(api_key, "sk-test-123");
                assert!(!no_auth);
                assert_eq!(models, vec!["gpt-5.4", "codex-mini"]);
                assert_eq!(endpoints.len(), 1);
                assert_eq!(endpoints[0].protocol, "responses");
                assert!(endpoints[0].protocol_explicit);
                assert_eq!(endpoints[0].base_url, "https://qunaapi.com/v1");
                assert_eq!(endpoints[0].suggested_name, "QunaAPI");
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[test]
    fn parses_shorthand_multi_endpoint_and_fragment_params() {
        let url = "agent2api://import#name=Acme%20Relay&chat=https%3A%2F%2Fapi.acme.example%2Fv1%2Fchat%2Fcompletions&anthropic=https%3A%2F%2Fapi.acme.example%2Fv1%2Fmessages&key=sk-999";
        let item = parse_deep_link(url, 2, 2000);
        match item.payload {
            DeepLinkPayload::Provider {
                name,
                api_key,
                endpoints,
                ..
            } => {
                assert_eq!(name, "Acme Relay");
                assert_eq!(api_key, "sk-999");
                assert_eq!(endpoints.len(), 2);
                assert_eq!(endpoints[0].protocol, "chat_completions");
                assert_eq!(endpoints[0].base_url, "https://api.acme.example/v1");
                assert_eq!(endpoints[0].suggested_name, "Acme Relay (OpenAI)");
                assert_eq!(endpoints[1].protocol, "anthropic");
                assert_eq!(endpoints[1].base_url, "https://api.acme.example");
                assert_eq!(endpoints[1].suggested_name, "Acme Relay (Anthropic)");
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[test]
    fn rejects_unsafe_urls_and_embedded_credentials() {
        let bad_scheme = parse_deep_link("agent2api://v1/import?baseUrl=javascript:alert(1)", 3, 0);
        assert!(matches!(bad_scheme.payload, DeepLinkPayload::Invalid { .. }));

        let phishing = parse_deep_link(
            "agent2api://v1/import?baseUrl=https://trusted.com@evil.com/v1",
            4,
            0,
        );
        assert!(matches!(phishing.payload, DeepLinkPayload::Invalid { .. }));
    }

    #[test]
    fn handles_future_resource_types_gracefully() {
        let mcp = parse_deep_link("agent2api://v1/import?resource=mcp&name=Demo", 5, 0);
        assert_eq!(mcp.resource, "mcp");
        assert!(matches!(
            mcp.payload,
            DeepLinkPayload::UnsupportedResource { .. }
        ));
    }

    #[test]
    fn deduplicates_rapid_duplicate_urls() {
        let queue = DeepLinkQueue::default();
        let url = "agent2api://v1/import?name=Demo&baseUrl=https://api.demo.test/v1&apiKey=sk-1";
        assert!(queue.push_raw_url(url));
        assert!(!queue.push_raw_url(url));
        let taken = queue.take_all();
        assert_eq!(taken.len(), 1);
    }
}
