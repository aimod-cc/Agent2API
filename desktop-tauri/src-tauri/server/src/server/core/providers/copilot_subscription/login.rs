//! GitHub Copilot 设备授权流程（RFC 8628）：获取设备码、后台轮询换取令牌、验证订阅并保存账号。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use agent2api_provider_protocol::{LoginPoll, LoginStart, NormalizedAccount};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::server::core::account_store::{plugin_accounts, AccountStore};
use crate::server::core::proxies::ResolvedProxy;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{
    account::{self, Tokens},
    credentials, http, ID,
};

pub const LOGIN_TTL_MS: u64 = 15 * 60 * 1000;
const MAX_FLOWS: usize = 32;

struct Flow {
    cancel: CancellationToken,
    deadline: Instant,
    result: Mutex<LoginPoll>,
}

static FLOWS: OnceLock<Mutex<HashMap<String, Arc<Flow>>>> = OnceLock::new();

fn flows() -> &'static Mutex<HashMap<String, Arc<Flow>>> {
    FLOWS.get_or_init(Mutex::default)
}

pub(super) fn metadata() -> Value {
    json!({
        "instructions": "使用 GitHub 账号授权 Copilot 订阅，凭据仅保存在本网关内，不会修改本机编辑器登录状态。",
        "methods": [
            {
                "methodIndex": 0,
                "type": "oauth",
                "label": "GitHub 设备授权",
                "prompts": [],
                "browserMode": "external",
                "manualCallback": false,
                "instructions": "打开 GitHub 官方授权页面并输入本次设备码，完成后返回本页面等待确认。"
            },
            {
                "methodIndex": 1,
                "type": "api",
                "label": "导入 GitHub Copilot 凭据",
                "instructions": "粘贴你的 GitHub OAuth 令牌（gho_ / ghu_）或编辑器 apps.json / hosts.json 内容。",
                "prompts": [
                    {
                        "key": "credentials",
                        "type": "text",
                        "label": "GitHub Copilot 令牌或 JSON",
                        "placeholder": "粘贴 gho_... / ghu_... 或 apps.json 内容",
                        "secret": true,
                        "optional": false
                    }
                ]
            }
        ]
    })
}

fn random_flow() -> Result<String, GatewayError> {
    use base64::Engine as _;
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes)
        .map_err(|_| GatewayError::with_status(500, "无法创建安全的 Copilot 登录标识"))?;
    Ok(format!(
        "copilot-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    ))
}

pub(super) async fn start(options: Value) -> Result<LoginStart, GatewayError> {
    if options
        .get("methodIndex")
        .is_some_and(|v| v.as_u64() != Some(0))
    {
        return Err(GatewayError::bad_request("导入凭据请使用添加账号入口"));
    }
    if options
        .get("inputs")
        .is_some_and(|v| v.as_object().is_none_or(|fields| !fields.is_empty()))
    {
        return Err(GatewayError::bad_request(
            "GitHub 设备授权不接收额外凭据输入",
        ));
    }
    let proxy_value = options.get("proxy").unwrap_or(&Value::Null);
    let direct_override = options
        .get("proxy_override")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (proxy, system_proxy) = if crate::server::core::proxies::is_direct_config(Some(proxy_value))
        || (proxy_value.is_null() && direct_override)
    {
        (None, false)
    } else if crate::server::core::proxies::is_system_proxy_config(Some(proxy_value)) {
        (None, true)
    } else {
        let resolved = ResolvedProxy::from_json(proxy_value)
            .map_err(|_| GatewayError::bad_request("Copilot 登录代理不可用，未回退直连"))?;
        let system_proxy = resolved.is_none() && !direct_override;
        (resolved, system_proxy)
    };

    let flow_id = random_flow()?;
    {
        let mut table = flows().lock().unwrap_or_else(|e| e.into_inner());
        table.retain(|_, flow| {
            let keep = Instant::now() < flow.deadline && !flow.cancel.is_cancelled();
            if !keep {
                flow.cancel.cancel();
            }
            keep
        });
        if table.len() >= MAX_FLOWS {
            return Err(GatewayError::with_status(
                429,
                "进行中的 Copilot 登录过多，请完成或取消旧登录后重试",
            ));
        }
    }

    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", http::CLIENT_ID)
        .append_pair("scope", "read:user")
        .finish();
    let request = http::with_headers(
        http::client(proxy.as_ref(), system_proxy)?
            .post(http::DEVICE_CODE_URL)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form),
        &http::oauth_headers(),
    );
    let reply = http::request(request, 512 * 1024, "获取设备码").await?;
    if !(200..300).contains(&reply.status) {
        return Err(http::response_error("获取设备码", &reply));
    }
    let device_code = account::text(&reply.body, &["device_code"]).to_string();
    let user_code = account::text(&reply.body, &["user_code"]).to_string();
    if device_code.is_empty()
        || device_code.len() > 4096
        || user_code.is_empty()
        || user_code.len() > 128
        || user_code.chars().any(char::is_control)
    {
        return Err(GatewayError::with_status(
            502,
            "GitHub 没有返回有效的设备授权码",
        ));
    }
    let verify_url = http::validate_verification_uri(account::text(&reply.body, &["verification_uri"]));
    let ttl_secs = reply
        .body
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|s| *s > 0)
        .map(|s| s.min(LOGIN_TTL_MS / 1000))
        .unwrap_or(LOGIN_TTL_MS / 1000);
    let interval_secs = reply
        .body
        .get("interval")
        .and_then(Value::as_u64)
        .filter(|s| *s >= 5)
        .unwrap_or(5);
    let interval = Duration::from_secs(interval_secs);

    let cancel = CancellationToken::new();
    let flow = Arc::new(Flow {
        cancel: cancel.clone(),
        deadline: Instant::now() + Duration::from_secs(ttl_secs),
        result: Mutex::new(LoginPoll::Pending {
            hint: Some(format!("请在 GitHub 官方页面输入设备码：{user_code}")),
        }),
    });
    {
        let mut table = flows().lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_FLOWS {
            return Err(GatewayError::with_status(
                429,
                "进行中的 Copilot 登录过多，请稍后重试",
            ));
        }
        table.insert(flow_id.clone(), flow.clone());
    }

    let poll_flow = flow.clone();
    let poll_device = device_code.clone();
    crate::spawn_task(async move {
        let deadline = tokio::time::Instant::from_std(poll_flow.deadline);
        let result = tokio::select! {
            biased;
            _ = poll_flow.cancel.cancelled() => return,
            _ = tokio::time::sleep_until(deadline) => Err(GatewayError::bad_request("GitHub 设备码已过期，请重新发起授权")),
            result = complete(&poll_flow, &poll_device, interval, proxy.as_ref(), system_proxy) => result,
        };
        if poll_flow.cancel.is_cancelled() {
            return;
        }
        let mut slot = poll_flow.result.lock().unwrap_or_else(|e| e.into_inner());
        *slot = match result {
            Ok(account) => LoginPoll::Done { account },
            Err(error) => LoginPoll::Failed {
                message: error.message,
            },
        };
    });

    let cleanup_id = flow_id.clone();
    crate::spawn_task(async move {
        tokio::select! {
            biased;
            _ = flow.cancel.cancelled() => return,
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(flow.deadline)) => {},
        }
        if let Some(flow) = flows()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&cleanup_id)
        {
            flow.cancel.cancel();
        }
    });

    Ok(LoginStart {
        flow: flow_id,
        url: verify_url,
        instructions: format!(
            "请在 GitHub 官方页面输入设备码：{user_code}\n授权完成后返回这里等待保存。"
        ),
        poll_interval_ms: interval.as_millis().min(u64::MAX as u128) as u64,
        external_browser: true,
        allowed_hosts: vec!["github.com".into()],
    })
}

async fn complete(
    flow: &Flow,
    device_code: &str,
    mut interval: Duration,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
) -> Result<NormalizedAccount, GatewayError> {
    let mut misses = 0;
    loop {
        tokio::select! {
            biased;
            _ = flow.cancel.cancelled() => return Err(GatewayError::with_status(499, "Copilot 登录已取消")),
            _ = tokio::time::sleep(interval) => {},
        }
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", http::CLIENT_ID)
            .append_pair("device_code", device_code)
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:device_code")
            .finish();
        let request = http::with_headers(
            http::client(proxy, system_proxy)?
                .post(http::OAUTH_TOKEN_URL)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form),
            &http::oauth_headers(),
        );
        let reply = match http::request(request, 512 * 1024, "查询授权状态").await {
            Ok(reply) => reply,
            Err(_) if misses < 4 => {
                misses += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        misses = 0;
        if let Some(err_code) = reply.body.get("error").and_then(Value::as_str) {
            match err_code {
                "authorization_pending" => continue,
                "slow_down" => {
                    interval = interval.saturating_add(Duration::from_secs(5)).min(Duration::from_secs(30));
                    continue;
                }
                "expired_token" => {
                    return Err(GatewayError::bad_request(
                        "GitHub 设备码已过期，请重新发起授权",
                    ));
                }
                "access_denied" => {
                    return Err(GatewayError::bad_request("你已在 GitHub 取消本次授权"));
                }
                other => {
                    let desc = account::text(&reply.body, &["error_description"]);
                    let suffix = if desc.is_empty() {
                        String::new()
                    } else {
                        format!("：{desc}")
                    };
                    return Err(GatewayError::with_status(
                        502,
                        format!("GitHub 设备授权失败（{other}）{suffix}"),
                    ));
                }
            }
        }
        if !(200..300).contains(&reply.status) {
            return Err(http::response_error("设备授权", &reply));
        }
        let github_token = account::text(&reply.body, &["access_token"]).to_string();
        if github_token.is_empty() || !account::valid_token(&github_token) {
            return Err(GatewayError::with_status(
                502,
                "GitHub 没有返回有效的访问令牌",
            ));
        }
        let exchanged = credentials::exchange_copilot_token(&github_token, proxy, system_proxy).await?;
        let user = credentials::fetch_github_user(&github_token, proxy, system_proxy).await;
        let (github_user_id, github_login, email) = match user {
            Some(info) => (info.id, info.login, info.email),
            None => (String::new(), String::new(), String::new()),
        };
        let tokens = Tokens {
            github_token,
            copilot_token: exchanged.token,
            api_base: exchanged.api_base,
            expires_at: exchanged.expires_at,
            github_login,
            github_user_id,
            email,
            plan: String::new(),
            sku: exchanged.sku,
        };
        let mut secret = tokens.secret();
        secret["lastRefreshAt"] = json!(logging::now_ms());
        return Ok(NormalizedAccount {
            secret,
            public: tokens.public(None, false),
            identity: tokens.identity(),
            desktop: false,
        });
    }
}

pub(super) fn poll(id: &str) -> Result<LoginPoll, GatewayError> {
    let flow = flows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned()
        .ok_or_else(|| GatewayError::with_status(404, "Copilot 登录流程不存在、已取消或已过期"))?;
    if flow.cancel.is_cancelled() || Instant::now() >= flow.deadline {
        return Ok(LoginPoll::Failed {
            message: "Copilot 登录已取消或过期，请重新授权".into(),
        });
    }
    let result = flow.result.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(result)
}

pub(super) fn cancel(id: &str) {
    if let Some(flow) = flows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id)
    {
        flow.cancel.cancel();
    }
}

pub(super) fn persist(
    account: &NormalizedAccount,
    proxy: Option<&Value>,
) -> Result<String, GatewayError> {
    let store = plugin_accounts::shared()
        .ok_or_else(|| GatewayError::with_status(503, "账号库尚未就绪"))?;
    persist_to(&store, account, proxy)
}

fn persist_to(
    store: &AccountStore,
    account: &NormalizedAccount,
    proxy: Option<&Value>,
) -> Result<String, GatewayError> {
    let tokens = Tokens::read(&account.secret)?;
    if account.identity != tokens.identity() || account.desktop {
        return Err(GatewayError::bad_request(
            "Copilot 授权账号信息不一致，未保存",
        ));
    }
    let public = tokens.public(account.public.get("name").and_then(Value::as_str), false);
    let name = public
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Copilot 订阅");
    let (saved, _) = store
        .plugin_upsert_account_with_source_and_proxy(
            &account.identity,
            ID,
            name,
            &account.secret,
            &public,
            false,
            "builtin",
            proxy,
        )
        .map_err(|_| {
            GatewayError::with_status(500, "Copilot 登录凭据与代理保存失败，请检查账号库后重试")
        })?;
    saved
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .ok_or_else(|| GatewayError::with_status(500, "Copilot 账号保存后没有返回账号标识"))
}
