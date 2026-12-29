//! 本机采集插件与主程序之间的标准数据契约。
//!
//! 插件只负责把客户端本地记录翻译为 [`CollectorScanRecord`] 和预览 JSON，
//! 所有的去重、账号展示名归属、入库、日报聚合和定价均由主程序统一完成。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::server::logging;
use crate::server::request_stats::{
    ApiKeyIdentity, LocalDirectFileState, LocalDirectIngestItem, LocalDirectRef, NewRequestEntry,
    RequestSource,
};

/// 近期账号归属窗口（2 小时）：只有落在这个时间窗内的新请求才绑定探测到的当前登录邮箱，
/// 更早的历史记录回落到插件提供的目录来源标签，避免切号后误归属。
pub const RECENT_ACCOUNT_WINDOW_MS: i64 = 2 * 60 * 60 * 1000;
const FUTURE_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorScanRecord {
    pub source_key: String,
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub root_kind: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub account_name: String,
    /// 可选：插件从本地非密文状态探测到的邮箱，主程序会在近期 2 小时内自动映射为账号备注名。
    #[serde(default)]
    pub account_email_hint: Option<String>,
    pub model: String,
    #[serde(default)]
    pub client_model: String,
    #[serde(default)]
    pub reasoning: String,
    /// 可选：该本机客户端直连上游使用的原生协议（如 `gemini`、`anthropic`、`responses`、`chat_completions`）。
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub first_response_ms: Option<i64>,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_creation_tokens: i64,
    #[serde(default)]
    pub conversation_id: String,
    #[serde(default)]
    pub conversation_title: String,
    #[serde(default)]
    pub workspace_uri: String,
    #[serde(default)]
    pub db_path: String,
    #[serde(default)]
    pub transcript_path: String,
    #[serde(default)]
    pub step_index: i64,
    #[serde(default)]
    pub response_id: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorScanResult {
    #[serde(default)]
    pub items: Vec<CollectorScanRecord>,
    #[serde(default)]
    pub file_updates: Vec<CollectorFileUpdate>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorFileUpdate {
    pub file_path: String,
    pub mtime_ms: i64,
    pub size_bytes: i64,
    #[serde(default = "default_neg_one")]
    pub last_step_idx: i64,
}

fn default_neg_one() -> i64 {
    -1
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorBackfillUpdate {
    pub row_id: i64,
    pub reasoning: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorBackfillResult {
    #[serde(default)]
    pub updates: Vec<CollectorBackfillUpdate>,
}

pub fn stable_request_id(collector_id: &str, source_key: &str) -> String {
    let full = format!("{collector_id}:{source_key}");
    let bytes = full.as_bytes();
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (idx, &b) in bytes.iter().enumerate() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(b).wrapping_add((idx as u64).wrapping_mul(31));
        h2 = h2.wrapping_mul(0x9e3779b97f4a7c15).rotate_left(13);
    }
    let prefix: String = collector_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(4)
        .collect();
    format!("ld-{prefix}-{h1:016x}{h2:016x}")
}

/// 将插件返回的标准化采集记录转换为网关请求明细与本机轻量索引。
pub fn record_to_ingest_item(
    collector_id: &str,
    default_client_name: &str,
    account_names: &HashMap<String, String>,
    rec: CollectorScanRecord,
    now_ms: i64,
) -> Option<LocalDirectIngestItem> {
    record_to_ingest_item_for_device(
        collector_id,
        default_client_name,
        account_names,
        rec,
        now_ms,
        "",
        "",
    )
}

/// 将采集记录转换为入库条目与轻量索引；当 `device_id` 非空时自动做设备级去重隔离，
/// 避免多台桌面电脑连接同一远端服务器时撞键，同时保持同一台电脑重复上报完全幂等。
pub fn record_to_ingest_item_for_device(
    collector_id: &str,
    default_client_name: &str,
    account_names: &HashMap<String, String>,
    rec: CollectorScanRecord,
    now_ms: i64,
    device_id: &str,
    device_name: &str,
) -> Option<LocalDirectIngestItem> {
    let raw_source_key = rec.source_key.trim();
    if raw_source_key.is_empty() {
        return None;
    }
    let clean_device_id = device_id.trim();
    let clean_device_name = device_name.trim();
    let source_key = if clean_device_id.is_empty() {
        raw_source_key.to_string()
    } else {
        format!("client:{clean_device_id}:{raw_source_key}")
    };

    let request_id = if !clean_device_id.is_empty() || rec.request_id.trim().is_empty() {
        stable_request_id(collector_id, &source_key)
    } else {
        rec.request_id.trim().to_string()
    };

    let ts = if rec.ts > 0 { rec.ts } else { now_ms };
    let prompt_tokens = rec.prompt_tokens.max(0);
    let completion_tokens = rec.completion_tokens.max(0);
    let cache_read_tokens = rec.cache_read_tokens.max(0);
    let cache_creation_tokens = rec.cache_creation_tokens.max(0);
    let total_tokens = prompt_tokens.saturating_add(completion_tokens);

    let model = {
        let m = rec.model.trim();
        if m.is_empty() {
            collector_id.to_string()
        } else {
            m.to_string()
        }
    };
    let client_model = {
        let cm = rec.client_model.trim();
        if cm.is_empty() {
            model.clone()
        } else {
            cm.to_string()
        }
    };
    let provider = {
        let p = rec.provider.trim();
        if p.is_empty() {
            collector_id.to_string()
        } else {
            p.to_string()
        }
    };
    let client = {
        let c = rec.client.trim();
        if c.is_empty() {
            default_client_name.to_string()
        } else {
            c.to_string()
        }
    };

    let root_kind = rec.root_kind.trim().to_string();
    let kind_slug = if root_kind.is_empty() {
        "unknown"
    } else {
        root_kind.as_str()
    };

    let within_recent = now_ms.saturating_sub(ts) <= RECENT_ACCOUNT_WINDOW_MS
        && ts <= now_ms.saturating_add(FUTURE_CLOCK_SKEW_MS);
    // 多开独立窗口天然一号一目录、不会切号，历史记录也应按邮箱映射账号备注名。
    let use_email_hint = within_recent || root_kind == "desktop_isolated";

    let (account_id, account_name) = if use_email_hint {
        if let Some(email) = rec
            .account_email_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lower = email.to_ascii_lowercase();
            let id = format!("local-direct:{provider}:{lower}");
            let name = account_names
                .get(&lower)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(email)
                .to_string();
            (id, name)
        } else {
            fallback_account(&rec, &provider, kind_slug)
        }
    } else {
        fallback_account(&rec, &provider, kind_slug)
    };

    let reasoning = rec.reasoning.trim().to_string();
    let native_protocol = {
        let normalized = crate::server::core::upstream::usage::normalize_protocol(&rec.protocol);
        if !normalized.is_empty() {
            normalized
        } else {
            default_local_direct_protocol(collector_id, &provider).to_string()
        }
    };

    let mut entry = NewRequestEntry::new(model.clone(), 200);
    entry.id = request_id.clone();
    entry.ts = Some(ts);
    entry.duration_ms = rec.duration_ms.max(0);
    entry.first_response_ms = rec.first_response_ms.filter(|v| *v >= 0);
    entry.provider = Some(provider);
    entry.account_id = account_id;
    entry.account_name = account_name;
    entry.client_model = client_model;
    entry.upstream_model = model;
    entry.client_reasoning = reasoning.clone();
    entry.upstream_reasoning = reasoning;
    entry.client_protocol = native_protocol.clone();
    entry.upstream_protocol = native_protocol;
    entry.prompt_tokens = prompt_tokens;
    entry.completion_tokens = completion_tokens;
    entry.total_tokens = total_tokens;
    entry.cache_read_tokens = cache_read_tokens;
    entry.cache_creation_tokens = cache_creation_tokens;
    entry.origin = "local_direct".to_string();
    entry.source = RequestSource {
        client,
        client_ip: String::new(),
        api_key: ApiKeyIdentity {
            id: String::new(),
            name: String::new(),
            source: "local_direct".to_string(),
        },
        evidence: None,
        behavior_client: String::new(),
    };

    let reference = LocalDirectRef {
        request_id,
        agent_id: collector_id.to_string(),
        root_kind,
        source_key,
        conversation_id: rec.conversation_id,
        conversation_title: rec.conversation_title,
        workspace_uri: rec.workspace_uri,
        db_path: super::roots::strip_windows_verbatim_str(&rec.db_path),
        transcript_path: super::roots::strip_windows_verbatim_str(&rec.transcript_path),
        step_index: rec.step_index,
        response_id: rec.response_id,
        ts,
        created_at: now_ms,
        device_id: clean_device_id.to_string(),
        device_name: clean_device_name.to_string(),
    };

    Some(LocalDirectIngestItem { entry, reference })
}

/// 为未显式上报 `protocol` 的已知本机直连客户端（含历史存量记录）推导其原生协议标识。
pub fn default_local_direct_protocol(collector_or_client: &str, provider: &str) -> &'static str {
    let client_norm = collector_or_client.trim().to_ascii_lowercase();
    match client_norm.as_str() {
        "antigravity" => return "gemini",
        "claude-code" | "claude code" => return "anthropic",
        "codex" => return "responses",
        _ => {}
    }
    match provider.trim().to_ascii_lowercase().as_str() {
        "antigravity" | "gemini" => "gemini",
        "anthropic" | "claude-code" => "anthropic",
        "openai" | "codex" => "responses",
        _ => "",
    }
}

fn fallback_account(
    rec: &CollectorScanRecord,
    provider: &str,
    kind_slug: &str,
) -> (String, String) {
    let account_id = if rec.account_id.trim().is_empty() {
        format!("local-direct:{provider}:{kind_slug}")
    } else {
        rec.account_id.trim().to_string()
    };
    let account_name = if rec.account_name.trim().is_empty() {
        match kind_slug {
            "desktop" => "桌面版".to_string(),
            "desktop_isolated" => "多开窗口".to_string(),
            "insiders" => "Insiders".to_string(),
            "cli" => "CLI".to_string(),
            "wsl" => "WSL 目录".to_string(),
            _ => "本机直连".to_string(),
        }
    } else {
        rec.account_name.trim().to_string()
    };
    (account_id, account_name)
}

pub fn file_update_to_state(
    collector_id: &str,
    upd: CollectorFileUpdate,
) -> LocalDirectFileState {
    LocalDirectFileState {
        file_path: super::roots::strip_windows_verbatim_str(&upd.file_path),
        agent_id: collector_id.to_string(),
        mtime_ms: upd.mtime_ms,
        size_bytes: upd.size_bytes,
        last_step_idx: upd.last_step_idx,
        updated_at: logging::now_ms(),
    }
}
