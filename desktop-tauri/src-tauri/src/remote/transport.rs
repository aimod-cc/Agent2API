use super::store::{self, Credential};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue},
    Client, Method, Response,
};
use serde_json::{json, Value};
use std::{
    error::Error as StdError,
    io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// macOS 上 `EHOSTUNREACH`（No route to host）的系统错误码；macOS 15+ NECP 静默拦截局域网连接时会返回此错误。
const MACOS_EHOSTUNREACH: i32 = 65;

fn is_local_network_ipv4(ip: Ipv4Addr) -> bool {
    if ip.is_loopback() {
        return false;
    }
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    ip.is_private() || ip.is_link_local() || is_cgnat
}

fn is_local_network_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() {
        return false;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_local_network_ipv4(v4);
    }
    let first = ip.segments()[0];
    let is_ula = (first & 0xfe00) == 0xfc00;
    let is_link_local = (first & 0xffc0) == 0xfe80;
    is_ula || is_link_local
}

/// 判断目标地址是否指向局域网/内网主机（排除本机回环）。
pub(super) fn is_local_network_base(base: &str) -> bool {
    let Ok(url) = url::Url::parse(base) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Ipv4(ip)) => is_local_network_ipv4(ip),
        Some(url::Host::Ipv6(ip)) => is_local_network_ipv6(ip),
        Some(url::Host::Domain(raw)) => {
            let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
            if host.is_empty() || host == "localhost" {
                return false;
            }
            host.ends_with(".local")
                || host.ends_with(".lan")
                || host.ends_with(".home.arpa")
                || host.ends_with(".internal")
                || !host.contains('.')
        }
        None => false,
    }
}

fn is_host_unreachable_chain(err: &(dyn StdError + 'static), is_macos: bool) -> bool {
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(node) = cur {
        if let Some(io_err) = node.downcast_ref::<io::Error>() {
            if io_err.kind() == io::ErrorKind::HostUnreachable {
                return true;
            }
            if is_macos && io_err.raw_os_error() == Some(MACOS_EHOSTUNREACH) {
                return true;
            }
        }
        let lower = node.to_string().to_ascii_lowercase();
        if lower.contains("no route to host")
            || lower.contains("ehostunreach")
            || (is_macos && lower.contains("os error 65"))
        {
            return true;
        }
        cur = node.source();
    }
    false
}

fn format_connect_error_for_platform(
    base: &str,
    is_timeout: bool,
    host_unreachable: bool,
    is_macos: bool,
) -> String {
    if is_timeout {
        format!("等待服务器 {base} 响应超时")
    } else if is_macos && host_unreachable && is_local_network_base(base) {
        format!(
            "无法连接服务器 {base}，系统可能拦截了局域网访问。请前往「系统设置 → 隐私与安全性 → 本地网络」确认已允许 Agent2API；若开关已开启（例如覆盖升级后），请先关闭再重新打开后重试。"
        )
    } else {
        format!("无法连接服务器 {base}，请检查网络、端口或 HTTPS 证书。")
    }
}

/// 统一格式化远端连接失败提示；macOS 15+ 连接局域网遇到 NECP 拦截（EHOSTUNREACH / errno 65）时给出权限排查指引。
pub(super) fn format_connect_error(base: &str, err: &reqwest::Error) -> String {
    let is_macos = cfg!(target_os = "macos");
    let host_unreachable = !err.is_timeout() && is_host_unreachable_chain(err, is_macos);
    format_connect_error_for_platform(base, err.is_timeout(), host_unreachable, is_macos)
}

pub(super) fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .no_proxy()
                .gzip(true)
                .http2_adaptive_window(true)
                .tcp_keepalive(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(8))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}
pub(super) fn endpoint(base: &str, path: &str) -> Result<url::Url, String> {
    if !path.starts_with("/api/") && path != "/health" {
        return Err("不支持的服务器请求路径".into());
    }
    let url = url::Url::parse(&format!("{base}{path}")).map_err(|e| e.to_string())?;
    if !(url.path().starts_with("/api/") || url.path() == "/health") {
        return Err("不支持的服务器请求路径".into());
    }
    if url.path().starts_with("/api/plugins/desktop-")
        || url.path().starts_with("/api/client-agents")
        || url.path().starts_with("/api/client-tools")
        || url.path().starts_with("/api/client-proxies")
        || url.path().contains("/import-desktop")
        || matches!(url.path(), "/api/backup/export" | "/api/backup/import")
    {
        return Err("此操作仅适用于本机网关".into());
    }
    Ok(url)
}
async fn send(
    base: &str,
    path: &str,
    method: Method,
    headers: HeaderMap,
    body: Option<&Value>,
    timeout: u64,
) -> Result<Response, String> {
    let mut req = client()?
        .request(method, endpoint(base, path)?)
        .headers(headers)
        .header("accept", "application/json")
        .timeout(Duration::from_secs(timeout));
    if let Some(body) = body {
        req = req.json(body);
    }
    req.send()
        .await
        .map_err(|e| format_connect_error(base, &e))
}
pub(super) fn attach_entry(headers: &mut HeaderMap, entry_path: &str) -> Result<(), String> {
    let trimmed = entry_path.trim().trim_matches('/').trim();
    if !trimmed.is_empty() {
        headers.insert(
            HeaderName::from_static("x-panel-entry"),
            HeaderValue::from_str(trimmed).map_err(|_| "安全入口格式错误")?,
        );
    }
    Ok(())
}

pub(super) fn headers(c: &Credential) -> Result<HeaderMap, String> {
    let mut h = HeaderMap::new();
    let (key, value) = if !c.key.is_empty() {
        ("x-api-key", &c.key)
    } else {
        ("x-panel-token", &c.access)
    };
    h.insert(
        HeaderName::from_static(key),
        HeaderValue::from_str(value).map_err(|_| "登录凭证格式错误")?,
    );
    Ok(h)
}

pub(super) fn headers_with_entry(c: &Credential, entry_path: &str) -> Result<HeaderMap, String> {
    let mut h = headers(c)?;
    attach_entry(&mut h, entry_path)?;
    Ok(h)
}
pub(super) async fn json_body(mut response: Response) -> Result<Value, String> {
    let status = response.status();
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取服务器响应失败")? {
        if buf.len() + chunk.len() > 512 * 1024 {
            return Err("服务器登录或探测响应过大".into());
        }
        buf.extend_from_slice(&chunk);
    }
    let v: Value = serde_json::from_slice(&buf)
        .map_err(|_| format!("服务器未返回 Agent2API 数据（HTTP {status}）"))?;
    if !status.is_success() || v["success"] == false {
        return Err(v
            .pointer("/error/message")
            .or(v.get("error"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("HTTP {status}")));
    }
    Ok(v.get("data").cloned().unwrap_or(v))
}
pub async fn challenge(connection: Option<&str>) -> Result<Value, String> {
    let (p, _, _) = store::current(connection)?;
    let mut h = HeaderMap::new();
    attach_entry(&mut h, &p.entry_path)?;
    let value = json_body(
        send(
            &p.base,
            "/api/panel/captcha",
            Method::GET,
            h,
            None,
            10,
        )
        .await?,
    )
    .await?;
    store::check(connection)?;
    Ok(value)
}
/// 计算桌面客户端与远端服务端的版本兼容状态（由探活返回给界面做分级提示或拦截）。
pub(crate) fn evaluate_compatibility(
    client_version: &str,
    server_version: Option<&str>,
    min_client_version: Option<&str>,
) -> Value {
    use agent2api_server::server::core::update::{compare_versions, parse_version};

    let client = client_version.trim();
    let server = server_version.map(str::trim).filter(|v| !v.is_empty());
    let min_client = min_client_version.map(str::trim).filter(|v| !v.is_empty());

    let (status, severity) = if let Some(min) = min_client {
        if compare_versions(client, min) == Some(-1) {
            ("client_outdated_blocking", "block")
        } else {
            compare_pair(client, server, compare_versions, parse_version)
        }
    } else {
        compare_pair(client, server, compare_versions, parse_version)
    };

    json!({
        "clientVersion": client,
        "serverVersion": server,
        "minClientVersion": min_client,
        "status": status,
        "severity": severity,
    })
}

fn compare_pair(
    client: &str,
    server: Option<&str>,
    compare: fn(&str, &str) -> Option<i32>,
    parse: fn(&str) -> Option<[u64; 3]>,
) -> (&'static str, &'static str) {
    let Some(server) = server else {
        return ("unknown", "none");
    };
    let (Some(order), Some(c_core), Some(s_core)) =
        (compare(client, server), parse(client), parse(server))
    else {
        return ("unknown", "none");
    };
    if order == 0 {
        return ("compatible", "none");
    }
    let cross_minor = c_core[0] != s_core[0] || c_core[1] != s_core[1];
    if order < 0 {
        ("client_outdated", if cross_minor { "warn" } else { "info" })
    } else {
        ("server_outdated", if cross_minor { "warn" } else { "info" })
    }
}

pub async fn probe(raw: &str, raw_entry: &str) -> Result<Value, String> {
    let (base, entry_path) = store::parse_base_and_entry(raw, raw_entry)?;
    let started = Instant::now();
    let mut panel_headers = HeaderMap::new();
    attach_entry(&mut panel_headers, &entry_path)?;
    // 健康检查与面板状态并行发送并放宽到 12 秒，避免窄带宽或瞬时拥堵把正常远端误判为掉线。
    let (health_res, panel_res) = tokio::join!(
        send(&base, "/health", Method::GET, HeaderMap::new(), None, 12),
        send(&base, "/api/panel/status", Method::GET, panel_headers, None, 12),
    );
    let health = json_body(health_res?).await?;
    let latency = started.elapsed().as_millis().max(1) as u64;
    let panel_response = panel_res?;
    if panel_response.status().as_u16() == 404 {
        return Err(if entry_path.is_empty() {
            "服务器已连通，但管理入口返回 404。若服务器已启用登录安全入口，请填写安全入口路径后重试。".into()
        } else {
            "服务器已连通，但安全入口校验未通过（HTTP 404），请核对安全入口路径是否正确（区分大小写）。".into()
        });
    }
    let panel = json_body(panel_response).await?;
    if !health["status"].is_string() || !panel["registered"].is_boolean() {
        return Err("该地址不是兼容的 Agent2API 服务器".into());
    }
    let server_version = health
        .get("version")
        .or_else(|| panel.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let min_client_version = panel
        .get("minDesktopClientVersion")
        .or_else(|| health.get("minDesktopClientVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let compatibility =
        evaluate_compatibility(store::client_version(), server_version, min_client_version);
    Ok(json!({
        "latencyMs": latency,
        "version": server_version,
        "minClientVersion": min_client_version,
        "compatibility": compatibility,
        "panel": panel,
        "base": base,
        "entryPath": entry_path,
    }))
}
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
fn tokens(data: &Value, label: &str) -> Result<Credential, String> {
    let token = |name: &str| {
        data[name]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or("服务器未返回登录令牌")
    };
    Ok(Credential {
        label: label.into(),
        access: token("accessToken")?,
        refresh: token("refreshToken")?,
        expires_at: now() + data["expiresIn"].as_i64().unwrap_or(7200).clamp(1, 86400) * 1000,
        key: String::new(),
    })
}
static AUTH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn save(conn: &str, id: &str, c: Option<Credential>) -> Result<(), String> {
    store::change(|s| {
        s.check(Some(conn))?;
        s.credential(id, c)
    })
}
async fn token_request(base: &str, entry_path: &str, path: &str, body: &Value) -> Result<Value, String> {
    let mut h = HeaderMap::new();
    h.insert("x-panel-auth-mode", HeaderValue::from_static("body"));
    attach_entry(&mut h, entry_path)?;
    json_body(send(base, path, Method::POST, h, Some(body), 25).await?).await
}
pub async fn login(conn: &str, kind: &str, input: &Value) -> Result<(), String> {
    let _guard = AUTH.lock().await;
    let (p, _, _) = store::current(Some(conn))?;
    let c = match kind {
        "key" => {
            let key = input["key"].as_str().unwrap_or("").trim();
            if key.is_empty() {
                return Err("请输入网关 API Key".into());
            }
            let c = Credential {
                key: key.into(),
                label: format!(
                    "••••{}",
                    key.chars()
                        .rev()
                        .take(4.min(key.len() / 2))
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>()
                ),
                ..Default::default()
            };
            // 健康检查和公开模型清单不验证管理权限。必须实际调用受保护的管理接口。
            json_body(send(&p.base, "/api/cors", Method::GET, headers_with_entry(&c, &p.entry_path)?, None, 12).await?)
                .await?;
            c
        }
        "login" | "setup" => {
            let username = input["username"].as_str().unwrap_or("").trim();
            let body = json!({"username":username,"password":input["password"],"captcha":input["captcha"]});
            tokens(
                &token_request(&p.base, &p.entry_path, &format!("/api/panel/{kind}?auth-mode=body"), &body)
                    .await?,
                username,
            )?
        }
        "exchange" => tokens(
            &token_request(
                &p.base,
                &p.entry_path,
                "/api/panel/oauth/exchange?auth-mode=body",
                &json!({"ticket":input["ticket"]}),
            )
            .await?,
            input["label"].as_str().unwrap_or("OAuth"),
        )?,
        _ => return Err("未知登录方式".into()),
    };
    save(conn, &p.id, Some(c))
}
pub async fn oauth(conn: &str, input: &Value, poll: bool) -> Result<Value, String> {
    let (p, _, _) = store::current(Some(conn))?;
    let v = if poll {
        let state =
            url::form_urlencoded::byte_serialize(input["state"].as_str().unwrap_or("").as_bytes())
                .collect::<String>();
        let mut h = HeaderMap::new();
        attach_entry(&mut h, &p.entry_path)?;
        json_body(
            send(
                &p.base,
                &format!("/api/panel/oauth/poll?state={state}"),
                Method::GET,
                h,
                None,
                12,
            )
            .await?,
        )
        .await?
    } else {
        token_request(
            &p.base,
            &p.entry_path,
            "/api/panel/oauth/start-url",
            &json!({"origin":p.base,"provider":input["provider"]}),
        )
        .await?
    };
    store::check(Some(conn))?;
    Ok(v)
}
pub async fn logout(conn: &str) -> Result<(), String> {
    let _guard = AUTH.lock().await;
    let (p, _, c) = store::current(Some(conn))?;
    save(conn, &p.id, None)?;
    if let Some(c) = c.filter(|c| !c.refresh.is_empty()) {
        let mut h = headers_with_entry(&c, &p.entry_path)?;
        h.insert(
            "x-panel-refresh",
            HeaderValue::from_str(&c.refresh).map_err(|_| "登录凭证格式错误")?,
        );
        let _ = send(
            &p.base,
            "/api/panel/logout",
            Method::POST,
            h,
            Some(&json!({})),
            5,
        )
        .await;
    }
    Ok(())
}
pub(super) async fn credential(
    conn: &str,
    rejected: Option<&str>,
    force: bool,
) -> Result<Credential, String> {
    let _guard = AUTH.lock().await;
    let (p, _, c) = store::current(Some(conn))?;
    let c = c.ok_or("需要登录远端服务器")?;
    if !c.key.is_empty()
        || rejected.is_some_and(|s| s != c.access)
        || (!force && now() + 60_000 < c.expires_at)
    {
        return Ok(c);
    }
    let mut h = HeaderMap::new();
    h.insert("x-panel-auth-mode", HeaderValue::from_static("body"));
    attach_entry(&mut h, &p.entry_path)?;
    h.insert(
        "x-panel-refresh",
        HeaderValue::from_str(&c.refresh).map_err(|_| "登录凭证格式错误")?,
    );
    let res = send(
        &p.base,
        "/api/panel/refresh?auth-mode=body",
        Method::POST,
        h,
        Some(&json!({})),
        15,
    )
    .await?;
    if res.status().as_u16() == 401 {
        save(conn, &p.id, None)?;
        return Err("远端登录已过期，请重新登录".into());
    }
    let renewed = tokens(&json_body(res).await?, &c.label)?;
    save(conn, &p.id, Some(renewed.clone()))?;
    Ok(renewed)
}
pub async fn direct(conn: &str, base: &str, force: bool) -> Result<Value, String> {
    let (p, _, _) = store::current(Some(conn))?;
    if base != p.base {
        return Err("服务器地址已变化".into());
    }
    let h = headers_with_entry(&credential(conn, None, force).await?, &p.entry_path)?;
    Ok(Value::Object(
        h.iter()
            .map(|(k, v)| (k.to_string(), json!(v.to_str().unwrap_or(""))))
            .collect(),
    ))
}
fn desktop_client_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

pub(super) async fn desktop_launch_call(
    conn: &str,
    path: &str,
    body: &Value,
    timeout_secs: u64,
) -> Result<Value, String> {
    if !matches!(
        path,
        "/api/plugins/desktop-launch/remote-spec"
            | "/api/plugins/desktop-launch/remote-check"
            | "/api/plugins/desktop-launch/remote-prepare"
    ) {
        return Err("不支持的远端本机切号请求路径".into());
    }
    let (p, _, _) = store::current(Some(conn))?;
    let url = url::Url::parse(&format!("{}{path}", p.base)).map_err(|e| e.to_string())?;
    let mut c = credential(conn, None, false).await?;
    for attempt in 0..2 {
        store::check(Some(conn))?;
        let mut h = headers_with_entry(&c, &p.entry_path)?;
        h.insert(
            "x-agent2api-desktop-client",
            HeaderValue::from_static(desktop_client_platform()),
        );
        let res = client()?
            .request(Method::POST, url.clone())
            .headers(h)
            .header("accept", "application/json")
            .json(body)
            .timeout(Duration::from_secs(timeout_secs))
            .send()
            .await
            .map_err(|e| format_connect_error(&p.base, &e))?;
        let status = res.status().as_u16();
        let raw = res.text().await.map_err(|_| "读取服务器响应失败")?;
        store::check(Some(conn))?;
        if (status == 401 || status == 403) && attempt == 0 && c.key.is_empty() {
            let data: Value = serde_json::from_str(&raw).unwrap_or_default();
            let rejected = ["/error/type", "/error/code"].iter().any(|ptr| {
                matches!(
                    data.pointer(ptr).and_then(Value::as_str),
                    Some("panel_login_required" | "invalid_api_key" | "management_access_denied")
                )
            });
            if rejected {
                c = credential(conn, Some(&c.access), true).await?;
                continue;
            }
        }
        return crate::gateway::unwrap_envelope(&raw, status);
    }
    Err("远端登录已过期，请重新登录".into())
}

pub(super) async fn desktop_launch_server_call(
    conn: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let suffix = path
        .strip_prefix("/api/plugins/remote-desktop-launch/")
        .ok_or("不支持的远程服务器切号路径")?;
    let mapped_path = format!("/api/plugins/desktop-launch/{suffix}");
    let (route, _) = match mapped_path.split_once('?') {
        Some((route, query)) => (route, Some(query)),
        None => (mapped_path.as_str(), None),
    };
    let timeout_secs = match (method, route) {
        ("GET", "/api/plugins/desktop-launch/pending")
        | ("GET", "/api/plugins/desktop-launch/status")
        | ("POST", "/api/plugins/desktop-launch/cancel") => 20,
        ("POST", "/api/plugins/desktop-launch/settings")
        | ("PATCH", "/api/plugins/desktop-launch/settings")
        | ("POST", "/api/plugins/desktop-launch/recovery-prepare") => 30,
        ("POST", "/api/plugins/desktop-launch/prepare")
        | ("POST", "/api/plugins/desktop-launch/confirm")
        | ("POST", "/api/plugins/desktop-launch/retry-start")
        | ("POST", "/api/plugins/desktop-launch/restore") => 120,
        _ => return Err("不支持的远程服务器切号请求".into()),
    };
    let (p, _, _) = store::current(Some(conn))?;
    let url = url::Url::parse(&format!("{}{mapped_path}", p.base)).map_err(|e| e.to_string())?;
    if url.path() != route {
        return Err("不支持的远程服务器切号路径".into());
    }
    let http_method = Method::from_bytes(method.as_bytes()).map_err(|_| "无效的请求方式")?;
    let mut c = credential(conn, None, false).await?;
    for attempt in 0..2 {
        store::check(Some(conn))?;
        let mut h = headers_with_entry(&c, &p.entry_path)?;
        h.insert(
            "x-agent2api-desktop-client",
            HeaderValue::from_static(desktop_client_platform()),
        );
        let empty = json!({});
        let data = body.or_else(|| {
            matches!(http_method, Method::POST | Method::PUT | Method::PATCH).then_some(&empty)
        });
        let mut req = client()?
            .request(http_method.clone(), url.clone())
            .headers(h)
            .header("accept", "application/json")
            .timeout(Duration::from_secs(timeout_secs));
        if let Some(payload) = data {
            req = req.json(payload);
        }
        let res = req
            .send()
            .await
            .map_err(|e| format_connect_error(&p.base, &e))?;
        let status = res.status().as_u16();
        let raw = res.text().await.map_err(|_| "读取服务器响应失败")?;
        store::check(Some(conn))?;
        if (status == 401 || status == 403) && attempt == 0 && c.key.is_empty() {
            let data: Value = serde_json::from_str(&raw).unwrap_or_default();
            let rejected = ["/error/type", "/error/code"].iter().any(|ptr| {
                matches!(
                    data.pointer(ptr).and_then(Value::as_str),
                    Some("panel_login_required" | "invalid_api_key" | "management_access_denied")
                )
            });
            if rejected {
                c = credential(conn, Some(&c.access), true).await?;
                continue;
            }
        }
        return crate::gateway::unwrap_envelope(&raw, status);
    }
    Err("远端登录已过期，请重新登录".into())
}

pub async fn ensure_session(conn: &str) -> Result<(), String> {
    credential(conn, None, false).await.map(|_| ())
}

pub async fn request(
    conn: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    model_key: Option<&str>,
    text: bool,
) -> Result<Value, String> {
    request_inner(conn, method, path, body, model_key, text, None, true).await
}

pub async fn request_with_timeout(
    conn: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_secs: u64,
    allow_auth_replay: bool,
) -> Result<Value, String> {
    request_inner(
        conn,
        method,
        path,
        body,
        None,
        false,
        Some(timeout_secs),
        allow_auth_replay,
    )
    .await
}

pub(super) async fn check_auth(conn: &str) -> Result<Value, String> {
    request_inner(conn, "GET", "/api/cors", None, None, false, Some(12), true).await
}

async fn request_inner(
    conn: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    model_key: Option<&str>,
    text: bool,
    timeout_override: Option<u64>,
    allow_auth_replay: bool,
) -> Result<Value, String> {
    let (p, _, stored) = store::current(Some(conn))?;
    let url = endpoint(&p.base, path)?;
    let method = Method::from_bytes(method.as_bytes()).map_err(|_| "无效的请求方式")?;
    let mut c = if allow_auth_replay {
        credential(conn, None, false).await?
    } else {
        stored.ok_or("需要登录远端服务器")?
    };
    let timeout_secs = timeout_override.unwrap_or_else(|| {
        if url.path() == "/api/models/test" {
            let requested = body
                .and_then(|value| value.get("timeout_secs"))
                .and_then(|raw| {
                    raw.as_u64()
                        .or_else(|| raw.as_i64().and_then(|v| (v >= 0).then_some(v as u64)))
                        .or_else(|| raw.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                })
                .unwrap_or(180)
                .clamp(10, 600);
            requested + 15
        } else if url.path() == "/api/accounts/usage" {
            195
        } else if url.path() == "/api/session/login/callback" {
            130
        } else {
            60
        }
    });
    let max_attempts = if allow_auth_replay { 2 } else { 1 };
    for attempt in 0..max_attempts {
        store::check(Some(conn))?;
        let mut h = headers_with_entry(&c, &p.entry_path)?;
        if let Some(key) = model_key {
            if path != "/api/models/test" {
                return Err("此处不能指定模型 Key".into());
            }
            h.insert(
                "x-api-key",
                HeaderValue::from_str(key).map_err(|_| "无效的模型 Key")?,
            );
        }
        let empty = json!({});
        let data = body.or_else(|| {
            matches!(method, Method::POST | Method::PUT | Method::PATCH).then_some(&empty)
        });
        let res = send(
            &p.base,
            path,
            method.clone(),
            h,
            data,
            timeout_secs,
        )
        .await?;
        let status = res.status().as_u16();
        let raw = res.text().await.map_err(|_| "读取服务器响应失败")?;
        store::check(Some(conn))?;
        if allow_auth_replay && (status == 401 || status == 403) {
            let data: Value = serde_json::from_str(&raw).unwrap_or_default();
            let rejected = ["/error/type", "/error/code"].iter().any(|p| {
                matches!(
                    data.pointer(p).and_then(Value::as_str),
                    Some("panel_login_required" | "invalid_api_key" | "management_access_denied")
                )
            });
            if rejected && model_key.is_none() {
                if !c.key.is_empty() {
                    let _guard = AUTH.lock().await;
                    if store::current(Some(conn))?
                        .2
                        .is_some_and(|now| now.key == c.key)
                    {
                        save(conn, &p.id, None)?;
                    }
                } else if attempt == 0 {
                    c = credential(conn, Some(&c.access), true).await?;
                    if method == Method::GET {
                        continue;
                    }
                }
            }
        }
        if text && (200..300).contains(&status) {
            return Ok(Value::String(raw));
        }
        return crate::gateway::unwrap_envelope(&raw, status);
    }
    Err("远端登录已过期，请重新登录".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_classifies_blocking_minor_patch_and_equal_versions() {
        let block = evaluate_compatibility("3.5.9", Some("3.6.2"), Some("3.6.0"));
        assert_eq!(block["status"], "client_outdated_blocking");
        assert_eq!(block["severity"], "block");

        let minor_behind = evaluate_compatibility("3.6.2", Some("3.7.0"), Some("3.6.0"));
        assert_eq!(minor_behind["status"], "client_outdated");
        assert_eq!(minor_behind["severity"], "warn");

        let patch_behind = evaluate_compatibility("3.6.2-beta.2", Some("3.6.2-beta.3"), Some("3.6.0"));
        assert_eq!(patch_behind["status"], "client_outdated");
        assert_eq!(patch_behind["severity"], "info");

        let server_old = evaluate_compatibility("3.7.0", Some("3.6.2"), Some("3.6.0"));
        assert_eq!(server_old["status"], "server_outdated");
        assert_eq!(server_old["severity"], "warn");

        let equal = evaluate_compatibility("3.6.2", Some("3.6.2"), Some("3.6.0"));
        assert_eq!(equal["status"], "compatible");
        assert_eq!(equal["severity"], "none");

        let unknown = evaluate_compatibility("3.6.2", None, None);
        assert_eq!(unknown["status"], "unknown");
        assert_eq!(unknown["severity"], "none");
    }

    #[test]
    fn detects_local_network_bases_and_excludes_loopback_and_public_hosts() {
        assert!(is_local_network_base("http://192.168.1.20:3065"));
        assert!(is_local_network_base("http://10.0.0.8:3065"));
        assert!(is_local_network_base("http://172.16.4.9:3065"));
        assert!(is_local_network_base("http://169.254.1.2:3065"));
        assert!(is_local_network_base("http://100.64.0.12:3065"));
        assert!(is_local_network_base("http://[fd12:3456:789a::1]:3065"));
        assert!(is_local_network_base("http://[fe80::1]:3065"));
        assert!(is_local_network_base("http://mac-mini.local:3065"));
        assert!(is_local_network_base("http://gateway.lan:3065"));
        assert!(is_local_network_base("http://nas:3065"));

        assert!(!is_local_network_base("http://127.0.0.1:3065"));
        assert!(!is_local_network_base("http://localhost:3065"));
        assert!(!is_local_network_base("http://[::1]:3065"));
        assert!(!is_local_network_base("https://agent2api.dev"));
        assert!(!is_local_network_base("http://8.8.8.8:3065"));
    }

    #[test]
    fn detects_host_unreachable_io_error_chain_and_formats_macos_local_network_hint() {
        let unreachable_kind = io::Error::new(io::ErrorKind::HostUnreachable, "No route to host");
        assert!(is_host_unreachable_chain(&unreachable_kind, true));

        let macos_errno_65 = io::Error::from_raw_os_error(MACOS_EHOSTUNREACH);
        assert!(is_host_unreachable_chain(&macos_errno_65, true));
        assert!(!is_host_unreachable_chain(&macos_errno_65, false));

        let mac_lan_msg = format_connect_error_for_platform(
            "http://192.168.1.20:3065",
            false,
            true,
            true,
        );
        assert!(mac_lan_msg.starts_with("无法连接服务器 http://192.168.1.20:3065"));
        assert!(mac_lan_msg.contains("系统设置 → 隐私与安全性 → 本地网络"));

        // 公网地址、超时与非 macOS 均保持通用提示，不误导用户去检查本地网络权限
        let mac_public_msg = format_connect_error_for_platform(
            "https://example.com",
            false,
            true,
            true,
        );
        assert_eq!(
            mac_public_msg,
            "无法连接服务器 https://example.com，请检查网络、端口或 HTTPS 证书。"
        );

        let non_mac_lan_msg = format_connect_error_for_platform(
            "http://192.168.1.20:3065",
            false,
            true,
            false,
        );
        assert_eq!(
            non_mac_lan_msg,
            "无法连接服务器 http://192.168.1.20:3065，请检查网络、端口或 HTTPS 证书。"
        );

        let timeout_msg = format_connect_error_for_platform(
            "http://192.168.1.20:3065",
            true,
            true,
            true,
        );
        assert_eq!(timeout_msg, "等待服务器 http://192.168.1.20:3065 响应超时");
    }
}
