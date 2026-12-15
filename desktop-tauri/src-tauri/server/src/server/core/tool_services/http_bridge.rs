//! 通用 Streamable HTTP MCP 本地 stdio 桥接：
//! 供仅支持本地 command（stdio）配置的客户端（如 Claude Desktop）无缝接入远程 HTTP MCP 服务。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::server::core::agents::{self, resources};

pub const SCRIPT: &str = include_str!("http_bridge.cjs");

pub fn ensure_script() -> Result<PathBuf, String> {
    let dir = crate::paths::config_dir().join("tools");
    resources::reject_links(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建工具目录失败：{error}"))?;
    let path = dir.join("mcp-http-bridge.cjs");
    resources::reject_links(&path)?;
    if let Some(bytes) = agents::files::read(&path)? {
        if bytes == SCRIPT.as_bytes() {
            return Ok(path);
        }
        if !bytes.starts_with(b"// Agent2API MCP Streamable HTTP bridge") {
            return Err("HTTP MCP 桥接脚本路径已有其他文件，未覆盖".into());
        }
    }
    agents::files::write_atomic(&path, SCRIPT.as_bytes())?;
    Ok(path)
}

/// 生成写入 Claude Desktop 等 stdio-only 客户端的本地桥接 MCP 配置项。
pub fn entry(
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout_seconds: u64,
) -> Result<Value, String> {
    let node = super::image_bridge::node_binary()
        .map_err(|_| "Claude Desktop 接入远程 HTTP MCP 需要本机安装 Node.js 18 或更新版本".to_string())?;
    let script = ensure_script()?;
    build_entry(
        &node.display().to_string(),
        &script.display().to_string(),
        url,
        headers,
        timeout_seconds,
    )
}

pub(crate) fn build_entry(
    node: &str,
    script: &str,
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout_seconds: u64,
) -> Result<Value, String> {
    let mut env = serde_json::Map::new();
    env.insert("AGENT2API_MCP_ENDPOINT".into(), json!(url));
    if !headers.is_empty() {
        let encoded = serde_json::to_string(headers)
            .map_err(|error| format!("序列化 MCP 请求头失败：{error}"))?;
        env.insert("AGENT2API_MCP_HEADERS".into(), json!(encoded));
    }
    if timeout_seconds > 0 {
        let millis = timeout_seconds.saturating_mul(1000).saturating_add(30_000);
        env.insert("AGENT2API_MCP_TIMEOUT_MS".into(), json!(millis.to_string()));
    }
    Ok(json!({
        "command": node,
        "args": [script],
        "env": Value::Object(env),
    }))
}
