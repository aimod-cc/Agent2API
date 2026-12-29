//! GitHub Copilot 订阅凭据解析、身份投影与主动导入（不扫描本机文件）。

use agent2api_provider_protocol::{NormalizeInput, NormalizeSource, NormalizedAccount};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::server::core::account_store::AccountStore;
use crate::server::core::proxies::{resolve_account_proxy, ResolvedProxy};
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{credentials, http, ID};

const MAX_CREDENTIAL_BYTES: usize = 256 * 1024;
const PROACTIVE_REFRESH_MARGIN_MS: i64 = 300_000;

// 不派生 Debug，防止令牌随日志输出。
#[derive(Clone)]
pub(super) struct Tokens {
    pub github_token: String,
    pub copilot_token: String,
    pub api_base: String,
    pub expires_at: Option<i64>,
    pub github_login: String,
    pub github_user_id: String,
    pub email: String,
    pub plan: String,
    pub sku: String,
}

pub(super) struct Snapshot {
    pub id: String,
    pub secret: Value,
    pub tokens: Tokens,
    pub proxy: Option<ResolvedProxy>,
    pub system_proxy: bool,
}

pub(super) fn text<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|key| {
            value
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
        })
        .unwrap_or("")
}

pub(super) fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 16 * 1024
        && token.is_ascii()
        && !token.chars().any(char::is_whitespace)
        && !token.chars().any(char::is_control)
}

pub(super) fn timestamp_ms(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(raw) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
            return Some(dt.timestamp_millis());
        }
    }
    let raw = value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())?;
    if raw <= 0 {
        return None;
    }
    let ms = if raw < 100_000_000_000 {
        raw.checked_mul(1000)?
    } else {
        raw
    };
    (ms > 0).then_some(ms)
}

/// 从 VS Code `apps.json` / `hosts.json` 形态的嵌套对象里抽取 `oauth_token`。
fn extract_nested_oauth_token(value: &Value) -> Option<(String, String)> {
    let obj = value.as_object()?;
    for (key, item) in obj {
        if !key.to_ascii_lowercase().contains("github.com") {
            continue;
        }
        let oauth = text(item, &["oauth_token", "oauthToken", "github_token", "githubToken"]);
        if !oauth.is_empty() {
            let user = text(item, &["user", "login", "githubLogin"]).to_string();
            return Some((oauth.to_string(), user));
        }
    }
    None
}

impl Tokens {
    pub(super) fn read(value: &Value) -> Result<Self, GatewayError> {
        let value = value
            .get("secret")
            .or_else(|| value.get("pluginSecret"))
            .unwrap_or(value);
        if !value.is_object() {
            return Err(GatewayError::bad_request("Copilot 凭据必须是 JSON 对象"));
        }
        let auth = value.get("auth").filter(|v| v.is_object());
        let nested = extract_nested_oauth_token(value);

        let mut github_token = text(
            value,
            &["githubToken", "github_token", "oauthToken", "oauth_token"],
        )
        .to_string();
        if github_token.is_empty() {
            if let Some(auth_obj) = auth {
                github_token = text(
                    auth_obj,
                    &["refresh", "githubToken", "github_token", "oauth_token"],
                )
                .to_string();
            }
        }
        let mut github_login = text(value, &["githubLogin", "github_login", "login"]).to_string();
        if github_token.is_empty() {
            if let Some((oauth, user)) = nested {
                github_token = oauth;
                if github_login.is_empty() {
                    github_login = user;
                }
            }
        }
        let mut copilot_token = text(value, &["accessToken", "access_token", "token"]).to_string();
        if copilot_token.is_empty() {
            if let Some(auth_obj) = auth {
                copilot_token = text(auth_obj, &["access", "accessToken", "access_token"]).to_string();
            }
        }
        if !github_token.is_empty() && (!valid_token(&github_token) || github_token.starts_with("sk-")) {
            return Err(GatewayError::bad_request(
                "请提供有效的 GitHub Copilot OAuth 令牌（通常以 gho_ / ghu_ 开头），不能使用 OpenAI API Key",
            ));
        }
        if !copilot_token.is_empty() && (!valid_token(&copilot_token) || copilot_token.starts_with("sk-")) {
            return Err(GatewayError::bad_request(
                "Copilot 会话令牌格式无效，请重新授权或导入",
            ));
        }
        if github_token.is_empty() && copilot_token.is_empty() {
            return Err(GatewayError::bad_request(
                "Copilot 凭据缺少 GitHub 令牌或会话令牌，请重新授权或导入",
            ));
        }

        let raw_base = text(value, &["apiBase", "api_base", "endpoint"]);
        let api_base = http::validate_api_base(raw_base)
            .unwrap_or_else(|| http::DEFAULT_API_BASE.to_string());
        let expires_at = timestamp_ms(
            value
                .get("expiresAt")
                .or_else(|| value.get("accessTokenExpiresAt"))
                .or_else(|| value.get("expires_at"))
                .or_else(|| auth.and_then(|a| a.get("expires").or_else(|| a.get("expiresAt")))),
        );
        let github_user_id = value
            .get("githubUserId")
            .or_else(|| value.get("github_user_id"))
            .or_else(|| value.get("userId"))
            .and_then(|v| {
                v.as_str()
                    .map(|s| s.trim().to_string())
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        let email = text(value, &["email"]).to_string();
        let plan = text(value, &["plan", "planName"]).to_string();
        let sku = text(value, &["sku"]).to_string();

        Ok(Self {
            github_token,
            copilot_token,
            api_base,
            expires_at,
            github_login,
            github_user_id,
            email,
            plan,
            sku,
        })
    }

    pub(super) fn identity(&self) -> String {
        let key = if !self.github_user_id.is_empty() {
            format!("id:{}", self.github_user_id)
        } else if !self.github_login.is_empty() {
            format!("login:{}", self.github_login.to_ascii_lowercase())
        } else {
            let material = if !self.github_token.is_empty() {
                &self.github_token
            } else {
                &self.copilot_token
            };
            format!("tok:{:x}", Sha256::digest(material.as_bytes()))
        };
        format!("copilot-{:x}", Sha256::digest(key.as_bytes()))
    }

    pub(super) fn expiring_within(&self, min_lead_ms: i64) -> bool {
        if self.copilot_token.is_empty() {
            return true;
        }
        let margin = PROACTIVE_REFRESH_MARGIN_MS.max(min_lead_ms.max(0));
        self.expires_at
            .is_some_and(|expires| expires <= logging::now_ms().saturating_add(margin))
    }

    pub(super) fn expiring(&self) -> bool {
        self.expiring_within(0)
    }

    pub(super) fn public(&self, name: Option<&str>, needs_relogin: bool) -> Value {
        let fallback = if !self.github_login.is_empty() {
            self.github_login.as_str()
        } else if !self.email.is_empty() {
            self.email.as_str()
        } else {
            "Copilot 订阅"
        };
        let display_name = name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(fallback);
        let tail_source = if !self.copilot_token.is_empty() {
            &self.copilot_token
        } else {
            &self.github_token
        };
        let token_tail: String = if tail_source.len() > 6 {
            tail_source
                .chars()
                .rev()
                .take(6)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        } else {
            String::new()
        };
        let mut public = json!({
            "uid": self.identity(),
            "name": display_name,
            "loginName": if !self.github_login.is_empty() { &self.github_login } else { &self.email },
            "email": self.email,
            "planName": if !self.plan.is_empty() { &self.plan } else { &self.sku },
            "hasAccessToken": !self.copilot_token.is_empty() || !self.github_token.is_empty(),
            "hasRefreshToken": false,
            "canRefresh": !self.github_token.is_empty(),
            "needsRelogin": needs_relogin,
            "needsReloginReason": if needs_relogin {
                "GitHub Copilot 授权已失效或订阅不可用，请重新授权或导入新的令牌"
            } else {
                ""
            },
            "tokenTail": token_tail,
        });
        if let Some(expires) = self.expires_at {
            public["expiresAt"] = json!(expires);
            public["accessTokenExpiresAt"] = json!(expires);
        }
        if self.github_token.is_empty() {
            public["credentialWarning"] = json!("这份凭据没有 GitHub 长效令牌，短期会话过期后需要重新授权或导入");
        }
        public
    }

    pub(super) fn secret(&self) -> Value {
        json!({
            "githubToken": self.github_token,
            "accessToken": self.copilot_token,
            "apiBase": self.api_base,
            "expiresAt": self.expires_at,
            "githubLogin": self.github_login,
            "githubUserId": self.github_user_id,
            "uid": self.identity(),
            "email": self.email,
            "plan": self.plan,
            "sku": self.sku,
        })
    }
}

fn parse_input_value(content: &str) -> Result<Value, GatewayError> {
    if content.len() > MAX_CREDENTIAL_BYTES {
        return Err(GatewayError::bad_request("Copilot 凭据内容不能超过 256 KiB"));
    }
    let trimmed = content.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() {
        return Err(GatewayError::bad_request("Copilot 凭据不能为空"));
    }
    if trimmed.starts_with('{') {
        serde_json::from_str(trimmed)
            .map_err(|_| GatewayError::bad_request("Copilot 凭据 JSON 格式无效"))
    } else if valid_token(trimmed) {
        Ok(json!({ "githubToken": trimmed }))
    } else {
        Err(GatewayError::bad_request(
            "请输入有效的 GitHub OAuth 令牌（gho_ / ghu_）或 apps.json / hosts.json 内容",
        ))
    }
}

pub(super) async fn normalize(input: NormalizeInput) -> Result<NormalizedAccount, GatewayError> {
    if input.provider != ID {
        return Err(GatewayError::bad_request("Copilot 凭据的提供商不匹配"));
    }
    let raw_value = match input.source {
        NormalizeSource::FileText { content, .. } => parse_input_value(&content)?,
        NormalizeSource::FileBase64 { content, .. } => {
            if content.len() > MAX_CREDENTIAL_BYTES * 2 {
                return Err(GatewayError::bad_request("Copilot 凭据文件过大"));
            }
            let bytes = STANDARD
                .decode(content.trim())
                .map_err(|_| GatewayError::bad_request("Copilot 凭据文件编码无效"))?;
            let text = String::from_utf8(bytes)
                .map_err(|_| GatewayError::bad_request("Copilot 凭据文件必须是 UTF-8 文本"))?;
            parse_input_value(&text)?
        }
        NormalizeSource::Manual { payload } => {
            if let Some(method) = payload.get("methodIndex") {
                if method.as_u64() != Some(1) {
                    return Err(GatewayError::bad_request(
                        "请选择「导入 GitHub Copilot 凭据」，设备授权请从登录入口发起",
                    ));
                }
            }
            let fields = payload.get("inputs").unwrap_or(&payload);
            if let Some(content) = fields
                .get("credentials")
                .and_then(Value::as_str)
                .or_else(|| fields.get("githubToken").and_then(Value::as_str))
                .or_else(|| fields.get("token").and_then(Value::as_str))
            {
                parse_input_value(content)?
            } else {
                fields.clone()
            }
        }
        NormalizeSource::Desktop => {
            return Err(GatewayError::bad_request(
                "不会自动扫描本机 GitHub Copilot 登录文件，请使用设备授权或主动导入",
            ));
        }
    };

    if raw_value
        .get("provider")
        .and_then(Value::as_str)
        .is_some_and(|provider| provider != ID)
    {
        return Err(GatewayError::bad_request(
            "这不是 GitHub Copilot 订阅凭据，不能导入其他提供商账号",
        ));
    }
    let proxy = input.proxy.map(|proxy| ResolvedProxy {
        source: "custom".to_string(),
        protocol: proxy.protocol,
        host: proxy.host,
        port: proxy.port,
        username: proxy.username,
        password: proxy.password,
        label: String::new(),
        non_direct: false,
    });
    let direct_override = crate::server::core::plugin_host::account_egress::is_direct(ID, "")
        .unwrap_or(false);
    let system_proxy = proxy.is_none() && !direct_override;

    let mut tokens = Tokens::read(&raw_value)?;
    if !tokens.github_token.is_empty() {
        let exchanged = credentials::exchange_copilot_token(
            &tokens.github_token,
            proxy.as_ref(),
            system_proxy,
        )
        .await?;
        tokens.copilot_token = exchanged.token;
        tokens.api_base = exchanged.api_base;
        tokens.expires_at = exchanged.expires_at;
        if !exchanged.sku.is_empty() {
            tokens.sku = exchanged.sku;
        }
        if let Some(user) =
            credentials::fetch_github_user(&tokens.github_token, proxy.as_ref(), system_proxy).await
        {
            if !user.id.is_empty() {
                tokens.github_user_id = user.id;
            }
            if !user.login.is_empty() {
                tokens.github_login = user.login;
            }
            if !user.email.is_empty() {
                tokens.email = user.email;
            }
        }
    }

    let mut secret = tokens.secret();
    secret["lastRefreshAt"] = json!(logging::now_ms());
    Ok(NormalizedAccount {
        secret,
        public: tokens.public(input.name.as_deref(), false),
        identity: tokens.identity(),
        desktop: false,
    })
}

pub(super) fn snapshot(store: &AccountStore, account_id: &str) -> Result<Snapshot, GatewayError> {
    let id = if account_id.is_empty() {
        store
            .accounts_for_provider(ID)
            .iter()
            .find_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
            .ok_or_else(|| GatewayError::with_status(401, "请先添加并启用 Copilot 订阅账号"))?
    } else {
        account_id.to_string()
    };
    let account = store
        .plugin_account(&id)
        .ok_or_else(|| GatewayError::with_status(404, "Copilot 账号不存在"))?;
    if account.get("provider").and_then(Value::as_str) != Some(ID) {
        return Err(GatewayError::bad_request("指定账号不属于 Copilot 订阅"));
    }
    let secret = account
        .get("secret")
        .cloned()
        .ok_or_else(|| GatewayError::with_status(401, "Copilot 账号没有凭据"))?;
    let tokens = Tokens::read(&secret)
        .map_err(|_| GatewayError::with_status(401, "Copilot 登录凭据不完整，请重新授权或导入"))?;
    let (proxy, system_proxy) = account_proxy(account.get("proxy").unwrap_or(&Value::Null))?;
    Ok(Snapshot {
        id,
        secret,
        tokens,
        proxy,
        system_proxy,
    })
}

fn account_proxy(value: &Value) -> Result<(Option<ResolvedProxy>, bool), GatewayError> {
    let failed = || {
        GatewayError::with_status(502, "Copilot 账号代理不可用，未回退直连")
            .with_code("account_proxy_unavailable")
    };
    match value.get("state").and_then(Value::as_str) {
        Some("failed") => Err(failed()),
        Some("unset") => Ok((None, true)),
        Some("resolved") => ResolvedProxy::from_json(value.get("proxy").unwrap_or(&Value::Null))
            .map_err(|_| failed())?
            .map(|proxy| (Some(proxy), false))
            .ok_or_else(failed),
        Some("static") => {
            let config = value.get("config").ok_or_else(failed)?;
            if crate::server::core::proxies::is_direct_config(Some(config)) {
                return Ok((None, false));
            }
            if crate::server::core::proxies::is_system_proxy_config(Some(config)) {
                return Ok((None, true));
            }
            let resolved = resolve_account_proxy(Some(config)).ok_or_else(failed)?;
            if resolved.error().is_some() {
                return Err(failed());
            }
            let proxy = ResolvedProxy::from_json(&resolved.to_json()).map_err(|_| failed())?;
            let system_proxy = proxy.is_none();
            Ok((proxy, system_proxy))
        }
        _ if value.is_null() => Ok((None, true)),
        _ => {
            if crate::server::core::proxies::is_direct_config(Some(value)) {
                return Ok((None, false));
            }
            if crate::server::core::proxies::is_system_proxy_config(Some(value)) {
                return Ok((None, true));
            }
            let proxy = ResolvedProxy::from_json(value).map_err(|_| failed())?;
            let system_proxy = proxy.is_none();
            Ok((proxy, system_proxy))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_flat_legacy_and_vscode_nested_formats() {
        let flat = Tokens::read(&json!({
            "githubToken": "gho_exampletoken123456",
            "accessToken": "tid=abc;exp=1",
            "apiBase": "https://api.individual.githubcopilot.com/",
            "githubLogin": "OctoCat",
            "githubUserId": 42,
            "sku": "copilot_for_individuals"
        }))
        .expect("flat");
        assert_eq!(flat.api_base, "https://api.individual.githubcopilot.com");
        assert_eq!(flat.github_user_id, "42");
        assert_eq!(flat.public(None, false)["canRefresh"], json!(true));
        assert_eq!(flat.public(None, false)["hasRefreshToken"], json!(false));

        let vscode = Tokens::read(&json!({
            "github.com:Iv1.b507a08c87ecfe98": {
                "user": "devuser",
                "oauth_token": "ghu_vscodetoken987654"
            }
        }))
        .expect("vscode nested");
        assert_eq!(vscode.github_token, "ghu_vscodetoken987654");
        assert_eq!(vscode.github_login, "devuser");

        let legacy_auth = Tokens::read(&json!({
            "auth": {
                "refresh": "gho_legacyrefresh",
                "access": "tid=old"
            }
        }))
        .expect("legacy auth");
        assert_eq!(legacy_auth.github_token, "gho_legacyrefresh");
        assert_eq!(legacy_auth.copilot_token, "tid=old");

        assert!(Tokens::read(&json!({ "githubToken": "sk-not-github" })).is_err());
    }
}
