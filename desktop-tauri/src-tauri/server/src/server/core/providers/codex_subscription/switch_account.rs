//! Codex 订阅账号手动切号：将网关中指定账号的官方 OAuth 凭证写入 `~/.codex/auth.json`，
//! 支持备份与失败自动回滚、只读检测当前登录账号、网关接管共存提醒与一键切回官方模式、
//! 凭据存储模式（keyring/file）兼容处理、速度档位同步，以及桌面端先退后写、自动重启与账号代理注入。

pub mod desktop;
#[cfg(target_os = "macos")]
mod desktop_mac;
#[cfg(windows)]
mod desktop_win;
mod manifest;

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::plugin_host::wasm::desktop_launch::{self, proxy as launch_proxy};
use crate::server::core::proxies;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{account, credentials};
use desktop::{DetectedDesktopClient, LaunchPlan, ProxyInjectMode};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexAccountProxyState {
    pub supported: bool,
    pub configured: bool,
    pub enabled: bool,
    pub available: bool,
    pub direct: bool,
    pub label: String,
    pub address: String,
    pub error: Option<String>,
}

impl CodexAccountProxyState {
    fn from_launch_state(state: &launch_proxy::LaunchProxyState, direct: bool) -> Self {
        Self {
            supported: state.supported,
            configured: state.configured,
            enabled: state.enabled,
            available: state.available,
            direct,
            label: state.label.clone(),
            address: state.address.clone(),
            error: state.error.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexClientStatus {
    pub codex_home: String,
    pub auth_file_exists: bool,
    pub config_file_exists: bool,
    pub active_account_id: Option<String>,
    pub active_email: Option<String>,
    pub credentials_store: String,
    pub keyring_may_override: bool,
    pub gateway_takeover_active: bool,
    pub active_model_provider: Option<String>,
    pub current_service_tier: Option<String>,
    pub platform: String,
    pub desktop_client: DetectedDesktopClient,
    pub account_proxy: Option<CodexAccountProxyState>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchOptions {
    /// `"switch_only"`（仅切换凭证）或 `"switch_and_restart"`（切换并重启 Codex 桌面客户端）
    #[serde(default = "default_mode")]
    pub mode: String,
    /// 可选自定义 Codex 配置目录（留空则使用 `$CODEX_HOME` 或 `~/.codex`）
    #[serde(default)]
    pub codex_home: Option<String>,
    /// 可选同步写入 `config.toml` 的速度档位（`"default"` / `"priority"` / `"ultrafast"`；空或 null 不改）
    #[serde(default)]
    pub service_tier: Option<String>,
    /// 当检测到当前处于网关接管状态时，是否同时切回官方 ChatGPT 登录模式
    #[serde(default)]
    pub switch_to_official_auth: bool,
    /// 当 `cli_auth_credentials_store` 为 `keyring` / `auto` 时，是否切为 `"file"` 确保 `auth.json` 生效
    #[serde(default = "default_true")]
    pub ensure_file_store: bool,
    /// 重启桌面端时是否注入代理：
    /// - `Some(true)`：启用代理注入（跟随账号代理或指定 `proxy_id`）
    /// - `Some(false)`：明确不使用代理（显式直连：`--no-proxy-server` + 清空代理变量 + `NO_PROXY=*`）
    /// - `None`：账号配了代理时默认注入；未配代理时跟随系统默认网络
    #[serde(default)]
    pub use_proxy: Option<bool>,
    /// 可选指定网关代理池中的代理 ID（覆盖账号默认代理）
    #[serde(default)]
    pub proxy_id: Option<String>,
    /// 可选手动指定 Codex / ChatGPT 桌面端程序路径（兼容非商店发行版或自定义路径）
    #[serde(default)]
    pub desktop_executable: Option<String>,
    /// 可选附加给桌面端的启动参数（会自动剥离冲突的代理参数）
    #[serde(default)]
    pub launch_args: Option<String>,
}

fn default_mode() -> String {
    "switch_only".to_string()
}

fn default_true() -> bool {
    true
}

pub fn resolve_codex_home(override_dir: Option<&str>) -> Result<PathBuf, GatewayError> {
    if let Some(raw) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            let home = crate::server::core::system_info::home_dir();
            return Ok(home.join(rest));
        }
        return Ok(PathBuf::from(raw));
    }
    if let Ok(env_home) = std::env::var("CODEX_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    Ok(crate::server::core::system_info::home_dir().join(".codex"))
}

fn read_account_raw_proxy(store: &AccountStore, account_id: &str) -> Option<Value> {
    let trimmed = account_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    store
        .desktop_launch_origin(super::ID, trimmed)
        .ok()
        .map(|origin| origin.initial_proxy().clone())
}

fn evaluate_account_proxy(
    raw_proxy: &Value,
    supports_proxy_launch: bool,
    requested_use_proxy: Option<bool>,
) -> Result<(launch_proxy::LaunchProxyState, bool), GatewayError> {
    let direct = proxies::is_direct_config(Some(raw_proxy));
    let state = launch_proxy::prepare_state(supports_proxy_launch, raw_proxy, requested_use_proxy)
        .map_err(GatewayError::bad_request)?;
    Ok((state, direct))
}

fn resolve_proxy_injection(
    supports_proxy_launch: bool,
    raw_account_proxy: &Value,
    use_proxy: Option<bool>,
    proxy_id: Option<&str>,
) -> Result<(ProxyInjectMode, CodexAccountProxyState), GatewayError> {
    let explicit_pool_id = proxy_id.map(str::trim).filter(|s| !s.is_empty());

    if use_proxy == Some(false) {
        let (state, direct) = if let Some(pool_id) = explicit_pool_id {
            let synthetic = json!({ "source": "pool", "proxyId": pool_id });
            evaluate_account_proxy(&synthetic, supports_proxy_launch, Some(false))?
        } else {
            evaluate_account_proxy(raw_account_proxy, supports_proxy_launch, Some(false))?
        };
        return Ok((
            ProxyInjectMode::Direct,
            CodexAccountProxyState::from_launch_state(&state, direct),
        ));
    }

    if let Some(pool_id) = explicit_pool_id {
        if !supports_proxy_launch {
            return Err(GatewayError::bad_request(
                "当前平台暂不支持带代理启动 Codex 客户端",
            ));
        }
        let synthetic = json!({ "source": "pool", "proxyId": pool_id });
        let (state, direct) = evaluate_account_proxy(&synthetic, true, Some(true))?;
        let public = CodexAccountProxyState::from_launch_state(&state, direct);
        if !state.available {
            return Err(GatewayError::bad_request(
                state
                    .error
                    .unwrap_or_else(|| "所选代理不可用，无法带入客户端启动".to_string()),
            ));
        }
        let resolved = state.resolved.ok_or_else(|| {
            GatewayError::bad_request("所选代理不存在或未启用，请重新选择代理")
        })?;
        return Ok((
            ProxyInjectMode::Proxy {
                url: resolved.url,
                label: resolved.label,
                address: resolved.address,
            },
            public,
        ));
    }

    let (state, direct) =
        evaluate_account_proxy(raw_account_proxy, supports_proxy_launch, use_proxy)?;
    let public = CodexAccountProxyState::from_launch_state(&state, direct);

    if direct {
        return Ok((ProxyInjectMode::Direct, public));
    }
    if state.configured {
        if state.enabled && !state.available {
            return Err(GatewayError::bad_request(
                state
                    .error
                    .unwrap_or_else(|| "当前账号代理不支持带入客户端启动，请关闭代理开关或改用无认证 HTTP 代理".to_string()),
            ));
        }
        if let Some(resolved) = state.resolved {
            return Ok((
                ProxyInjectMode::Proxy {
                    url: resolved.url,
                    label: resolved.label,
                    address: resolved.address,
                },
                public,
            ));
        }
        return Ok((ProxyInjectMode::Direct, public));
    }

    Ok((ProxyInjectMode::Inherit, public))
}

/// 只读检测本机 Codex 客户端状态、当前激活账号、桌面端安装状态及账号代理可用性
/// （绝不自动导入、绝不透出令牌）。
pub fn inspect_status(
    store: Option<&AccountStore>,
    codex_home_override: Option<&str>,
    account_id: Option<&str>,
    desktop_executable: Option<&str>,
) -> Result<CodexClientStatus, GatewayError> {
    let codex_home = resolve_codex_home(codex_home_override)?;
    let auth_path = codex_home.join("auth.json");
    let config_path = codex_home.join("config.toml");

    let auth_file_exists = auth_path.is_file();
    let config_file_exists = config_path.is_file();

    let (active_account_id, active_email) = if auth_file_exists {
        read_active_identity_readonly(&auth_path)
    } else {
        (None, None)
    };

    let mut credentials_store = "auto".to_string();
    let mut gateway_takeover_active = false;
    let mut active_model_provider = None;
    let mut current_service_tier = None;

    if config_file_exists {
        if let Ok(raw) = fs::read_to_string(&config_path) {
            if let Ok(doc) = raw.parse::<toml::Table>() {
                if let Some(store_val) = doc
                    .get("cli_auth_credentials_store")
                    .and_then(toml::Value::as_str)
                {
                    credentials_store = store_val.trim().to_ascii_lowercase();
                }
                let profile_name = doc
                    .get("profile")
                    .and_then(toml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let active_table = profile_name
                    .and_then(|name| doc.get("profiles")?.as_table()?.get(name)?.as_table());

                let provider = active_table
                    .and_then(|t| t.get("model_provider").and_then(toml::Value::as_str))
                    .or_else(|| doc.get("model_provider").and_then(toml::Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                active_model_provider = provider.clone();

                let tier = active_table
                    .and_then(|t| t.get("service_tier").and_then(toml::Value::as_str))
                    .or_else(|| doc.get("service_tier").and_then(toml::Value::as_str))
                    .and_then(crate::server::core::service_tier::normalize)
                    .map(str::to_string);
                current_service_tier = tier;

                if let Some(prov_id) = provider.as_deref() {
                    if let Some(prov_entry) = doc
                        .get("model_providers")
                        .and_then(toml::Value::as_table)
                        .and_then(|t| t.get(prov_id))
                        .and_then(toml::Value::as_table)
                    {
                        if prov_entry
                            .get("requires_openai_auth")
                            .and_then(toml::Value::as_bool)
                            == Some(false)
                        {
                            gateway_takeover_active = true;
                        }
                    }
                }
            }
        }
    }

    let keyring_may_override = matches!(credentials_store.as_str(), "keyring" | "auto");
    let desktop_client = desktop::inspect_desktop_client(desktop_executable);

    let account_proxy = match (store, account_id.map(str::trim).filter(|s| !s.is_empty())) {
        (Some(store), Some(id)) => {
            if let Some(raw_proxy) = read_account_raw_proxy(store, id) {
                evaluate_account_proxy(&raw_proxy, desktop_client.supports_proxy_launch, None)
                    .ok()
                    .map(|(state, direct)| CodexAccountProxyState::from_launch_state(&state, direct))
            } else {
                None
            }
        }
        _ => None,
    };

    Ok(CodexClientStatus {
        codex_home: codex_home.to_string_lossy().to_string(),
        auth_file_exists,
        config_file_exists,
        active_account_id,
        active_email,
        credentials_store,
        keyring_may_override,
        gateway_takeover_active,
        active_model_provider,
        current_service_tier,
        platform: desktop::platform_name().to_string(),
        desktop_client,
        account_proxy,
    })
}

fn read_active_identity_readonly(auth_path: &Path) -> (Option<String>, Option<String>) {
    let Ok(text) = fs::read_to_string(auth_path) else {
        return (None, None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return (None, None);
    };
    let account_id = val
        .pointer("/tokens/account_id")
        .or_else(|| val.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let id_token = val
        .pointer("/tokens/id_token")
        .or_else(|| val.get("id_token"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let access_token = val
        .pointer("/tokens/access_token")
        .or_else(|| val.get("access_token"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let email = account::jwt_claims(id_token)
        .or_else(|| account::jwt_claims(access_token))
        .and_then(|claims| {
            claims
                .get("email")
                .or_else(|| claims.pointer("/https:~1~1api.openai.com~1profile/email"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    (account_id, email)
}

fn build_official_auth_json(tokens: &account::Tokens) -> Value {
    let now_rfc3339 = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut tok_obj = serde_json::Map::new();
    if !tokens.id_token.is_empty() {
        tok_obj.insert("id_token".into(), json!(tokens.id_token));
    }
    tok_obj.insert("access_token".into(), json!(tokens.access));
    if !tokens.refresh.is_empty() {
        tok_obj.insert("refresh_token".into(), json!(tokens.refresh));
    }
    if !tokens.account_id.is_empty() {
        tok_obj.insert("account_id".into(), json!(tokens.account_id));
    }
    json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": Value::Null,
        "tokens": Value::Object(tok_obj),
        "last_refresh": now_rfc3339,
    })
}

fn write_file_atomic(path: &Path, bytes: &[u8], restrictive_perm: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = path.with_extension("tmp.agent2api");
    fs::write(&tmp, bytes).map_err(|e| format!("写入临时文件失败：{e}"))?;
    #[cfg(unix)]
    if restrictive_perm {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = restrictive_perm;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换目标文件失败：{e}")
    })
}

fn update_config_toml(
    existing_raw: Option<&str>,
    options: &SwitchOptions,
    warnings: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let mut doc: toml::Table = match existing_raw {
        Some(text) if !text.trim().is_empty() => text
            .parse::<toml::Table>()
            .map_err(|e| format!("解析 config.toml 失败：{e}"))?,
        _ => toml::Table::new(),
    };
    let mut changed = false;

    if options.ensure_file_store {
        let cur = doc
            .get("cli_auth_credentials_store")
            .and_then(toml::Value::as_str)
            .unwrap_or("auto");
        if !cur.eq_ignore_ascii_case("file") {
            doc.insert(
                "cli_auth_credentials_store".to_string(),
                toml::Value::String("file".to_string()),
            );
            changed = true;
        }
    }

    if options.switch_to_official_auth {
        if doc.remove("model_provider").is_some() {
            changed = true;
        }
        if doc.remove("model_catalog_json").is_some() {
            changed = true;
        }
        if let Some(profile_name) = doc
            .get("profile")
            .and_then(toml::Value::as_str)
            .map(str::to_string)
        {
            if let Some(prof) = doc
                .get_mut("profiles")
                .and_then(toml::Value::as_table_mut)
                .and_then(|t| t.get_mut(&profile_name))
                .and_then(toml::Value::as_table_mut)
            {
                if prof.remove("model_provider").is_some() {
                    changed = true;
                }
                if prof.remove("model_catalog_json").is_some() {
                    changed = true;
                }
            }
        }
    }

    if let Some(raw_tier) = options
        .service_tier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(norm) = crate::server::core::service_tier::normalize(raw_tier) {
            let toml_tier = match norm {
                "priority" => "priority",
                "ultrafast" => "ultrafast",
                _ => "default",
            };
            doc.insert(
                "service_tier".to_string(),
                toml::Value::String(toml_tier.to_string()),
            );
            if matches!(norm, "priority" | "ultrafast") {
                let features = doc
                    .entry("features".to_string())
                    .or_insert_with(|| toml::Value::Table(toml::Table::new()));
                if let Some(ft) = features.as_table_mut() {
                    ft.insert("fast_mode".to_string(), toml::Value::Boolean(true));
                }
            }
            changed = true;
        } else {
            warnings.push(format!("忽略了无法识别的速度档位：{raw_tier}"));
        }
    }

    if !changed {
        return Ok(None);
    }
    toml::to_string_pretty(&doc)
        .map(Some)
        .map_err(|e| format!("序列化 config.toml 失败：{e}"))
}

pub async fn execute(
    store: &AccountStore,
    account_id: &str,
    options: SwitchOptions,
) -> Result<Value, GatewayError> {
    let initial = account::snapshot(store, account_id)?;
    if initial.secret.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
        return Err(GatewayError::with_status(
            409,
            "该 Codex 账号需要重新登录，无法切号",
        ));
    }

    // 切号前先走单飞续期（若无 refresh_token 但 access_token 仍在有效期内，ensure 会直接放行）。
    credentials::ensure(store, &initial.id, false).await?;
    let snapshot = account::snapshot(store, &initial.id)?;
    if snapshot.tokens.access.is_empty() {
        return Err(GatewayError::with_status(
            409,
            "该 Codex 账号缺少可用访问令牌，无法切号",
        ));
    }

    let codex_home = resolve_codex_home(options.codex_home.as_deref())?;
    let has_custom_codex_home = options
        .codex_home
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let restart_requested = options.mode.eq_ignore_ascii_case("switch_and_restart");

    let extra_args = if restart_requested {
        match options.launch_args.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                desktop_launch::local::parse_args(raw).map_err(GatewayError::bad_request)?
            }
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };

    // 切号重启前先校验客户端目标与代理可用性，避免代理不可用却已强关客户端。
    let mut desktop_target: Option<desktop::DesktopTarget> = None;
    let mut proxy_mode = ProxyInjectMode::Inherit;
    if restart_requested {
        let custom_exe = options.desktop_executable.clone();
        desktop_target = crate::server::core::blocking::run(move || {
            desktop::resolve_target(custom_exe.as_deref())
        })
        .await
        .map_err(|_| GatewayError::with_status(500, "探测 Codex 桌面端失败"))?
        .map_err(GatewayError::bad_request)?;

        let supports_proxy_launch = cfg!(any(windows, target_os = "macos"));
        let raw_proxy = read_account_raw_proxy(store, &snapshot.id).unwrap_or(Value::Null);
        let (resolved_mode, _) = resolve_proxy_injection(
            supports_proxy_launch,
            &raw_proxy,
            options.use_proxy,
            options.proxy_id.as_deref(),
        )?;
        proxy_mode = resolved_mode;

        // 严格保证「客户端完全退出后再写入 auth.json / config.toml」，防止旧进程退出回写旧登录态。
        if let Some(target_for_close) = desktop_target.clone() {
            crate::server::core::blocking::run(move || desktop::close_target(&target_for_close))
                .await
                .map_err(|_| GatewayError::with_status(500, "关闭 Codex 桌面端任务中断"))?
                .map_err(|msg| GatewayError::with_status(409, msg))?;
        }
    }

    let auth_path = codex_home.join("auth.json");
    let config_path = codex_home.join("config.toml");

    // 切号前备份现有文件，确保任意写入异常可回滚。
    let prev_auth = fs::read(&auth_path).ok();
    let prev_config = fs::read(&config_path).ok();
    let prev_config_str = prev_config
        .as_ref()
        .and_then(|bytes| String::from_utf8(bytes.clone()).ok());

    let auth_doc = build_official_auth_json(&snapshot.tokens);
    let auth_bytes = serde_json::to_vec_pretty(&auth_doc)
        .map_err(|_| GatewayError::with_status(500, "序列化 auth.json 失败"))?;

    let mut warnings = Vec::new();
    let next_config_str = update_config_toml(prev_config_str.as_deref(), &options, &mut warnings)
        .map_err(|msg| GatewayError::with_status(500, msg))?;

    if let Err(err) = write_file_atomic(&auth_path, &auth_bytes, true) {
        return Err(GatewayError::with_status(
            500,
            format!("写入 Codex auth.json 失败：{err}"),
        ));
    }

    if let Some(next_cfg) = next_config_str {
        if let Err(err) = write_file_atomic(&config_path, next_cfg.as_bytes(), false) {
            if let Some(old_auth) = prev_auth {
                let _ = fs::write(&auth_path, old_auth);
            } else {
                let _ = fs::remove_file(&auth_path);
            }
            return Err(GatewayError::with_status(
                500,
                format!("更新 config.toml 失败（已回滚原登录态）：{err}"),
            ));
        }
    }

    let mut restarted = false;
    let mut launch_method: Option<&'static str> = None;
    if restart_requested {
        if let Some(target_for_launch) = desktop_target {
            let plan = LaunchPlan {
                proxy: proxy_mode.clone(),
                codex_home_override: has_custom_codex_home.then(|| codex_home.clone()),
                extra_args,
            };
            match crate::server::core::blocking::run(move || {
                desktop::launch_target(&target_for_launch, &plan)
            })
            .await
            {
                Ok(Ok(outcome)) => {
                    restarted = true;
                    launch_method = Some(outcome.method);
                    if let Some(note) = outcome.note {
                        warnings.push(note);
                    }
                }
                Ok(Err(msg)) => {
                    warnings.push(msg);
                }
                Err(_) => {
                    warnings.push("重启 Codex 桌面端任务中断，请手动打开客户端".to_string());
                }
            }
        } else if cfg!(any(windows, target_os = "macos")) {
            warnings.push(
                "未检测到本机 Codex 桌面端，已完成凭证切换；请手动启动或在弹窗中指定程序路径"
                    .to_string(),
            );
        } else {
            warnings.push("当前平台请手动重启 Codex 客户端以加载新凭证".to_string());
        }
    }

    let chromium_args_only = launch_method == Some("app_activation_manager");
    let proxy_applied = if restart_requested {
        match &proxy_mode {
            ProxyInjectMode::Proxy { label, address, .. } => Some(json!({
                "mode": "proxy",
                "label": label,
                "address": address,
                "envInjected": !chromium_args_only,
                "chromiumArgsOnly": chromium_args_only,
            })),
            ProxyInjectMode::Direct => Some(json!({
                "mode": "direct",
                "label": "",
                "address": "",
                "envInjected": !chromium_args_only,
                "chromiumArgsOnly": chromium_args_only,
            })),
            ProxyInjectMode::Inherit => Some(json!({
                "mode": "inherit",
                "label": "",
                "address": "",
            })),
        }
    } else {
        None
    };

    let proxy_log_suffix = match &proxy_mode {
        ProxyInjectMode::Proxy { address, .. } if restarted && chromium_args_only => {
            format!("，代理：{address}（仅 Chromium 参数）")
        }
        ProxyInjectMode::Proxy { address, .. } if restarted => format!("，代理：{address}"),
        ProxyInjectMode::Direct if restarted && chromium_args_only => {
            "，代理：直连（仅 Chromium 参数）".to_string()
        }
        ProxyInjectMode::Direct if restarted => "，代理：直连".to_string(),
        _ => String::new(),
    };
    logging::log(
        "[Codex]",
        &format!(
            "🔄 已将本机 Codex 登录态切换至账号 {}（目录：{}，模式：{}，已重启：{}{}）",
            snapshot.id,
            codex_home.display(),
            options.mode,
            restarted,
            proxy_log_suffix
        ),
    );

    let store_clone = store.clone();
    let codex_home_opt = options.codex_home.clone();
    let desktop_exe_opt = options.desktop_executable.clone();
    let account_id_str = snapshot.id.clone();
    let status_after = crate::server::core::blocking::run(move || {
        inspect_status(
            Some(&store_clone),
            codex_home_opt.as_deref(),
            Some(&account_id_str),
            desktop_exe_opt.as_deref(),
        )
    })
    .await
    .ok()
    .and_then(Result::ok);

    Ok(json!({
        "ok": true,
        "accountId": snapshot.id,
        "codexHome": codex_home.to_string_lossy(),
        "mode": options.mode,
        "restarted": restarted,
        "launchMethod": launch_method,
        "proxyApplied": proxy_applied,
        "warnings": warnings,
        "status": status_after,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_proxy_injection_matches_agy_constraints() {
        let http_proxy = json!({
            "source": "custom",
            "protocol": "http",
            "host": "127.0.0.1",
            "port": 7890
        });
        let (mode, state) = resolve_proxy_injection(true, &http_proxy, None, None)
            .expect("unauthenticated http proxy should succeed");
        assert_eq!(mode.kind_name(), "proxy");
        assert!(state.configured && state.available && state.enabled);

        let (direct_mode, direct_state) =
            resolve_proxy_injection(true, &http_proxy, Some(false), None)
                .expect("disabling proxy should select direct");
        assert_eq!(direct_mode, ProxyInjectMode::Direct);
        assert!(!direct_state.enabled);

        let auth_proxy = json!({
            "source": "custom",
            "protocol": "http",
            "host": "127.0.0.1",
            "port": 7890,
            "username": "u",
            "password": "p"
        });
        let err = resolve_proxy_injection(true, &auth_proxy, Some(true), None)
            .expect_err("auth proxy should be rejected when enabled");
        assert!(err.message.contains("账号密码"));

        let (bypass_auth, _) = resolve_proxy_injection(true, &auth_proxy, Some(false), None)
            .expect("auth proxy should succeed when switch is off");
        assert_eq!(bypass_auth, ProxyInjectMode::Direct);

        let chain_proxy = json!({
            "source": "custom",
            "protocol": "http",
            "host": "127.0.0.1",
            "port": 7890,
            "nonDirect": true
        });
        let err = resolve_proxy_injection(true, &chain_proxy, None, None)
            .expect_err("nonDirect chain proxy should be rejected");
        assert!(err.message.contains("链式代理"));

        let socks_proxy = json!({
            "source": "custom",
            "protocol": "socks5",
            "host": "127.0.0.1",
            "port": 1080
        });
        let err = resolve_proxy_injection(true, &socks_proxy, None, None)
            .expect_err("socks5 proxy should be rejected when enabled");
        assert!(err.message.contains("SOCKS5"));

        let rotate_proxy = json!({ "source": "rotate", "proxyIds": ["a", "b"] });
        let err = resolve_proxy_injection(true, &rotate_proxy, None, None)
            .expect_err("rotate proxy should be rejected");
        assert!(err.message.contains("轮询代理"));

        let explicit_direct = json!({ "source": "direct" });
        let (mode, state) = resolve_proxy_injection(true, &explicit_direct, None, None)
            .expect("direct config should map to direct");
        assert_eq!(mode, ProxyInjectMode::Direct);
        assert!(state.direct);

        let (inherit_mode, inherit_state) =
            resolve_proxy_injection(true, &Value::Null, None, None)
                .expect("unset proxy should inherit system");
        assert_eq!(inherit_mode, ProxyInjectMode::Inherit);
        assert!(!inherit_state.configured && !inherit_state.direct);
    }
}
