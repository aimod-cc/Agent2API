//! 远端模式下的当前电脑本机 MCP & Skills 安装/卸载与目标探测（`/api/client-tools/*`）。
//!
//! 职责边界：
//! - 目标客户端检测、Skill 目录写入/删除、MCP 配置文件读写以及 vision / image-generation
//!   本地桥接脚本落地均作用在**当前电脑**；
//! - 服务元数据（超时、自定义 MCP 明文规格、自定义 Skill 文件包）与网关 API Key 取自当前所连远程服务器；
//! - 写入本机客户端的接口基址为当前所连远程服务器的访问地址（`profile.base`）。

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path};

use base64::Engine as _;
use serde_json::{json, Value};

use agent2api_server::server::core::tool_services::{
    self,
    custom_mcp::{self, CustomMcpInstallSpec, CustomMcpTransport},
    custom_skill, ImageBridgeOptions, InstallOutcome,
};

use super::{client_agents, store, transport};

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(raw.as_bytes())
        .into_owned()
        .collect()
}

fn parse_transport(raw: &str) -> Option<CustomMcpTransport> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stdio" => Some(CustomMcpTransport::Stdio),
        "http" => Some(CustomMcpTransport::Http),
        "sse" => Some(CustomMcpTransport::Sse),
        _ => None,
    }
}

fn client_ids(payload: &Value) -> Vec<String> {
    payload
        .get("clients")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn outcomes_json(outcomes: Vec<InstallOutcome>) -> Value {
    json!({
        "results": outcomes.iter().map(InstallOutcome::to_json).collect::<Vec<_>>()
    })
}

fn looks_like_not_found(error: &str) -> bool {
    error.contains("HTTP 404") || error.contains("404") || error.contains("接口不存在")
}

fn encode_segment(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

fn validate_relative_skill_path(raw: &str) -> Result<String, String> {
    let clean = raw.trim();
    if clean.is_empty()
        || clean.contains('\\')
        || clean.starts_with('/')
        || clean.chars().any(char::is_control)
    {
        return Err(format!("Skill 文件路径无效：{raw}"));
    }
    let mut parts = Vec::new();
    for component in Path::new(clean).components() {
        match component {
            Component::Normal(part) => {
                let segment = part.to_string_lossy();
                if segment.is_empty() || segment == "." || segment == ".." {
                    return Err(format!("Skill 文件路径无效：{raw}"));
                }
                parts.push(segment.into_owned());
            }
            _ => return Err(format!("Skill 文件路径无效：{raw}")),
        }
    }
    if parts.is_empty() {
        return Err("Skill 文件路径不能为空".into());
    }
    let normalized = parts.join("/");
    if normalized == custom_skill::MANAGED_MARKER_FILE {
        return Err("Skill 包不能覆盖内部托管标记文件".into());
    }
    Ok(normalized)
}

async fn run_blocking<T>(
    action: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|error| format!("本机客户端安装操作执行中断：{error}"))?
}

async fn resolve_remote_key(connection: Option<&str>, key_id: &str) -> Result<(String, String), String> {
    let (_, _, ctx) = client_agents::fetch_gateway_context(connection).await?;
    let wanted = key_id.trim();
    let key = ctx
        .keys
        .iter()
        .find(|entry| entry.id == wanted)
        .map(|entry| entry.key.clone())
        .ok_or_else(|| "所选 API Key 不存在、已停用或不可用".to_string())?;
    Ok((ctx.base_url, key))
}

async fn resolve_remote_custom_mcp_meta(
    conn: &str,
    service: &str,
) -> Result<(String, Option<CustomMcpTransport>), String> {
    let path = format!("/api/tools/custom-mcps/{}", encode_segment(service));
    let data = transport::request(conn, "GET", &path, None, None, false).await?;
    let mcp = data.get("mcp").unwrap_or(&data);
    let server_name = text(mcp, "server_name").to_string();
    if server_name.is_empty() {
        return Err("未找到该自定义 MCP".into());
    }
    let transport = parse_transport(text(mcp, "transport"));
    Ok((server_name, transport))
}

async fn fetch_remote_custom_mcp_spec(
    conn: &str,
    service: &str,
) -> Result<CustomMcpInstallSpec, String> {
    let spec_path = format!("/api/tools/custom-mcps/{}/install-spec", encode_segment(service));
    match transport::request(conn, "GET", &spec_path, None, None, false).await {
        Ok(data) => {
            let spec_val = data.get("spec").cloned().unwrap_or(data);
            serde_json::from_value::<CustomMcpInstallSpec>(spec_val)
                .map_err(|error| format!("解析远程自定义 MCP 配置失败：{error}"))
        }
        Err(error) if looks_like_not_found(&error) => {
            // 兼容旧版远端服务器：无加密头/环境变量时可直接从详情回退构建。
            let detail_path = format!("/api/tools/custom-mcps/{}", encode_segment(service));
            let data = transport::request(conn, "GET", &detail_path, None, None, false).await?;
            let mcp = data.get("mcp").unwrap_or(&data);
            let has_headers = mcp
                .get("headers")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty());
            let has_env = mcp
                .get("env")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty());
            if has_headers || has_env {
                return Err(
                    "当前远程服务器版本暂不支持把含密钥的自定义 MCP 安装到当前电脑，请先升级远程服务器或切换到「远程服务器」安装"
                        .into(),
                );
            }
            let transport = parse_transport(text(mcp, "transport"))
                .ok_or_else(|| "远程自定义 MCP 传输类型无效".to_string())?;
            let args = mcp
                .get("args")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Ok(CustomMcpInstallSpec {
                id: text(mcp, "id").to_string(),
                server_name: text(mcp, "server_name").to_string(),
                name: text(mcp, "name").to_string(),
                transport,
                url: text(mcp, "url").to_string(),
                headers: BTreeMap::new(),
                command: text(mcp, "command").to_string(),
                args,
                env: BTreeMap::new(),
                cwd: text(mcp, "cwd").to_string(),
                timeout_seconds: mcp
                    .get("timeout_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            })
        }
        Err(error) => Err(error),
    }
}

async fn fetch_remote_custom_skill_package(
    conn: &str,
    service: &str,
) -> Result<(String, String, Vec<(String, Vec<u8>)>), String> {
    let pkg_path = format!("/api/tools/custom-skills/{}/package", encode_segment(service));
    match transport::request(conn, "GET", &pkg_path, None, None, false).await {
        Ok(data) => {
            let slug = text(&data, "slug").to_string();
            if slug.is_empty() {
                return Err("远程自定义 Skill 缺少目录标识".into());
            }
            let version = text(&data, "version").to_string();
            let raw_files = data
                .get("files")
                .and_then(Value::as_array)
                .ok_or_else(|| "远程自定义 Skill 包格式无效".to_string())?;
            if raw_files.len() > custom_skill::MAX_FILES_PER_SKILL {
                return Err("远程自定义 Skill 文件数超出限制".into());
            }
            let mut total_bytes: usize = 0;
            let mut out = Vec::with_capacity(raw_files.len());
            for item in raw_files {
                let rel = validate_relative_skill_path(text(item, "path"))?;
                let b64 = text(item, "contentBase64");
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|error| format!("解码 Skill 文件 {rel} 失败：{error}"))?;
                total_bytes = total_bytes.saturating_add(bytes.len());
                if total_bytes > custom_skill::MAX_UNPACKED_BYTES {
                    return Err("远程自定义 Skill 包体积超出限制".into());
                }
                out.push((rel, bytes));
            }
            if !out.iter().any(|(path, _)| path == "SKILL.md") {
                return Err("远程自定义 Skill 缺少 SKILL.md".into());
            }
            Ok((slug, version, out))
        }
        Err(error) if looks_like_not_found(&error) => {
            // 兼容旧版远端服务器：单文件 Markdown Skill 可从 install-info 回退获取。
            let info_path = format!("/api/tools/install-info?service={}", encode_segment(service));
            let info = transport::request(conn, "GET", &info_path, None, None, false).await?;
            let skill = info
                .get("skill")
                .ok_or_else(|| "未找到该自定义 Skill".to_string())?;
            let slug = text(skill, "slug").to_string();
            let version = text(skill, "version").to_string();
            let files: Vec<String> = skill
                .get("files")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let skill_md = skill
                .get("skill_md")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !slug.is_empty()
                && !skill_md.is_empty()
                && (files.is_empty() || (files.len() == 1 && files[0] == "SKILL.md"))
            {
                return Ok((slug, version, vec![("SKILL.md".into(), skill_md.as_bytes().to_vec())]));
            }
            Err(
                "当前远程服务器版本暂不支持把多文件自定义 Skill 下载到当前电脑，请先升级远程服务器或切换到「远程服务器」安装"
                    .into(),
            )
        }
        Err(error) => Err(error),
    }
}

async fn fetch_remote_builtin_timeout(conn: &str, service: &str) -> u64 {
    if service == tool_services::IMAGE_GENERATION_SERVICE_ID {
        return 120;
    }
    let path = format!("/api/tools/install-info?service={}", encode_segment(service));
    if let Ok(info) = transport::request(conn, "GET", &path, None, None, false).await {
        if let Some(secs) = info.get("timeout_seconds").and_then(Value::as_u64) {
            if secs > 0 {
                return secs;
            }
        }
    }
    tool_services::DEFAULT_TIMEOUTS
        .iter()
        .find(|(id, _)| *id == service)
        .map(|(_, secs)| *secs)
        .unwrap_or(30)
}

/// 统一处理 `/api/client-tools/*` 路由（仅在桌面远端模式下由 `commands::api_request` 拦截调用）。
pub async fn handle(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let (pathname, raw_query) = path.split_once('?').unwrap_or((path, ""));
    let query = parse_query(raw_query);
    let payload = body.cloned().unwrap_or_else(|| json!({}));

    match (method.to_ascii_uppercase().as_str(), pathname) {
        ("GET", "/api/client-tools/install-targets") => {
            let (_, conn, cred) = store::current(connection)?;
            if cred.is_none() {
                return Err("需要登录远端服务器".into());
            }
            let service = query.get("service").map(String::as_str).unwrap_or("").trim().to_string();
            let protocol = query.get("protocol").map(String::as_str).unwrap_or("").trim().to_string();
            if service.is_empty() {
                return Err("缺少工具服务标识".into());
            }
            if protocol != "skill" && protocol != "mcp" {
                return Err("该服务不支持这个协议".into());
            }

            if tool_services::is_builtin_service(&service) {
                let supported = match (service.as_str(), protocol.as_str()) {
                    (tool_services::WEB_SEARCH_SERVICE_ID, "skill" | "mcp") => true,
                    (tool_services::VISION_SERVICE_ID, "mcp") => true,
                    (tool_services::IMAGE_GENERATION_SERVICE_ID, "mcp") => true,
                    (tool_services::PLUGIN_BUILDER_SERVICE_ID, "skill") => true,
                    _ => false,
                };
                if !supported {
                    return Err("该服务不支持这个协议".into());
                }
                let pkg = tool_services::package_name(&service).to_string();
                let targets = run_blocking(move || {
                    Ok(if protocol == "skill" {
                        tool_services::skill_targets_for(&service, &pkg)
                    } else {
                        tool_services::mcp_targets_for(&pkg, None)
                    })
                })
                .await?;
                return Ok(json!({ "targets": targets }));
            }

            if custom_mcp::is_custom_mcp_id(&service) {
                if protocol != "mcp" {
                    return Err("该服务不支持这个协议".into());
                }
                let passed_pkg = query
                    .get("package_name")
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty());
                let passed_transport = query
                    .get("transport")
                    .and_then(|v| parse_transport(v));
                let (pkg, transport) = match (passed_pkg, passed_transport) {
                    (Some(pkg), Some(transport)) => (pkg, Some(transport)),
                    (Some(pkg), None) => (pkg, None),
                    _ => resolve_remote_custom_mcp_meta(&conn, &service).await?,
                };
                let targets = run_blocking(move || {
                    Ok(tool_services::mcp_targets_for(&pkg, transport))
                })
                .await?;
                return Ok(json!({ "targets": targets }));
            }

            if custom_skill::is_custom_skill_id(&service) {
                if protocol != "skill" {
                    return Err("该服务不支持这个协议".into());
                }
                let pkg = query
                    .get("package_name")
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        service
                            .strip_prefix(custom_skill::CUSTOM_SKILL_ID_PREFIX)
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                let targets = run_blocking(move || {
                    Ok(tool_services::skill_targets_for(&service, &pkg))
                })
                .await?;
                return Ok(json!({ "targets": targets }));
            }

            Err("未知的工具服务".into())
        }
        ("POST", "/api/client-tools/install-skill") => {
            let (_, conn, cred) = store::current(connection)?;
            if cred.is_none() {
                return Err("需要登录远端服务器".into());
            }
            let raw_service = text(&payload, "service_id");
            let service = if raw_service.is_empty() {
                tool_services::WEB_SEARCH_SERVICE_ID.to_string()
            } else {
                raw_service.to_string()
            };
            let clients = client_ids(&payload);
            if clients.is_empty() {
                return Err("请至少选择一个客户端".into());
            }

            if service == tool_services::PLUGIN_BUILDER_SERVICE_ID {
                let outcomes = run_blocking(move || {
                    Ok(tool_services::install_skill(&service, "", "", "", &clients))
                })
                .await?;
                return Ok(outcomes_json(outcomes));
            }

            if custom_skill::is_custom_skill_id(&service) {
                let (slug, version, mut files) =
                    fetch_remote_custom_skill_package(&conn, &service).await?;
                let marker = json!({
                    "managed_by": "agent2api",
                    "service_id": service,
                    "slug": slug,
                    "version": version,
                });
                files.push((
                    custom_skill::MANAGED_MARKER_FILE.into(),
                    format!("{}\n", serde_json::to_string_pretty(&marker).unwrap_or_default())
                        .into_bytes(),
                ));
                let outcomes = run_blocking(move || {
                    Ok(tool_services::install_skill_files(
                        &service, &slug, &files, true, &clients,
                    ))
                })
                .await?;
                return Ok(outcomes_json(outcomes));
            }

            if service != tool_services::WEB_SEARCH_SERVICE_ID {
                return Err("该服务不支持 Skill 安装".into());
            }
            let variant = text(&payload, "variant").to_string();
            if !tool_services::is_skill_variant(&variant) {
                return Err("Skill 运行时变体无效".into());
            }
            let (base_url, key) = resolve_remote_key(connection, text(&payload, "api_key_id")).await?;
            let outcomes = run_blocking(move || {
                Ok(tool_services::install_skill(
                    &service, &variant, &base_url, &key, &clients,
                ))
            })
            .await?;
            Ok(outcomes_json(outcomes))
        }
        ("POST", "/api/client-tools/install-mcp") => {
            let (_, conn, cred) = store::current(connection)?;
            if cred.is_none() {
                return Err("需要登录远端服务器".into());
            }
            let service = text(&payload, "service_id").to_string();
            let clients = client_ids(&payload);
            if clients.is_empty() {
                return Err("请至少选择一个客户端".into());
            }

            if custom_mcp::is_custom_mcp_id(&service) {
                let spec = fetch_remote_custom_mcp_spec(&conn, &service).await?;
                let outcomes = run_blocking(move || {
                    Ok(tool_services::install_custom_mcp_spec(&spec, &clients))
                })
                .await?;
                return Ok(outcomes_json(outcomes));
            }

            if !matches!(
                service.as_str(),
                tool_services::WEB_SEARCH_SERVICE_ID
                    | tool_services::VISION_SERVICE_ID
                    | tool_services::IMAGE_GENERATION_SERVICE_ID
            ) {
                return Err("未知的 MCP 工具服务".into());
            }
            let raw_mode = text(&payload, "mode");
            let mode = if raw_mode.is_empty() { "http" } else { raw_mode }.to_string();
            if mode != "http" && mode != "bridge" {
                return Err("接入方式必须是 http 或 bridge".into());
            }
            if mode == "bridge"
                && !matches!(
                    service.as_str(),
                    tool_services::VISION_SERVICE_ID | tool_services::IMAGE_GENERATION_SERVICE_ID
                )
            {
                return Err("该服务不支持本地桥接".into());
            }
            let image_options =
                if service == tool_services::IMAGE_GENERATION_SERVICE_ID && mode == "bridge" {
                    let reference_directories = match payload.get("reference_directories") {
                        None => Vec::new(),
                        Some(Value::Array(values)) if values.iter().all(Value::is_string) => values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect(),
                        _ => return Err("参考图目录必须是字符串数组".into()),
                    };
                    Some(ImageBridgeOptions {
                        output_directory: text(&payload, "output_directory").into(),
                        reference_directories,
                    })
                } else {
                    None
                };

            let (base_url, key) = resolve_remote_key(connection, text(&payload, "api_key_id")).await?;
            let timeout = fetch_remote_builtin_timeout(&conn, &service).await;
            let outcomes = run_blocking(move || {
                Ok(tool_services::install_builtin_mcp(
                    &service,
                    &mode,
                    &base_url,
                    &key,
                    timeout,
                    &clients,
                    image_options.as_ref(),
                ))
            })
            .await?;
            Ok(outcomes_json(outcomes))
        }
        ("POST", "/api/client-tools/uninstall-skill") => {
            let _ = store::current(connection)?;
            let raw_service = text(&payload, "service_id");
            let service = if raw_service.is_empty() {
                tool_services::WEB_SEARCH_SERVICE_ID.to_string()
            } else {
                raw_service.to_string()
            };
            let clients = client_ids(&payload);
            if clients.is_empty() {
                return Err("请至少选择一个客户端".into());
            }
            let pkg = if tool_services::is_builtin_service(&service) {
                tool_services::package_name(&service).to_string()
            } else if custom_skill::is_custom_skill_id(&service) {
                let passed = text(&payload, "package_name");
                if !passed.is_empty() {
                    passed.to_string()
                } else {
                    service
                        .strip_prefix(custom_skill::CUSTOM_SKILL_ID_PREFIX)
                        .unwrap_or("")
                        .to_string()
                }
            } else {
                return Err("该服务不支持 Skill 卸载".into());
            };
            if pkg.is_empty() {
                return Err("该服务不支持 Skill 卸载".into());
            }
            let outcomes = run_blocking(move || {
                Ok(tool_services::uninstall_skill_by_package(&service, &pkg, &clients))
            })
            .await?;
            Ok(outcomes_json(outcomes))
        }
        ("POST", "/api/client-tools/uninstall-mcp") => {
            let (_, conn, cred) = store::current(connection)?;
            if cred.is_none() {
                return Err("需要登录远端服务器".into());
            }
            let service = text(&payload, "service_id").to_string();
            let clients = client_ids(&payload);
            if clients.is_empty() {
                return Err("请至少选择一个客户端".into());
            }
            let name = if tool_services::is_builtin_service(&service) {
                tool_services::package_name(&service).to_string()
            } else if custom_mcp::is_custom_mcp_id(&service) {
                let passed = text(&payload, "package_name");
                if !passed.is_empty() {
                    passed.to_string()
                } else {
                    resolve_remote_custom_mcp_meta(&conn, &service).await?.0
                }
            } else {
                return Err("未知的工具服务".into());
            };
            if name.is_empty() {
                return Err("未知的工具服务".into());
            }
            let outcomes = run_blocking(move || {
                Ok(tool_services::uninstall_mcp_by_name(&name, &clients))
            })
            .await?;
            Ok(outcomes_json(outcomes))
        }
        _ => Err("不支持的本机工具安装接口".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_relative_skill_path_blocks_traversal_and_marker() {
        assert_eq!(validate_relative_skill_path("SKILL.md").unwrap(), "SKILL.md");
        assert_eq!(
            validate_relative_skill_path("references/guide.md").unwrap(),
            "references/guide.md"
        );
        assert!(validate_relative_skill_path("../escape.md").is_err());
        assert!(validate_relative_skill_path("a/../b.md").is_err());
        assert!(validate_relative_skill_path("/etc/passwd").is_err());
        assert!(validate_relative_skill_path("C:\\Windows\\win.ini").is_err());
        assert!(validate_relative_skill_path(custom_skill::MANAGED_MARKER_FILE).is_err());
    }
}
