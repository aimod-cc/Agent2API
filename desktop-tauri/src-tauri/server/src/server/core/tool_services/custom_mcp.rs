//! 用户自定义 MCP 服务：统一登记、密钥加密存储、增删改与多客户端格式转换。
//!
//! 定位：用户在 Agent2API 里维护自己的远程 HTTP / SSE 或本地命令（stdio）MCP，
//! 不经过 Agent2API 网关中转，而是通过「本机接入」一键同步到 Claude Code、Codex、
//! Gemini CLI、OpenCode、Cursor、ZCode、DSH、Kimi、VS Code Copilot 等客户端。
//!
//! 安全边界：
//!   · `headers` 与 `env` 的值在落盘前全部经 `crypto::seal(SecretScope::Accounts)` 加密，
//!     云同步快照与 SQLite `kv.toolServices` 均不保留明文密钥；
//!   · 管理 API 只回脱敏预览（`masked_value`），更新时通过 `keep: true` 保留原密文；
//!   · 仅在真正写入本机客户端配置文件时在后端内存中解密。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::server::core::agents;
use crate::server::core::crypto::{self, SecretScope};

pub const CUSTOM_MCP_ID_PREFIX: &str = "cmcp-";
pub const MAX_CUSTOM_MCPS: usize = 100;
const MAX_KV_ENTRIES: usize = 64;
const MAX_ARGS: usize = 128;
const MAX_VALUE_BYTES: usize = 8192;

const RESERVED_SERVER_NAMES: [&str; 4] = [
    super::WEB_SEARCH_PACKAGE,
    super::VISION_PACKAGE,
    "agent2api-image-generation",
    super::PLUGIN_BUILDER_SKILL_NAME,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustomMcpTransport {
    Stdio,
    Http,
    Sse,
}

impl CustomMcpTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomMcpSecretEntry {
    pub key: String,
    pub encrypted_value: String,
    pub value_hint: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomMcpServer {
    pub id: String,
    pub server_name: String,
    pub name: String,
    pub description: String,
    pub transport: CustomMcpTransport,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<CustomMcpSecretEntry>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<CustomMcpSecretEntry>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    pub timeout_seconds: u64,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Default for CustomMcpServer {
    fn default() -> Self {
        Self {
            id: String::new(),
            server_name: String::new(),
            name: String::new(),
            description: String::new(),
            transport: CustomMcpTransport::Http,
            url: String::new(),
            headers: Vec::new(),
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: String::new(),
            timeout_seconds: 60,
            enabled: true,
            created_at: 0,
            updated_at: 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct KeyValueInput {
    pub key: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub keep: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CustomMcpInput {
    #[serde(default)]
    pub server_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub transport: CustomMcpTransport,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: Option<Vec<KeyValueInput>>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub env: Option<Vec<KeyValueInput>>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

pub fn is_custom_mcp_id(id: &str) -> bool {
    id.starts_with(CUSTOM_MCP_ID_PREFIX) && id.len() > CUSTOM_MCP_ID_PREFIX.len()
}

pub fn normalize_list(items: &mut Vec<CustomMcpServer>) {
    let mut seen = BTreeSet::new();
    items.retain_mut(|item| {
        item.server_name = item.server_name.trim().to_string();
        if validate_server_name(&item.server_name).is_err() {
            return false;
        }
        item.id = format!("{CUSTOM_MCP_ID_PREFIX}{}", item.server_name);
        if item.name.trim().is_empty() {
            item.name = item.server_name.clone();
        }
        if item.timeout_seconds > 0 {
            item.timeout_seconds = item
                .timeout_seconds
                .clamp(super::TIMEOUT_MIN_SECONDS, super::TIMEOUT_MAX_SECONDS);
        }
        seen.insert(item.server_name.to_ascii_lowercase())
    });
}

pub fn find(id: &str) -> Option<CustomMcpServer> {
    if !is_custom_mcp_id(id) {
        return None;
    }
    super::load().custom_mcps.into_iter().find(|item| item.id == id)
}

pub fn list() -> Vec<CustomMcpServer> {
    super::load().custom_mcps
}

fn validate_server_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("服务标识长度需为 1～64 个字符".into());
    }
    if !name
        .bytes()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
    {
        return Err("服务标识只能包含英文字母、数字、连字符（-）和下划线（_）".into());
    }
    if RESERVED_SERVER_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
    {
        return Err(format!("服务标识 {name} 与内置服务冲突，请换一个名称"));
    }
    Ok(())
}

fn validate_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("远程 MCP 必须填写有效的 HTTP(S) 地址".into());
    }
    if trimmed.len() > 2048 || trimmed.chars().any(char::is_control) {
        return Err("MCP 地址格式无效".into());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "MCP 地址必须是有效的 HTTP(S) URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("MCP 地址必须是有效的 HTTP(S) URL，且不能在地址中内嵌账号密码".into());
    }
    Ok(trimmed.to_string())
}

fn validate_header_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 128 {
        return Err("请求头名称不能为空且不能超过 128 个字符".into());
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    {
        return Err(format!("请求头名称无效：{key}"));
    }
    Ok(())
}

fn validate_env_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 128 {
        return Err("环境变量名称不能为空且不能超过 128 个字符".into());
    }
    if key.contains('=') || key.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(format!("环境变量名称无效：{key}"));
    }
    Ok(())
}

fn seal_secret(value: &str) -> Result<(String, String), String> {
    if value.len() > MAX_VALUE_BYTES || value.contains('\0') {
        return Err("配置值过长或包含非法字符".into());
    }
    let encrypted = crypto::seal(value.as_bytes(), SecretScope::Accounts)
        .map_err(|_| "无法加密自定义 MCP 敏感配置".to_string())?;
    Ok((encrypted, super::key_hint(value)))
}

fn open_secret(entry: &CustomMcpSecretEntry) -> Result<String, String> {
    if entry.encrypted_value.is_empty() {
        return Ok(String::new());
    }
    let bytes = crypto::open(&entry.encrypted_value, SecretScope::Accounts)
        .map_err(|_| format!("无法解密配置项 {}，请重新编辑并保存该自定义 MCP", entry.key))?;
    String::from_utf8(bytes).map_err(|_| format!("配置项 {} 内容损坏", entry.key))
}

fn prepare_kv(
    inputs: Option<&[KeyValueInput]>,
    existing: &[CustomMcpSecretEntry],
    is_header: bool,
) -> Result<Vec<CustomMcpSecretEntry>, String> {
    let Some(items) = inputs else {
        return Ok(Vec::new());
    };
    if items.len() > MAX_KV_ENTRIES {
        return Err(format!(
            "{}最多配置 {} 项",
            if is_header { "请求头" } else { "环境变量" },
            MAX_KV_ENTRIES
        ));
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let key = item.key.trim();
        if key.is_empty() {
            continue;
        }
        if is_header {
            validate_header_key(key)?;
        } else {
            validate_env_key(key)?;
        }
        let dedupe_key = if is_header {
            key.to_ascii_lowercase()
        } else {
            key.to_string()
        };
        if !seen.insert(dedupe_key) {
            return Err(format!(
                "{}包含重复键：{key}",
                if is_header { "请求头" } else { "环境变量" }
            ));
        }
        let raw_value = item.value.as_deref().unwrap_or("");
        if item.keep && raw_value.is_empty() {
            let previous = existing
                .iter()
                .find(|entry| {
                    if is_header {
                        entry.key.eq_ignore_ascii_case(key)
                    } else {
                        entry.key == key
                    }
                })
                .ok_or_else(|| format!("配置项 {key} 缺少值"))?;
            result.push(CustomMcpSecretEntry {
                key: key.to_string(),
                encrypted_value: previous.encrypted_value.clone(),
                value_hint: previous.value_hint.clone(),
            });
            continue;
        }
        if is_header && (raw_value.contains('\r') || raw_value.contains('\n')) {
            return Err(format!("请求头 {key} 的值不能包含换行符"));
        }
        let (encrypted_value, value_hint) = seal_secret(raw_value)?;
        result.push(CustomMcpSecretEntry {
            key: key.to_string(),
            encrypted_value,
            value_hint,
        });
    }
    Ok(result)
}

fn build_server(
    server_name: String,
    input: &CustomMcpInput,
    existing: Option<&CustomMcpServer>,
) -> Result<CustomMcpServer, String> {
    validate_server_name(&server_name)?;
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&server_name)
        .to_string();
    if name.chars().count() > 120 {
        return Err("显示名称不能超过 120 个字符".into());
    }
    let description = input.description.as_deref().map(str::trim).unwrap_or("");
    if description.chars().count() > 500 {
        return Err("简介不能超过 500 个字符".into());
    }
    let timeout_seconds = input
        .timeout_seconds
        .unwrap_or_else(|| existing.map(|item| item.timeout_seconds).unwrap_or(60));
    if timeout_seconds != 0
        && !(super::TIMEOUT_MIN_SECONDS..=super::TIMEOUT_MAX_SECONDS).contains(&timeout_seconds)
    {
        return Err(format!(
            "超时需为 0（跟随客户端默认）或 {}～{} 秒",
            super::TIMEOUT_MIN_SECONDS,
            super::TIMEOUT_MAX_SECONDS
        ));
    }

    let (url, headers, command, args, env, cwd) = match input.transport {
        CustomMcpTransport::Http | CustomMcpTransport::Sse => {
            let url = validate_url(input.url.as_deref().unwrap_or(""))?;
            let existing_headers = existing.map(|item| item.headers.as_slice()).unwrap_or(&[]);
            let headers = prepare_kv(input.headers.as_deref(), existing_headers, true)?;
            (url, headers, String::new(), Vec::new(), Vec::new(), String::new())
        }
        CustomMcpTransport::Stdio => {
            let command = input.command.as_deref().map(str::trim).unwrap_or("");
            if command.is_empty() || command.len() > 1024 || command.chars().any(char::is_control) {
                return Err("本地命令 MCP 必须填写有效的启动命令".into());
            }
            let raw_args = input.args.as_deref().unwrap_or(&[]);
            if raw_args.len() > MAX_ARGS {
                return Err(format!("命令参数最多填写 {MAX_ARGS} 项"));
            }
            let mut args = Vec::with_capacity(raw_args.len());
            for arg in raw_args {
                if arg.len() > 4096 || arg.contains('\0') {
                    return Err("命令参数过长或包含非法字符".into());
                }
                args.push(arg.clone());
            }
            let cwd = input.cwd.as_deref().map(str::trim).unwrap_or("");
            if cwd.len() > 1024 || cwd.chars().any(char::is_control) {
                return Err("工作目录格式无效".into());
            }
            let existing_env = existing.map(|item| item.env.as_slice()).unwrap_or(&[]);
            let env = prepare_kv(input.env.as_deref(), existing_env, false)?;
            (
                String::new(),
                Vec::new(),
                command.to_string(),
                args,
                env,
                cwd.to_string(),
            )
        }
    };

    let now = crate::server::logging::now_ms();
    Ok(CustomMcpServer {
        id: format!("{CUSTOM_MCP_ID_PREFIX}{server_name}"),
        server_name,
        name,
        description: description.to_string(),
        transport: input.transport,
        url,
        headers,
        command,
        args,
        env,
        cwd,
        timeout_seconds,
        enabled: input
            .enabled
            .unwrap_or_else(|| existing.map(|item| item.enabled).unwrap_or(true)),
        created_at: existing.map(|item| item.created_at).filter(|v| *v > 0).unwrap_or(now),
        updated_at: now,
    })
}

pub fn create(input: CustomMcpInput) -> Result<CustomMcpServer, String> {
    let server_name = input
        .server_name
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let created = build_server(server_name, &input, None)?;
    super::try_update(|config| {
        if config.custom_mcps.len() >= MAX_CUSTOM_MCPS {
            return Err(format!("最多支持添加 {MAX_CUSTOM_MCPS} 个自定义 MCP"));
        }
        if config
            .custom_mcps
            .iter()
            .any(|item| item.server_name.eq_ignore_ascii_case(&created.server_name))
        {
            return Err(format!("已存在同名自定义 MCP：{}", created.server_name));
        }
        config.custom_mcps.push(created.clone());
        Ok(())
    })?;
    Ok(created)
}

pub fn update_item(id: &str, input: CustomMcpInput) -> Result<CustomMcpServer, String> {
    let mut updated_out = None;
    super::try_update(|config| {
        let Some(existing) = config.custom_mcps.iter_mut().find(|item| item.id == id) else {
            return Err("未找到该自定义 MCP".into());
        };
        let next = build_server(existing.server_name.clone(), &input, Some(existing))?;
        *existing = next.clone();
        updated_out = Some(next);
        Ok(())
    })?;
    updated_out.ok_or_else(|| "未找到该自定义 MCP".into())
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<Value, String> {
    let mut updated = None;
    super::try_update(|config| {
        let Some(entry) = config.custom_mcps.iter_mut().find(|item| item.id == id) else {
            return Err("未找到该自定义 MCP".into());
        };
        entry.enabled = enabled;
        entry.updated_at = crate::server::logging::now_ms();
        updated = Some(entry.clone());
        Ok(())
    })?;
    updated
        .map(|entry| service_info(&entry))
        .ok_or_else(|| "未找到该自定义 MCP".into())
}

pub fn set_timeout(id: &str, seconds: u64) -> Result<Value, String> {
    if seconds != 0 && !(super::TIMEOUT_MIN_SECONDS..=super::TIMEOUT_MAX_SECONDS).contains(&seconds) {
        return Err(format!(
            "超时需为 0 或 {}～{} 秒之间的整数",
            super::TIMEOUT_MIN_SECONDS,
            super::TIMEOUT_MAX_SECONDS
        ));
    }
    let mut updated = None;
    super::try_update(|config| {
        let Some(entry) = config.custom_mcps.iter_mut().find(|item| item.id == id) else {
            return Err("未找到该自定义 MCP".into());
        };
        entry.timeout_seconds = seconds;
        entry.updated_at = crate::server::logging::now_ms();
        updated = Some(entry.clone());
        Ok(())
    })?;
    updated
        .map(|entry| service_info(&entry))
        .ok_or_else(|| "未找到该自定义 MCP".into())
}

pub fn delete(id: &str) -> Result<CustomMcpServer, String> {
    let mut removed = None;
    super::try_update(|config| {
        let Some(index) = config.custom_mcps.iter().position(|item| item.id == id) else {
            return Err("未找到该自定义 MCP".into());
        };
        removed = Some(config.custom_mcps.remove(index));
        Ok(())
    })?;
    removed.ok_or_else(|| "未找到该自定义 MCP".into())
}

pub fn endpoint_summary(server: &CustomMcpServer) -> String {
    match server.transport {
        CustomMcpTransport::Http | CustomMcpTransport::Sse => server.url.clone(),
        CustomMcpTransport::Stdio => {
            if server.args.is_empty() {
                server.command.clone()
            } else {
                format!("{} {}", server.command, server.args.join(" "))
            }
        }
    }
}

pub fn service_info(server: &CustomMcpServer) -> Value {
    json!({
        "id": server.id,
        "protocol": "mcp",
        "key": format!("{}:mcp", server.id),
        "custom": true,
        "name": server.name,
        "description": server.description,
        "transport": server.transport.as_str(),
        "enabled": server.enabled,
        "capability_count": 0,
        "endpoint": endpoint_summary(server),
        "package_name": server.server_name,
        "version": "",
        "timeout_seconds": server.timeout_seconds,
        "standalone": true,
        "requires_api_key": false,
        "updated_at": server.updated_at,
    })
}

pub fn snippet_config(server: &CustomMcpServer) -> Value {
    let mut entry = Map::new();
    match server.transport {
        CustomMcpTransport::Stdio => {
            entry.insert("command".into(), json!(server.command));
            if !server.args.is_empty() {
                entry.insert("args".into(), json!(server.args));
            }
            if !server.cwd.is_empty() {
                entry.insert("cwd".into(), json!(server.cwd));
            }
            if !server.env.is_empty() {
                let mut env_map = Map::new();
                for item in &server.env {
                    env_map.insert(item.key.clone(), json!(format!("<{}>", item.value_hint)));
                }
                entry.insert("env".into(), Value::Object(env_map));
            }
        }
        CustomMcpTransport::Http | CustomMcpTransport::Sse => {
            entry.insert("type".into(), json!(server.transport.as_str()));
            entry.insert("url".into(), json!(server.url));
            if !server.headers.is_empty() {
                let mut header_map = Map::new();
                for item in &server.headers {
                    header_map.insert(item.key.clone(), json!(format!("<{}>", item.value_hint)));
                }
                entry.insert("headers".into(), Value::Object(header_map));
            }
        }
    }
    json!({
        "mcpServers": {
            server.server_name.clone(): Value::Object(entry),
        }
    })
}

pub fn detail_info(server: &CustomMcpServer) -> Value {
    let mask_list = |items: &[CustomMcpSecretEntry]| -> Vec<Value> {
        items
            .iter()
            .map(|item| {
                json!({
                    "key": item.key,
                    "masked_value": item.value_hint,
                })
            })
            .collect()
    };
    json!({
        "id": server.id,
        "server_name": server.server_name,
        "name": server.name,
        "description": server.description,
        "transport": server.transport.as_str(),
        "url": server.url,
        "headers": mask_list(&server.headers),
        "command": server.command,
        "args": server.args,
        "env": mask_list(&server.env),
        "cwd": server.cwd,
        "timeout_seconds": server.timeout_seconds,
        "enabled": server.enabled,
        "created_at": server.created_at,
        "updated_at": server.updated_at,
        "snippet_config": snippet_config(server),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMcpInstallSpec {
    pub id: String,
    pub server_name: String,
    pub name: String,
    pub transport: CustomMcpTransport,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub timeout_seconds: u64,
}

/// 针对单个本机客户端，检查此自定义 MCP 是否受支持及原因说明。
pub fn client_support_note_for(
    server_name: &str,
    transport: CustomMcpTransport,
    def: &agents::ClientDef,
) -> Option<String> {
    if def.id == "dsh" {
        if server_name.len() > 32 {
            return Some("DSH 要求 MCP 标识不超过 32 个字符".into());
        }
        if transport == CustomMcpTransport::Sse {
            return Some("DSH 仅支持本地命令与远程 HTTP，不支持 SSE".into());
        }
    }
    if def.id == "antigravity" && transport == CustomMcpTransport::Sse {
        return Some("Antigravity 仅支持本地命令与远程 Streamable HTTP，不支持旧版 SSE".into());
    }
    if def.id == "claude-desktop" && transport == CustomMcpTransport::Sse {
        return Some("Claude Desktop 配置文件仅支持本地命令与远程 HTTP 桥接，不支持旧版 SSE".into());
    }
    None
}

pub fn client_support_note(server: &CustomMcpServer, def: &agents::ClientDef) -> Option<String> {
    client_support_note_for(&server.server_name, server.transport, def)
}

fn decrypt_map(entries: &[CustomMcpSecretEntry]) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for entry in entries {
        map.insert(entry.key.clone(), open_secret(entry)?);
    }
    Ok(map)
}

pub fn install_spec(server: &CustomMcpServer) -> Result<CustomMcpInstallSpec, String> {
    let headers = match server.transport {
        CustomMcpTransport::Http | CustomMcpTransport::Sse => decrypt_map(&server.headers)?,
        CustomMcpTransport::Stdio => BTreeMap::new(),
    };
    let env = match server.transport {
        CustomMcpTransport::Stdio => decrypt_map(&server.env)?,
        CustomMcpTransport::Http | CustomMcpTransport::Sse => BTreeMap::new(),
    };
    Ok(CustomMcpInstallSpec {
        id: server.id.clone(),
        server_name: server.server_name.clone(),
        name: server.name.clone(),
        transport: server.transport,
        url: server.url.clone(),
        headers,
        command: server.command.clone(),
        args: server.args.clone(),
        env,
        cwd: server.cwd.clone(),
        timeout_seconds: server.timeout_seconds,
    })
}

/// 生成写入目标客户端 MCP 配置文件的原生结构（各客户端字段差异集中在此处理）。
pub fn build_client_entry(server: &CustomMcpServer, def: &agents::ClientDef) -> Result<Value, String> {
    if let Some(note) = client_support_note(server, def) {
        return Err(note);
    }
    let spec = install_spec(server)?;
    build_client_entry_from_spec(&spec, def)
}

pub fn build_client_entry_from_spec(
    spec: &CustomMcpInstallSpec,
    def: &agents::ClientDef,
) -> Result<Value, String> {
    if let Some(note) = client_support_note_for(&spec.server_name, spec.transport, def) {
        return Err(note);
    }
    let mut obj = Map::new();
    match spec.transport {
        CustomMcpTransport::Stdio => {
            let env = &spec.env;
            if def.id == "opencode" {
                let mut cmd = Vec::with_capacity(1 + spec.args.len());
                cmd.push(spec.command.clone());
                cmd.extend(spec.args.iter().cloned());
                obj.insert("type".into(), json!("local"));
                obj.insert("command".into(), json!(cmd));
                if !env.is_empty() {
                    obj.insert("environment".into(), json!(env));
                }
            } else {
                if matches!(def.id, "cline" | "crush") {
                    obj.insert("type".into(), json!("stdio"));
                }
                obj.insert("command".into(), json!(spec.command));
                if !spec.args.is_empty() {
                    obj.insert("args".into(), json!(spec.args));
                }
                if !env.is_empty() {
                    obj.insert("env".into(), json!(env));
                }
                if !spec.cwd.is_empty() {
                    obj.insert("cwd".into(), json!(spec.cwd));
                }
                if def.id == "cline" {
                    obj.insert("disabled".into(), json!(false));
                    obj.insert("autoApprove".into(), json!([]));
                } else if def.id == "zed" {
                    obj.insert("enabled".into(), json!(true));
                } else if def.id == "dsh" {
                    obj.insert("serverName".into(), json!(spec.server_name));
                    obj.insert("transport".into(), json!("stdio"));
                    obj.insert("failOnStartupError".into(), json!(false));
                }
            }
        }
        CustomMcpTransport::Http | CustomMcpTransport::Sse => {
            let headers = &spec.headers;
            match def.id {
                "claude-desktop" => {
                    return super::http_bridge::entry(&spec.url, headers, spec.timeout_seconds);
                }
                "opencode" => {
                    obj.insert("type".into(), json!("remote"));
                    obj.insert("url".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                }
                "gemini-cli" => {
                    if spec.transport == CustomMcpTransport::Http {
                        obj.insert("httpUrl".into(), json!(spec.url));
                    } else {
                        obj.insert("url".into(), json!(spec.url));
                    }
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                }
                "antigravity" => {
                    obj.insert("serverUrl".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                }
                "codex" => {
                    obj.insert("url".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("http_headers".into(), json!(headers));
                    }
                }
                "cline" => {
                    obj.insert(
                        "type".into(),
                        json!(if spec.transport == CustomMcpTransport::Http {
                            "streamableHttp"
                        } else {
                            "sse"
                        }),
                    );
                    obj.insert("url".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                    obj.insert("disabled".into(), json!(false));
                    obj.insert("autoApprove".into(), json!([]));
                }
                "zed" => {
                    obj.insert("url".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                    obj.insert("enabled".into(), json!(true));
                }
                "dsh" => {
                    obj.insert("serverName".into(), json!(spec.server_name));
                    obj.insert("transport".into(), json!("streamable-http"));
                    obj.insert("url".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                    obj.insert("failOnStartupError".into(), json!(false));
                }
                _ => {
                    obj.insert("type".into(), json!(spec.transport.as_str()));
                    obj.insert("url".into(), json!(spec.url));
                    if !headers.is_empty() {
                        obj.insert("headers".into(), json!(headers));
                    }
                }
            }
        }
    }

    if spec.timeout_seconds > 0 {
        let millis = spec.timeout_seconds.saturating_mul(1000);
        match def.id {
            "zcode" => {
                obj.insert("timeoutMs".into(), json!(millis));
            }
            "claude-code" => {
                obj.insert("timeout".into(), json!(millis));
            }
            "codex" => {
                obj.insert("tool_timeout_sec".into(), json!(spec.timeout_seconds));
            }
            "cline" | "crush" => {
                obj.insert("timeout".into(), json!(spec.timeout_seconds));
            }
            "dsh" => {
                obj.insert("toolCallTimeoutMs".into(), json!(millis));
            }
            _ => {}
        }
    }

    Ok(Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_native_entries_for_stdio_and_http() {
        let stdio = build_server(
            "context7".into(),
            &CustomMcpInput {
                server_name: Some("context7".into()),
                name: Some("Context7".into()),
                description: Some("文档查询".into()),
                transport: CustomMcpTransport::Stdio,
                url: None,
                headers: None,
                command: Some("npx".into()),
                args: Some(vec!["-y".into(), "@upstash/context7-mcp".into()]),
                env: Some(vec![KeyValueInput {
                    key: "API_KEY".into(),
                    value: Some("secret-1234567890".into()),
                    keep: false,
                }]),
                cwd: None,
                timeout_seconds: Some(45),
                enabled: Some(true),
            },
            None,
        )
        .expect("stdio server");

        assert!(stdio.env[0].encrypted_value.starts_with("enc1:"));
        assert!(!stdio.env[0].encrypted_value.contains("secret-1234567890"));

        let opencode = agents::find("opencode").expect("opencode");
        let oc_entry = build_client_entry(&stdio, opencode).expect("opencode entry");
        assert_eq!(oc_entry["type"], "local");
        assert_eq!(oc_entry["command"], json!(["npx", "-y", "@upstash/context7-mcp"]));
        assert_eq!(oc_entry["environment"]["API_KEY"], "secret-1234567890");

        let codex = agents::find("codex").expect("codex");
        let cx_entry = build_client_entry(&stdio, codex).expect("codex entry");
        assert_eq!(cx_entry["command"], "npx");
        assert_eq!(cx_entry["tool_timeout_sec"], 45);
        assert!(cx_entry.get("cwd").is_none());

        let http = build_server(
            "docs".into(),
            &CustomMcpInput {
                server_name: Some("docs".into()),
                name: None,
                description: None,
                transport: CustomMcpTransport::Http,
                url: Some("https://mcp.example.com/mcp".into()),
                headers: Some(vec![KeyValueInput {
                    key: "Authorization".into(),
                    value: Some("Bearer tok-999999999".into()),
                    keep: false,
                }]),
                command: None,
                args: None,
                env: None,
                cwd: None,
                timeout_seconds: Some(30),
                enabled: Some(true),
            },
            None,
        )
        .expect("http server");

        let gemini = agents::find("gemini-cli").expect("gemini-cli");
        let gm_entry = build_client_entry(&http, gemini).expect("gemini entry");
        assert_eq!(gm_entry["httpUrl"], "https://mcp.example.com/mcp");
        assert_eq!(gm_entry["headers"]["Authorization"], "Bearer tok-999999999");

        let dsh = agents::find("dsh").expect("dsh");
        let dsh_entry = build_client_entry(&http, dsh).expect("dsh entry");
        assert_eq!(dsh_entry["transport"], "streamable-http");
        assert_eq!(dsh_entry["serverName"], "docs");
        assert_eq!(dsh_entry["toolCallTimeoutMs"], 30_000);

        let agy = agents::find("antigravity").expect("antigravity");
        let agy_entry = build_client_entry(&http, agy).expect("antigravity http entry");
        assert_eq!(agy_entry["serverUrl"], "https://mcp.example.com/mcp");
        assert_eq!(agy_entry["headers"]["Authorization"], "Bearer tok-999999999");
        assert!(agy_entry.get("type").is_none());
        assert!(client_support_note_for("docs", CustomMcpTransport::Sse, agy).is_some());

        let cline = agents::find("cline").expect("cline");
        let cline_http = build_client_entry(&http, cline).expect("cline http entry");
        assert_eq!(cline_http["type"], "streamableHttp");
        assert_eq!(cline_http["timeout"], 30);
        assert_eq!(cline_http["disabled"], false);
        assert_eq!(cline_http["autoApprove"], json!([]));
        let cline_stdio = build_client_entry(&stdio, cline).expect("cline stdio entry");
        assert_eq!(cline_stdio["type"], "stdio");
        assert_eq!(cline_stdio["command"], "npx");

        let zed = agents::find("zed").expect("zed");
        let zed_http = build_client_entry(&http, zed).expect("zed http entry");
        assert_eq!(zed_http["url"], "https://mcp.example.com/mcp");
        assert_eq!(zed_http["enabled"], true);
        assert!(zed_http.get("type").is_none());
        let zed_stdio = build_client_entry(&stdio, zed).expect("zed stdio entry");
        assert_eq!(zed_stdio["command"], "npx");
        assert_eq!(zed_stdio["enabled"], true);
        assert!(zed_stdio.get("type").is_none());

        let crush = agents::find("crush").expect("crush");
        let crush_http = build_client_entry(&http, crush).expect("crush http entry");
        assert_eq!(crush_http["type"], "http");
        assert_eq!(crush_http["timeout"], 30);
        let crush_stdio = build_client_entry(&stdio, crush).expect("crush stdio entry");
        assert_eq!(crush_stdio["type"], "stdio");

        let qoder = agents::find("qoder").expect("qoder");
        let qoder_http = build_client_entry(&http, qoder).expect("qoder http entry");
        assert_eq!(qoder_http["type"], "http");
        assert_eq!(qoder_http["url"], "https://mcp.example.com/mcp");

        let desktop = agents::find("claude-desktop").expect("claude-desktop");
        let desktop_stdio = build_client_entry(&stdio, desktop).expect("claude-desktop stdio entry");
        assert_eq!(desktop_stdio["command"], "npx");
        assert!(desktop_stdio.get("timeout").is_none());
        assert!(client_support_note_for("docs", CustomMcpTransport::Sse, desktop).is_some());
        let mut hdrs = BTreeMap::new();
        hdrs.insert("Authorization".into(), "Bearer tok-999999999".into());
        let bridged = super::super::http_bridge::build_entry("node", "/tools/mcp-http-bridge.cjs", "https://mcp.example.com/mcp", &hdrs, 30).unwrap();
        assert_eq!(bridged["command"], "node");
        assert_eq!(bridged["args"], json!(["/tools/mcp-http-bridge.cjs"]));
        assert_eq!(bridged["env"]["AGENT2API_MCP_ENDPOINT"], "https://mcp.example.com/mcp");
        assert_eq!(bridged["env"]["AGENT2API_MCP_TIMEOUT_MS"], "60000");
    }

    #[test]
    fn preserves_existing_secret_when_keep_is_true() {
        let initial = build_server(
            "github".into(),
            &CustomMcpInput {
                server_name: Some("github".into()),
                name: None,
                description: None,
                transport: CustomMcpTransport::Stdio,
                url: None,
                headers: None,
                command: Some("npx".into()),
                args: Some(vec!["-y".into(), "@modelcontextprotocol/server-github".into()]),
                env: Some(vec![KeyValueInput {
                    key: "GITHUB_TOKEN".into(),
                    value: Some("ghp_1234567890abcdef".into()),
                    keep: false,
                }]),
                cwd: None,
                timeout_seconds: Some(60),
                enabled: Some(true),
            },
            None,
        )
        .expect("initial");

        let updated = build_server(
            "github".into(),
            &CustomMcpInput {
                server_name: Some("github".into()),
                name: Some("GitHub MCP".into()),
                description: None,
                transport: CustomMcpTransport::Stdio,
                url: None,
                headers: None,
                command: Some("npx".into()),
                args: Some(vec!["-y".into(), "@modelcontextprotocol/server-github".into()]),
                env: Some(vec![KeyValueInput {
                    key: "GITHUB_TOKEN".into(),
                    value: None,
                    keep: true,
                }]),
                cwd: None,
                timeout_seconds: Some(60),
                enabled: Some(true),
            },
            Some(&initial),
        )
        .expect("updated");

        let claude = agents::find("claude-code").expect("claude-code");
        let entry = build_client_entry(&updated, claude).expect("entry");
        assert_eq!(entry["env"]["GITHUB_TOKEN"], "ghp_1234567890abcdef");
    }
}
