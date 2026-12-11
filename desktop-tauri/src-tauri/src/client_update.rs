//! 桌面客户端自身更新（远端模式下不依赖本机网关与 SQLite 数据库）。
//!
//! 只访问 Agent2API 官网及官方 CDN，复用服务端同源的 URL 校验、版本比较、
//! 安装包挑选与 SHA-256 核验规则；下载落入受控的 `{config_dir}/updates`，
//! 安装执行交给既有 `crate::exit::run_installer`。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::Duration;

use agent2api_server::server::config::UpdateChannels;
use agent2api_server::server::core::proxies::{
    self, is_direct_config, is_rotate_config, is_system_proxy_config, normalize_account_proxy,
    resolve_account_proxy, ProxyResolution, ResolvedProxy, CLASH_MIXED_UID,
};
use agent2api_server::server::core::update::{
    api_base, asset_suffixes, assert_downloadable, compare_versions, installer_kind,
    installer_suffixes, is_prerelease_version, parse_digest, pick_installer, pick_listed_release,
    safe_file_name, set_desktop_shell, website, DEFAULT_REPO, MAX_INSTALLER_BYTES, SOURCE_REPO,
};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

const USER_AGENT: &str = "agent2api-desktop-client";
const INDEX_TTL_MS: i64 = 60 * 60 * 1000;
const DIGEST_TTL_MS: i64 = 30 * 60 * 1000;
const REQUEST_TIMEOUT_MS: u64 = 25_000;
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const RELEASE_LIST_PER_PAGE: u32 = 30;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ForceRule {
    minimum_version: Option<String>,
    target_version: Option<String>,
    message: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct ForceUpdate {
    stable: ForceRule,
    beta: ForceRule,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AppIndex {
    repo: String,
    force_update: ForceUpdate,
}

impl Default for AppIndex {
    fn default() -> Self {
        Self {
            repo: DEFAULT_REPO.to_string(),
            force_update: ForceUpdate::default(),
        }
    }
}

impl AppIndex {
    fn required(&self, current: &str) -> Option<Value> {
        let rule = if is_prerelease_version(current) {
            &self.force_update.beta
        } else {
            &self.force_update.stable
        };
        let minimum = rule.minimum_version.as_deref()?.trim();
        if compare_versions(current, minimum) != Some(-1) {
            return None;
        }
        let target = rule
            .target_version
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(minimum)
            .trim();
        if compare_versions(target, minimum).is_none_or(|order| order < 0) {
            return None;
        }
        Some(json!({
            "required": true,
            "minimumVersion": minimum,
            "targetVersion": target,
            "message": if rule.message.trim().is_empty() {
                "当前客户端版本过旧，请先完成更新。"
            } else {
                rule.message.trim()
            },
            "source": website::CDN_APP_INDEX_URL,
        }))
    }
}

#[derive(Clone, Debug)]
struct DownloadTask {
    active: bool,
    done: bool,
    canceled: bool,
    error: Option<String>,
    filename: String,
    path: Option<String>,
    received: u64,
    total: u64,
    preparing: bool,
}

impl DownloadTask {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("active".to_string(), Value::Bool(self.active));
        map.insert("done".to_string(), Value::Bool(self.done));
        map.insert("canceled".to_string(), Value::Bool(self.canceled));
        map.insert(
            "error".to_string(),
            self.error.clone().map(Value::String).unwrap_or(Value::Null),
        );
        map.insert("filename".to_string(), Value::String(self.filename.clone()));
        map.insert(
            "path".to_string(),
            self.path.clone().map(Value::String).unwrap_or(Value::Null),
        );
        map.insert("received".to_string(), Value::from(self.received));
        map.insert("total".to_string(), Value::from(self.total));
        map.insert("preparing".to_string(), Value::Bool(self.preparing));
        let percent = if self.total > 0 {
            ((self.received as f64 / self.total as f64 * 100.0).round() as i64).clamp(0, 100)
        } else {
            0
        };
        map.insert("percent".to_string(), Value::from(percent));
        Value::Object(map)
    }
}

struct TrustedDigest {
    sha256: String,
    size: u64,
    until: i64,
}

#[derive(Default)]
struct State {
    app_index: AppIndex,
    index_checked_at: i64,
    latest: Option<Value>,
    latest_channels: Option<UpdateChannels>,
    checked_at: i64,
    last_attempt_at: i64,
    last_error: Option<String>,
    checking: bool,
    task: Option<DownloadTask>,
    cancel_flag: Option<Arc<AtomicBool>>,
    digests: HashMap<String, TrustedDigest>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn current_channels(current_version: &str) -> UpdateChannels {
    if let Some(saved) = crate::remote::client_update_channels() {
        return UpdateChannels {
            stable: saved.stable || !saved.beta,
            beta: saved.beta,
        };
    }
    UpdateChannels {
        stable: true,
        beta: is_prerelease_version(current_version),
    }
}

fn encode_userinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn build_proxy_url(proxy: &ResolvedProxy) -> String {
    let auth = if proxy.username.is_empty() && proxy.password.is_empty() {
        String::new()
    } else {
        format!(
            "{}:{}@",
            encode_userinfo(&proxy.username),
            encode_userinfo(&proxy.password)
        )
    };
    let needs_brackets = proxy.host.contains(':') && !proxy.host.starts_with('[');
    let host = if needs_brackets {
        format!("[{}]", proxy.host)
    } else {
        proxy.host.clone()
    };
    let scheme = if proxy.protocol == "socks5" {
        "socks5h"
    } else {
        proxy.protocol.as_str()
    };
    format!("{scheme}://{auth}{host}:{}", proxy.port.unwrap_or(0))
}

fn build_http_client(
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8));
    if let Some(resolved) = proxy {
        let uri = build_proxy_url(resolved);
        let req_proxy = reqwest::Proxy::all(&uri)
            .map_err(|e| format!("代理地址无效（{}）：{e}", resolved.label))?;
        builder = builder.proxy(req_proxy);
    } else if !system_proxy {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("初始化网络客户端失败：{e}"))
}

fn http_clients() -> Result<Vec<reqwest::Client>, String> {
    if let Some(configured) = crate::remote::client_update_proxy() {
        if !is_system_proxy_config(Some(&configured)) {
            if is_direct_config(Some(&configured)) {
                return Ok(vec![build_http_client(None, false)?]);
            }
            let resolution = if configured.get("source").and_then(Value::as_str) == Some("pool") {
                let proxy_id = configured
                    .get("proxyId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if proxy_id.is_empty() {
                    return Err("指定的更新出口配置不完整".to_string());
                }
                Some(crate::remote::client_proxies::resolve_launch_proxy(
                    proxy_id, false,
                ))
            } else {
                resolve_account_proxy(Some(&configured))
            };
            return match resolution {
                Some(ProxyResolution::Resolved(proxy)) if proxy.port.is_some() => {
                    Ok(vec![build_http_client(Some(&proxy), false)?])
                }
                Some(ProxyResolution::Failed(reason)) => {
                    Err(format!("指定的更新出口不可用（{reason}）"))
                }
                _ => Err("指定的更新出口没有可用端口".to_string()),
            };
        }
    }

    let mut clients = vec![build_http_client(None, true)?];
    if !proxies::has_active_https_proxy() {
        if let Some(ProxyResolution::Resolved(proxy)) = resolve_account_proxy(Some(&json!({
            "source": "clash",
            "listenerUid": CLASH_MIXED_UID,
        }))) {
            if proxy.port.is_some() {
                if let Ok(client) = build_http_client(Some(&proxy), false) {
                    clients.push(client);
                }
            }
        }
    }
    Ok(clients)
}

async fn website_request(
    value: &str,
    headers: &[(&str, &str)],
    timeout_ms: Option<u64>,
) -> Result<reqwest::Response, String> {
    if !website::trusted_url(value) {
        return Err("更新只允许访问 Agent2API 官网".to_string());
    }
    let download = website::download_url(value);
    let valid: fn(&str) -> bool = if website::api_url(value) {
        website::api_url
    } else if download {
        website::download_url
    } else {
        website::trusted_url
    };
    let clients = http_clients()?;
    let mut last_error = "无法连接官网更新服务".to_string();
    for http in clients {
        let attempt = async {
            let mut target = url::Url::parse(value).map_err(|_| "官网更新地址无效".to_string())?;
            for _ in 0..10 {
                let mut builder = http
                    .get(target.clone())
                    .header(reqwest::header::USER_AGENT, USER_AGENT);
                if download {
                    builder = builder.header(reqwest::header::ACCEPT_ENCODING, "identity");
                }
                if let Some(ms) = timeout_ms {
                    builder = builder.timeout(Duration::from_millis(ms));
                }
                for (name, val) in headers {
                    builder = builder.header(*name, *val);
                }
                let response = tokio::time::timeout(Duration::from_secs(12), builder.send())
                    .await
                    .map_err(|_| "连接官网更新服务超时".to_string())?
                    .map_err(|e| format!("无法连接官网更新服务：{e}"))?;
                if !response.status().is_redirection() {
                    return Ok(response);
                }
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| "官网更新跳转缺少地址".to_string())?;
                let next = target
                    .join(location)
                    .map_err(|_| "官网更新跳转地址无效".to_string())?;
                if !valid(next.as_str()) {
                    return Err("官网更新请求跳转到未允许的地址".to_string());
                }
                target = next;
            }
            Err("官网更新跳转次数过多".to_string())
        };
        let outcome = tokio::time::timeout(
            Duration::from_millis(timeout_ms.unwrap_or(120_000)),
            attempt,
        )
        .await
        .unwrap_or_else(|_| Err("连接官网更新服务超时".to_string()));
        match outcome {
            Ok(resp) if !resp.status().is_server_error() => return Ok(resp),
            Ok(resp) => last_error = format!("官网更新服务返回 HTTP {}", resp.status().as_u16()),
            Err(err) => last_error = err,
        }
    }
    Err(last_error)
}

async fn fetch_json(url: &str, timeout_ms: u64) -> Result<(reqwest::StatusCode, Value), String> {
    if !website::api_url(url) {
        return Err("官网更新地址无效".to_string());
    }
    let response = website_request(url, &[("Accept", "application/json")], Some(timeout_ms)).await?;
    let status = response.status();
    if !status.is_success() {
        return Ok((status, Value::Null));
    }
    let bytes = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        if response
            .content_length()
            .is_some_and(|size| size > MAX_JSON_BYTES as u64)
        {
            return Err("官网更新信息过大".to_string());
        }
        let mut out = Vec::new();
        let mut resp = response;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| "读取官网更新信息失败".to_string())?
        {
            if out.len().saturating_add(chunk.len()) > MAX_JSON_BYTES {
                return Err("官网更新信息过大".to_string());
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    })
    .await
    .map_err(|_| "读取官网更新信息超时".to_string())??;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| "官网更新信息格式无效".to_string())?;
    Ok((status, value))
}

fn parse_app_index(value: &Value) -> Option<AppIndex> {
    if value.get("schema").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let index: AppIndex = serde_json::from_value(value.get("app")?.clone()).ok()?;
    let mut parts = index.repo.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    if ![owner, repo].iter().all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    }) {
        return None;
    }
    Some(index)
}

async fn resolve_app_index() -> AppIndex {
    let now = now_ms();
    {
        let guard = lock();
        if guard.index_checked_at != 0 && now.saturating_sub(guard.index_checked_at) < INDEX_TTL_MS
        {
            return guard.app_index.clone();
        }
    }
    let fallback = format!("{}/app.json", api_base());
    let fetched = match fetch_json(website::CDN_APP_INDEX_URL, 15_000).await {
        Ok((status, value)) if status.is_success() => Some(value),
        _ => fetch_json(&fallback, 15_000)
            .await
            .ok()
            .filter(|(status, _)| status.is_success())
            .map(|(_, value)| value),
    };
    let mut guard = lock();
    guard.index_checked_at = now;
    if let Some(parsed) = fetched.as_ref().and_then(parse_app_index) {
        guard.app_index = parsed;
    }
    guard.app_index.clone()
}

fn remember_release_digests(payload: &Value, repository: &str) {
    let Some(tag) = payload.get("tag_name").and_then(Value::as_str) else {
        return;
    };
    let Some(assets) = payload.get("assets").and_then(Value::as_array) else {
        return;
    };
    let now = now_ms();
    let mut guard = lock();
    guard.digests.retain(|_, digest| digest.until > now);
    for asset in assets {
        let Some(url) = asset.get("browser_download_url").and_then(Value::as_str) else {
            continue;
        };
        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
        if !website::installer_url(url, repository, tag, name) {
            continue;
        }
        let size = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
        if size == 0 || size > MAX_INSTALLER_BYTES {
            continue;
        }
        let Some(hash) = asset
            .get("digest")
            .and_then(Value::as_str)
            .and_then(parse_digest)
        else {
            continue;
        };
        guard.digests.insert(
            url.to_string(),
            TrustedDigest {
                sha256: hash,
                size,
                until: now + DIGEST_TTL_MS,
            },
        );
    }
}

fn cached_digest(url: &str) -> Option<(String, u64)> {
    let now = now_ms();
    lock()
        .digests
        .get(url)
        .filter(|d| d.until > now)
        .map(|d| (d.sha256.clone(), d.size))
}

async fn resolve_trusted_digest(url: &str) -> Option<(String, u64)> {
    if !website::download_url(url) {
        return None;
    }
    if let Some(found) = cached_digest(url) {
        return Some(found);
    }
    let parsed = url::Url::parse(url).ok()?;
    let parts: Vec<_> = parsed.path_segments()?.collect();
    let (repository, tag) = match parts.as_slice() {
        ["downloads", owner, repo, tag, _name] => (format!("{owner}/{repo}"), *tag),
        ["agent2api", "installers", owner, repo, tag, _hash, _name] => {
            (format!("{owner}/{repo}"), *tag)
        }
        _ => return None,
    };
    if let Ok((status, feed)) = fetch_json(website::CDN_RELEASES_URL, 15_000).await {
        if status.is_success()
            && feed.get("repository").and_then(Value::as_str) == Some(repository.as_str())
        {
            if let Some(list) = feed.get("releases").and_then(Value::as_array) {
                for release in list {
                    remember_release_digests(release, &repository);
                }
                if let Some(found) = cached_digest(url) {
                    return Some(found);
                }
            }
        }
    }
    let endpoint = format!("{}/repos/{repository}/releases/tags/{tag}", api_base());
    let (status, payload) = fetch_json(&endpoint, 15_000).await.ok()?;
    if !status.is_success() {
        return None;
    }
    remember_release_digests(&payload, &repository);
    cached_digest(url)
}

fn release_json(payload: &Value, repository: &str) -> Value {
    set_desktop_shell(true);
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let raw_tag = text("tag_name");
    let tag = raw_tag
        .strip_prefix('v')
        .or_else(|| raw_tag.strip_prefix('V'))
        .unwrap_or(&raw_tag)
        .to_string();
    let name = text("name");
    let page_url = text("html_url");
    let published_at = text("published_at");
    let assets = payload
        .get("assets")
        .and_then(Value::as_array)
        .map(|items| {
            Value::Array(
                items
                    .iter()
                    .filter(|asset| {
                        let Some(url) = asset.get("browser_download_url").and_then(Value::as_str)
                        else {
                            return false;
                        };
                        let file = asset.get("name").and_then(Value::as_str).unwrap_or("");
                        website::installer_url(url, repository, &raw_tag, file)
                    })
                    .cloned()
                    .collect(),
            )
        });
    let raw_assets = payload
        .get("assets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let kept = assets.as_ref().and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    json!({
        "tag": tag,
        "name": if name.is_empty() { raw_tag } else { name },
        "notes": text("body").chars().take(4000).collect::<String>(),
        "publishedAt": if published_at.is_empty() { text("created_at") } else { published_at },
        "pageUrl": website::release_page(&page_url),
        "prerelease": payload.get("prerelease").and_then(Value::as_bool) == Some(true)
            || is_prerelease_version(&tag),
        "asset": pick_installer(assets.as_ref()),
        "assetProbe": {
            "assetsTotal": raw_assets.len(),
            "suffixes": asset_suffixes(raw_assets),
            "filteredBySource": kept < raw_assets.len(),
        },
    })
}

async fn fetch_release(
    repository: &str,
    channels: UpdateChannels,
    required: Option<&Value>,
) -> Result<Option<Value>, String> {
    let target = required.and_then(|rule| rule["targetVersion"].as_str());
    if let Ok((status, feed)) = fetch_json(website::CDN_RELEASES_URL, REQUEST_TIMEOUT_MS).await {
        if status.is_success()
            && feed.get("repository").and_then(Value::as_str) == Some(repository)
            && feed.get("releases").is_some_and(Value::is_array)
        {
            let items = &feed["releases"];
            let picked = if let Some(target_ver) = target {
                items.as_array().and_then(|list| {
                    list.iter()
                        .find(|item| {
                            item["draft"] != true
                                && compare_versions(
                                    item["tag_name"].as_str().unwrap_or(""),
                                    target_ver,
                                ) == Some(0)
                        })
                        .cloned()
                })
            } else {
                pick_listed_release(items, channels).cloned()
            };
            if picked.is_some() || required.is_none() {
                if let Some(release) = picked.as_ref() {
                    remember_release_digests(release, repository);
                }
                return Ok(picked.map(|item| release_json(&item, repository)));
            }
        }
    }

    let url = if let Some(target_ver) = target {
        format!(
            "{}/repos/{repository}/releases/tags/v{}",
            api_base(),
            target_ver.trim_start_matches(['v', 'V'])
        )
    } else if channels.beta {
        format!(
            "{}/repos/{repository}/releases?per_page={RELEASE_LIST_PER_PAGE}",
            api_base()
        )
    } else {
        format!("{}/repos/{repository}/releases/latest", api_base())
    };
    let (status, payload) = fetch_json(&url, REQUEST_TIMEOUT_MS).await?;
    let code = status.as_u16();
    if code == 404 && required.is_some() {
        return Err("指定的强制更新版本暂不可用，请稍后重试".to_string());
    }
    if code == 404 {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(format!("官网更新服务返回 HTTP {code}"));
    }
    let valid = if channels.beta && target.is_none() {
        payload.is_array()
    } else {
        payload.get("tag_name").and_then(Value::as_str).is_some()
    };
    if !valid {
        return Err("官网更新信息格式无效".to_string());
    }
    let raw = if let Some(target_ver) = target {
        if payload["draft"] == true
            || compare_versions(payload["tag_name"].as_str().unwrap_or(""), target_ver) != Some(0)
        {
            return Err("索引指定的强制更新版本与发布信息不匹配".to_string());
        }
        Some(payload)
    } else if channels.beta {
        pick_listed_release(&payload, channels).cloned()
    } else {
        let prerelease = payload.get("prerelease").and_then(Value::as_bool) == Some(true)
            || is_prerelease_version(payload["tag_name"].as_str().unwrap_or(""));
        (payload["draft"] != true && channels.accepts(prerelease)).then_some(payload)
    };
    if let Some(release) = raw.as_ref() {
        remember_release_digests(release, repository);
    }
    Ok(raw.map(|item| release_json(&item, repository)))
}

fn build_snapshot(current_version: &str) -> Value {
    set_desktop_shell(true);
    let channels = current_channels(current_version);
    let guard = lock();
    let channel_current = guard.latest_channels == Some(channels);
    let force_update = guard.app_index.required(current_version);
    let latest = if channel_current || force_update.is_some() {
        guard.latest.clone()
    } else {
        None
    };
    let latest_tag = latest
        .as_ref()
        .and_then(|v| v.get("tag"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let comparison = if latest.is_some() && !current_version.is_empty() {
        compare_versions(latest_tag, current_version)
    } else {
        None
    };
    let asset = latest
        .as_ref()
        .and_then(|v| v.get("asset"))
        .filter(|v| v.get("url").and_then(Value::as_str).is_some_and(website::download_url))
        .cloned();
    let probe = latest.as_ref().and_then(|v| v.get("assetProbe"));
    let probe_field = |key: &str| {
        probe
            .and_then(|v| v.get(key))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let latest_text = |key: &str| match latest.as_ref().and_then(|v| v.get(key)) {
        Some(Value::String(text)) if !text.is_empty() => Value::String(text.clone()),
        _ => Value::Null,
    };
    let checked = guard.checked_at > 0 && channel_current;
    let channel_changed = guard.checked_at > 0 && !channel_current;

    json!({
        "updateCapability": {
            "deployment": "desktop",
            "mode": "desktop",
            "packageKind": "desktop",
            "installSupported": true,
            "reason": Value::Null,
        },
        "updateSource": "website",
        "forceUpdate": force_update,
        "currentVersion": current_version,
        "latestVersion": if latest_tag.is_empty() { Value::Null } else { Value::String(latest_tag.to_string()) },
        "hasUpdate": match comparison {
            Some(order) => Value::Bool(order > 0),
            None => Value::Null,
        },
        "comparison": match comparison {
            Some(order) if order > 0 => Value::String("newer".to_string()),
            Some(order) if order < 0 => Value::String("older".to_string()),
            Some(_) => Value::String("same".to_string()),
            None => Value::Null,
        },
        "releaseName": latest_text("name"),
        "notes": latest_text("notes"),
        "publishedAt": latest_text("publishedAt"),
        "pageUrl": website::release_page(
            latest.as_ref().and_then(|v| v["pageUrl"].as_str()).unwrap_or("")
        ),
        "prerelease": latest
            .as_ref()
            .and_then(|v| v.get("prerelease"))
            .and_then(Value::as_bool)
            == Some(true),
        "asset": asset.clone().unwrap_or(Value::Null),
        "assetProbe": {
            "assetsTotal": probe_field("assetsTotal"),
            "suffixes": probe_field("suffixes"),
            "filteredBySource": probe_field("filteredBySource"),
            "expectedSuffixes": installer_suffixes(),
            "expectedName": Value::Null,
        },
        "repository": guard.app_index.repo,
        "sourceRepository": SOURCE_REPO,
        "downloadSupported": asset.is_some(),
        "installerKind": installer_kind(),
        "downloadDir": crate::update::download_dir().to_string_lossy(),
        "channels": channels,
        "checked": checked,
        "channelChanged": channel_changed,
        "checkedAt": guard.checked_at,
        "lastAttemptAt": guard.last_attempt_at,
        "lastError": guard.last_error,
        "checking": guard.checking,
        "task": guard.task.as_ref().map(DownloadTask::to_json).unwrap_or(Value::Null),
    })
}

async fn run_download(target: url::Url, path: PathBuf, cancel: Arc<AtomicBool>) {
    let partial = path.with_file_name(format!(
        "{}.part",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let outcome = tokio::select! {
        res = download_verified(&target, &partial, &cancel) => res,
        _ = wait_cancel(&cancel) => Ok(0),
    };
    let canceled = cancel.load(Ordering::SeqCst);
    let outcome = if outcome.is_ok() && !canceled {
        match tokio::fs::rename(&partial, &path).await {
            Ok(()) => outcome,
            Err(err) => Err(format!("保存校验后的安装包失败：{err}")),
        }
    } else {
        outcome
    };
    if outcome.is_err() || canceled {
        let _ = tokio::fs::remove_file(&partial).await;
    }
    let mut guard = lock();
    if let Some(task) = guard.task.as_mut() {
        task.active = false;
        task.preparing = false;
        task.path = None;
        if !canceled {
            match outcome {
                Ok(size) => {
                    task.done = true;
                    task.received = size;
                    task.total = size;
                    task.path = Some(path.to_string_lossy().to_string());
                }
                Err(err) => task.error = Some(err),
            }
        }
    }
}

async fn wait_cancel(cancel: &AtomicBool) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

async fn download_verified(
    target: &url::Url,
    partial: &PathBuf,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    let (expected_sha, expected_size) = resolve_trusted_digest(target.as_str())
        .await
        .ok_or_else(|| "未取得官网安装包校验值，已拒绝下载，请重新检查更新".to_string())?;
    let response = website_request(target.as_str(), &[], Some(180_000)).await?;
    if !response.status().is_success() {
        return Err(format!(
            "下载安装包失败（HTTP {}）",
            response.status().as_u16()
        ));
    }
    if let Some(len) = response.content_length() {
        if len > MAX_INSTALLER_BYTES {
            return Err("安装包体积超出安全上限，已中止下载".to_string());
        }
    }
    {
        let mut guard = lock();
        if let Some(task) = guard.task.as_mut() {
            task.preparing = false;
            task.total = response.content_length().unwrap_or(expected_size);
        }
    }
    let mut file = tokio::fs::File::create(partial)
        .await
        .map_err(|e| format!("创建临时安装包文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(45), stream.next())
        .await
        .map_err(|_| "下载安装包超时".to_string())?
    {
        if cancel.load(Ordering::SeqCst) {
            return Ok(0);
        }
        let bytes = chunk.map_err(|e| format!("读取安装包数据失败：{e}"))?;
        received = received.saturating_add(bytes.len() as u64);
        if received > MAX_INSTALLER_BYTES || received > expected_size.saturating_add(1024 * 1024) {
            return Err("安装包大小与官方校验记录不一致，已中止下载".to_string());
        }
        hasher.update(&bytes);
        file.write_all(&bytes)
            .await
            .map_err(|e| format!("写入安装包文件失败：{e}"))?;
        let mut guard = lock();
        if let Some(task) = guard.task.as_mut() {
            task.received = received;
        }
    }
    file.flush()
        .await
        .map_err(|e| format!("刷新安装包文件失败：{e}"))?;
    if received != expected_size {
        return Err("安装包下载不完整，与官方大小不一致".to_string());
    }
    let actual_sha: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual_sha != expected_sha {
        return Err("安装包 SHA-256 校验未通过，已拒绝保存".to_string());
    }
    Ok(received)
}

/* ─── 定时自动检查循环（远端模式独立运行，不依赖本地 SQLite）─── */

fn schedule_notify() -> &'static Arc<Notify> {
    static NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
    NOTIFY.get_or_init(|| Arc::new(Notify::new()))
}

fn check_done_notify() -> &'static Notify {
    static DONE: OnceLock<Notify> = OnceLock::new();
    DONE.get_or_init(Notify::new)
}

struct CheckingGuard;

impl Drop for CheckingGuard {
    fn drop(&mut self) {
        let mut guard = lock();
        if guard.checking {
            guard.checking = false;
            drop(guard);
            check_done_notify().notify_waiters();
        }
    }
}

pub fn wake_scheduler() {
    schedule_notify().notify_one();
}

async fn run_check_inner(app: &AppHandle) -> Result<Value, String> {
    let current = app.package_info().version.to_string();
    let channels = current_channels(&current);
    let already_checking = {
        let mut guard = lock();
        if guard.checking {
            true
        } else {
            guard.checking = true;
            guard.last_attempt_at = now_ms();
            false
        }
    };
    if already_checking {
        let notified = check_done_notify().notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if lock().checking {
            let _ = tokio::time::timeout(Duration::from_secs(60), notified).await;
        }
        let last_error = lock().last_error.clone();
        let snap = build_snapshot(&current);
        if snap["checked"] != true {
            if let Some(err) = last_error {
                return Err(err);
            }
        }
        return Ok(snap);
    }
    let _checking_guard = CheckingGuard;
    let index = resolve_app_index().await;
    let required = index.required(&current);
    let outcome = fetch_release(&index.repo, channels, required.as_ref()).await;
    let err_out = {
        let mut guard = lock();
        guard.checking = false;
        match outcome {
            Ok(release) => {
                guard.latest = release;
                guard.latest_channels = Some(channels);
                guard.checked_at = now_ms();
                guard.last_error = None;
                None
            }
            Err(err) => {
                guard.last_error = Some(err.clone());
                Some(err)
            }
        }
    };
    check_done_notify().notify_waiters();
    let snap = build_snapshot(&current);
    let _ = app.emit("client-update-status", &snap);
    if let Some(err) = err_out {
        return Err(err);
    }
    Ok(snap)
}

/// 远端模式下的桌面客户端定时自动检查循环（遵循「更新设置 → 检查计划」配置）。
pub fn spawn_background_loop(app: AppHandle) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let notify = schedule_notify().clone();
    crate::desktop_runtime().spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        loop {
            let schedule = crate::remote::client_update_schedule();
            if !schedule.enabled {
                notify.notified().await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
            let interval_ms = (schedule.interval as i64).saturating_mul(60_000);
            let wait_ms = {
                let current = app.package_info().version.to_string();
                let channels = current_channels(&current);
                let guard = lock();
                let channel_dirty = guard.latest_channels != Some(channels);
                let last = guard.last_attempt_at;
                if last <= 0 || channel_dirty {
                    0
                } else {
                    let elapsed = now_ms().saturating_sub(last);
                    interval_ms.saturating_sub(elapsed).max(0)
                }
            };
            if wait_ms == 0 {
                let _ = run_check_inner(&app).await;
                let sleep_secs = crate::remote::client_update_schedule()
                    .interval
                    .saturating_mul(60)
                    .max(60);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(sleep_secs)) => {}
                    _ = notify.notified() => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            } else {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(wait_ms as u64)) => {}
                    _ = notify.notified() => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        }
    });
}

/* ─── Tauri Commands ─────────────────────────── */

#[tauri::command]
pub async fn client_update_status(app: AppHandle) -> Result<Value, String> {
    let current = app.package_info().version.to_string();
    Ok(build_snapshot(&current))
}

#[tauri::command]
pub async fn client_update_check(app: AppHandle) -> Result<Value, String> {
    run_check_inner(&app).await
}

#[tauri::command]
pub async fn client_update_get_channels(app: AppHandle) -> Result<Value, String> {
    let current = app.package_info().version.to_string();
    Ok(json!(current_channels(&current)))
}

#[tauri::command]
pub async fn client_update_set_channels(
    app: AppHandle,
    stable: Option<bool>,
    beta: Option<bool>,
) -> Result<Value, String> {
    let current = app.package_info().version.to_string();
    let prev = current_channels(&current);
    let saved = crate::remote::set_client_update_channels(
        stable.unwrap_or(prev.stable),
        beta.unwrap_or(prev.beta),
    )?;
    let channels = UpdateChannels {
        stable: saved.stable,
        beta: saved.beta,
    };
    {
        let mut guard = lock();
        if guard.latest_channels != Some(channels) {
            guard.latest = None;
            guard.latest_channels = None;
        }
    }
    wake_scheduler();
    Ok(json!({
        "stable": channels.stable,
        "beta": channels.beta,
        "saved": true,
    }))
}

#[tauri::command]
pub async fn client_update_get_schedule() -> Result<Value, String> {
    let schedule = crate::remote::client_update_schedule();
    Ok(json!({
        "enabled": schedule.enabled,
        "interval": schedule.interval,
    }))
}

#[tauri::command]
pub async fn client_update_set_schedule(
    enabled: Option<bool>,
    interval: Option<u64>,
) -> Result<Value, String> {
    if let Some(value) = interval {
        if !(crate::remote::CLIENT_UPDATE_MIN_INTERVAL..=crate::remote::CLIENT_UPDATE_MAX_INTERVAL)
            .contains(&value)
        {
            return Err(format!(
                "检查间隔必须是 {} ~ {} 分钟",
                crate::remote::CLIENT_UPDATE_MIN_INTERVAL,
                crate::remote::CLIENT_UPDATE_MAX_INTERVAL
            ));
        }
    }
    let saved = crate::remote::set_client_update_schedule(enabled, interval)?;
    wake_scheduler();
    Ok(json!({
        "enabled": saved.enabled,
        "interval": saved.interval,
        "saved": true,
    }))
}

#[tauri::command]
pub async fn client_update_get_proxy() -> Result<Value, String> {
    let current = crate::remote::client_update_proxy();
    let described = tokio::task::spawn_blocking(move || {
        crate::remote::client_proxies::describe_client_update_proxy(current.as_ref())
    })
    .await
    .map_err(|e| format!("读取更新代理设置失败：{e}"))?;
    Ok(json!({ "proxy": described }))
}

#[tauri::command]
pub async fn client_update_set_proxy(proxy: Option<Value>) -> Result<Value, String> {
    let raw = proxy.unwrap_or(Value::Null);
    let normalized = normalize_account_proxy(&raw).map_err(|error| error.message)?;
    if let Some(ref value) = normalized {
        if is_rotate_config(value) {
            return Err("更新出网线路不支持「轮询」档".to_string());
        }
    }
    let changed = crate::remote::client_update_proxy() != normalized;
    let saved = crate::remote::set_client_update_proxy(normalized)?;
    if changed {
        let mut guard = lock();
        guard.index_checked_at = 0;
        guard.last_error = None;
    }
    let described = tokio::task::spawn_blocking(move || {
        crate::remote::client_proxies::describe_client_update_proxy(saved.as_ref())
    })
    .await
    .map_err(|e| format!("读取更新代理设置失败：{e}"))?;
    Ok(json!({
        "proxy": described,
        "saved": true,
    }))
}

#[tauri::command]
pub async fn client_update_download(url: String, name: Option<String>) -> Result<Value, String> {
    let target = assert_downloadable(&url).map_err(|e| e.message)?;
    {
        let guard = lock();
        if let Some(task) = guard.task.as_ref().filter(|t| t.active) {
            return Ok(task.to_json());
        }
    }
    let fallback = target
        .path_segments()
        .and_then(|mut parts| parts.next_back())
        .unwrap_or("");
    let raw_name = name.as_deref().unwrap_or("");
    let filename = safe_file_name(if raw_name.is_empty() { fallback } else { raw_name });
    let dir = crate::update::download_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建下载目录失败：{e}"))?;
    let path = dir.join(&filename);
    let cancel = Arc::new(AtomicBool::new(false));
    let snapshot = {
        let mut guard = lock();
        if let Some(task) = guard.task.as_ref().filter(|t| t.active) {
            return Ok(task.to_json());
        }
        let task = DownloadTask {
            active: true,
            done: false,
            canceled: false,
            error: None,
            filename,
            path: None,
            received: 0,
            total: 0,
            preparing: true,
        };
        let snap = task.to_json();
        guard.task = Some(task);
        guard.cancel_flag = Some(cancel.clone());
        snap
    };
    tauri::async_runtime::spawn(async move {
        run_download(target, path, cancel).await;
    });
    Ok(snapshot)
}

#[tauri::command]
pub async fn client_update_progress() -> Result<Value, String> {
    Ok(lock()
        .task
        .as_ref()
        .map(DownloadTask::to_json)
        .unwrap_or(Value::Null))
}

#[tauri::command]
pub async fn client_update_cancel() -> Result<Value, String> {
    let flag = {
        let mut guard = lock();
        let Some(task) = guard.task.as_mut().filter(|t| t.active) else {
            return Ok(json!({ "canceled": false }));
        };
        task.canceled = true;
        guard.cancel_flag.clone()
    };
    if let Some(flag) = flag {
        flag.store(true, Ordering::SeqCst);
    }
    Ok(json!({ "canceled": true }))
}

#[tauri::command]
pub async fn client_run_installer(
    app: AppHandle,
    path: String,
    restart: Option<bool>,
    force: Option<bool>,
) -> Result<Value, String> {
    crate::exit::run_installer_with_options(app, path, restart, force.unwrap_or(false)).await
}
