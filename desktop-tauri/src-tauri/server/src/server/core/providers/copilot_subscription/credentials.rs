//! GitHub Copilot 短期会话令牌换取与自动续期（进程内单飞 + 跨进程租约 + CAS 落库）。

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::providers::refresh_flight::{self, Join, Table};
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::task_state::{self, Claim, ManualBackoff};
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{
    account::{self, Snapshot},
    http, ID,
};

static FLIGHTS: OnceLock<Table<String>> = OnceLock::new();

pub(super) struct ExchangedToken {
    pub token: String,
    pub api_base: String,
    pub expires_at: Option<i64>,
    pub sku: String,
}

pub(super) struct GithubUser {
    pub id: String,
    pub login: String,
    pub email: String,
}

pub(super) async fn exchange_copilot_token(
    github_token: &str,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
) -> Result<ExchangedToken, GatewayError> {
    let headers = http::github_headers(github_token);
    let request = http::with_headers(
        http::client(proxy, system_proxy)?.get(http::COPILOT_TOKEN_URL),
        &headers,
    );
    let reply = http::request(request, 1024 * 1024, "换取会话令牌").await?;
    if matches!(reply.status, 401 | 403 | 404) {
        return Err(GatewayError::with_status(
            i32::from(reply.status),
            "GitHub 令牌无效，或当前账号未开通 GitHub Copilot 订阅",
        )
        .with_code("github_reauthentication_required"));
    }
    if !(200..300).contains(&reply.status) {
        return Err(http::response_error("换取会话令牌", &reply));
    }
    let token = account::text(&reply.body, &["token"]).to_string();
    if token.is_empty() || !account::valid_token(&token) {
        return Err(GatewayError::with_status(
            502,
            "Copilot 没有返回有效的会话令牌",
        ));
    }
    let api_base = reply
        .body
        .pointer("/endpoints/api")
        .and_then(Value::as_str)
        .and_then(http::validate_api_base)
        .unwrap_or_else(|| http::DEFAULT_API_BASE.to_string());
    let expires_at = account::timestamp_ms(reply.body.get("expires_at")).or_else(|| {
        reply
            .body
            .get("refresh_in")
            .and_then(Value::as_i64)
            .filter(|secs| *secs > 0)
            .and_then(|secs| secs.checked_mul(1000))
            .and_then(|ms| logging::now_ms().checked_add(ms))
    });
    let sku = account::text(&reply.body, &["sku"]).to_string();
    Ok(ExchangedToken {
        token,
        api_base,
        expires_at,
        sku,
    })
}

pub(super) async fn fetch_github_user(
    github_token: &str,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
) -> Option<GithubUser> {
    let headers = http::github_headers(github_token);
    let request = http::with_headers(
        http::client(proxy, system_proxy).ok()?.get(http::GITHUB_USER_URL),
        &headers,
    );
    let reply = http::request(request, 512 * 1024, "读取 GitHub 资料")
        .await
        .ok()?;
    if !(200..300).contains(&reply.status) {
        return None;
    }
    let id = reply
        .body
        .get("id")
        .and_then(|v| {
            v.as_i64()
                .map(|n| n.to_string())
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| v.as_str().map(|s| s.trim().to_string()))
        })
        .unwrap_or_default();
    let login = account::text(&reply.body, &["login"]).to_string();
    let email = account::text(&reply.body, &["email"]).to_string();
    Some(GithubUser { id, login, email })
}

pub(super) fn expiring_within(store: &AccountStore, id: &str, min_lead_ms: i64) -> bool {
    account::snapshot(store, id).ok().is_some_and(|account| {
        account.secret.get("needsRelogin").and_then(Value::as_bool) != Some(true)
            && !account.tokens.github_token.is_empty()
            && account.tokens.expiring_within(min_lead_ms)
    })
}

pub(super) fn expiring(store: &AccountStore, id: &str) -> bool {
    expiring_within(store, id, 0)
}

pub(super) async fn ensure(
    store: &AccountStore,
    id: &str,
    force: bool,
) -> Result<String, GatewayError> {
    let initial = account::snapshot(store, id)?;
    if initial.secret.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
        return Err(relogin());
    }
    if !force && !initial.tokens.expiring() {
        return Ok(initial.tokens.copilot_token);
    }
    if initial.tokens.github_token.is_empty() {
        if !force
            && !initial.tokens.copilot_token.is_empty()
            && initial
                .tokens
                .expires_at
                .is_none_or(|exp| exp > logging::now_ms())
        {
            return Ok(initial.tokens.copilot_token);
        }
        return Err(relogin());
    }
    let key = format!(
        "{ID}:{}:{}:{}",
        refresh_flight::fingerprint(&store.file_string()),
        initial.id,
        refresh_flight::fingerprint(&initial.tokens.github_token)
    );
    match FLIGHTS.get_or_init(Table::new).join(&key) {
        Join::Waiter(waiter) => {
            waiter.wait().await?;
            usable(account::snapshot(store, &initial.id)?)
        }
        Join::Leader(leader) => {
            let store = store.clone();
            crate::spawn_task(async move {
                let result = refresh_serialized(&store, initial, force).await;
                leader.finish(result.clone());
                result
            })
            .await
            .map_err(|_| {
                GatewayError::with_status(500, "Copilot 刷新任务异常中断，请重新检查登录状态")
            })?
        }
    }
}

async fn refresh_serialized(
    store: &AccountStore,
    initial: Snapshot,
    force: bool,
) -> Result<String, GatewayError> {
    let lease_key = format!(
        "credentialRefresh:{ID}:{}:{}",
        refresh_flight::fingerprint(&store.file_string()),
        initial.id
    );
    let started = Instant::now();
    let guard = loop {
        let current = account::snapshot(store, &initial.id)?;
        if current.tokens.copilot_token != initial.tokens.copilot_token
            || current.tokens.github_token != initial.tokens.github_token
        {
            if !force || !current.tokens.expiring() {
                return usable(current);
            }
        }
        if current.secret.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
            return Err(relogin());
        }
        match task_state::claim(&lease_key, 0, true, ManualBackoff::Bypass, 0)
            .map_err(|_| GatewayError::with_status(500, "Copilot 刷新锁无法保存，未发送刷新请求"))?
        {
            Claim::Acquired(guard) => break guard,
            Claim::Deferred(_) if started.elapsed() < Duration::from_secs(25) => {
                tokio::time::sleep(Duration::from_millis(150)).await
            }
            Claim::Deferred(_) => {
                return Err(GatewayError::with_status(
                    409,
                    "Copilot 凭据正在其他进程刷新，请稍后重试",
                ))
            }
        }
    };
    let outcome = refresh_locked(store, initial, force).await;
    let success = outcome.is_ok();
    let finished = guard.finish(
        success,
        if success {
            "Copilot 会话令牌已续期"
        } else {
            "Copilot 会话令牌续期未完成"
        }
        .into(),
        None,
        0,
        0,
    );
    if finished.is_err() && success {
        return Err(GatewayError::with_status(
            500,
            "Copilot 新凭据已保存，但刷新锁收尾失败，请稍后重试",
        ));
    }
    outcome
}

fn usable(account: Snapshot) -> Result<String, GatewayError> {
    if account.secret.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
        return Err(relogin());
    }
    if account.tokens.copilot_token.is_empty()
        || account
            .tokens
            .expires_at
            .is_some_and(|exp| exp <= logging::now_ms())
    {
        return Err(GatewayError::with_status(
            409,
            "Copilot 会话令牌已被更新但仍不可用，请稍后重试",
        ));
    }
    Ok(account.tokens.copilot_token)
}

async fn refresh_locked(
    store: &AccountStore,
    initial: Snapshot,
    force: bool,
) -> Result<String, GatewayError> {
    let account = account::snapshot(store, &initial.id)?;
    if !force && !account.tokens.expiring() {
        return Ok(account.tokens.copilot_token);
    }
    let exchanged = match exchange_copilot_token(
        &account.tokens.github_token,
        account.proxy.as_ref(),
        account.system_proxy,
    )
    .await
    {
        Ok(tokens) => tokens,
        Err(error) => {
            if error.code.as_deref() == Some("github_reauthentication_required") {
                let current = account::snapshot(store, &account.id)?;
                if current.tokens.github_token != account.tokens.github_token {
                    return usable(current);
                }
                let mut secret = account.secret.clone();
                secret["needsRelogin"] = json!(true);
                let public = account.tokens.public(None, true);
                let _ = store.plugin_update_account(&account.id, &account.secret, &secret, Some(&public));
                return Err(relogin());
            }
            return Err(error);
        }
    };

    let mut next_tokens = account.tokens.clone();
    next_tokens.copilot_token = exchanged.token;
    next_tokens.api_base = exchanged.api_base;
    next_tokens.expires_at = exchanged.expires_at;
    if !exchanged.sku.is_empty() {
        next_tokens.sku = exchanged.sku;
    }

    let mut secret = account.secret.clone();
    if let Some(fields) = secret.as_object_mut() {
        fields.remove("auth");
        fields.remove("needsRelogin");
        if let Some(normalized) = next_tokens.secret().as_object() {
            for (k, v) in normalized {
                fields.insert(k.clone(), v.clone());
            }
        }
        fields.insert("lastRefreshAt".into(), json!(logging::now_ms()));
    }
    let public = next_tokens.public(None, false);
    match store.plugin_update_account(&account.id, &account.secret, &secret, Some(&public)) {
        Ok(true) => Ok(next_tokens.copilot_token),
        Ok(false) => usable(account::snapshot(store, &account.id)?),
        Err(_) => Err(GatewayError::with_status(
            500,
            "Copilot 新会话令牌未能保存，已停止继续发送",
        )),
    }
}

fn relogin() -> GatewayError {
    GatewayError::with_status(
        401,
        "GitHub Copilot 授权已失效，请重新设备授权或导入新的凭据",
    )
    .with_code("github_reauthentication_required")
}
