//! Codex 订阅账号手动切号：将网关中指定账号的官方 OAuth 凭证写入 `~/.codex/auth.json`，
//! 支持备份与失败自动回滚、只读检测当前登录账号、网关接管共存提醒与一键切回官方模式、
//! 凭据存储模式（keyring/file）兼容处理、速度档位同步，以及可选重启 Codex 客户端。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{account, credentials};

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

/// 只读检测本机 Codex 客户端状态与当前激活账号（绝不自动导入、绝不透出令牌）。
pub fn inspect_status(codex_home_override: Option<&str>) -> Result<CodexClientStatus, GatewayError> {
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
        Some(text) if !text.trim().is_empty() => {
            text.parse::<toml::Table>().map_err(|e| format!("解析 config.toml 失败：{e}"))?
        }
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

fn try_restart_codex_desktop() -> (bool, Option<String>) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/IM", "Codex.exe", "/F"])
            .output();
        (
            false,
            Some("已关闭正在运行的 Codex 桌面端（如有），请重新打开 Codex App 加载新账号".to_string()),
        )
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("osascript")
            .args(["-e", "tell application \"Codex\" to quit"])
            .output();
        std::thread::sleep(std::time::Duration::from_millis(600));
        let relaunched = std::process::Command::new("open")
            .args(["-a", "Codex"])
            .status()
            .is_ok_and(|s| s.success());
        if relaunched {
            (true, None)
        } else {
            (false, Some("未能自动重新拉起 Codex App，请手动打开".to_string()))
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        (
            false,
            Some("当前平台请手动重启 Codex 客户端以加载新凭证".to_string()),
        )
    }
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
            // 回滚 auth.json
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
    if options.mode.eq_ignore_ascii_case("switch_and_restart") {
        let (ok, note) = try_restart_codex_desktop();
        restarted = ok;
        if let Some(msg) = note {
            warnings.push(msg);
        }
    }

    logging::log(
        "[Codex]",
        &format!(
            "🔄 已将本机 Codex 登录态切换至账号 {}（目录：{}，模式：{}）",
            snapshot.id,
            codex_home.display(),
            options.mode
        ),
    );

    let status_after = inspect_status(options.codex_home.as_deref()).ok();

    Ok(json!({
        "ok": true,
        "accountId": snapshot.id,
        "codexHome": codex_home.to_string_lossy(),
        "mode": options.mode,
        "restarted": restarted,
        "warnings": warnings,
        "status": status_after,
    }))
}
