use std::{collections::HashMap, sync::{Arc, Mutex, OnceLock}, time::Duration};
use agent2api_provider_protocol as proto;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{sync::{Notify, Semaphore, OwnedSemaphorePermit}, time::Instant};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::context::Context;
use crate::server::core::egress::managed::FrozenHttpClient;
use crate::server::core::proxies::chain::SelectedPath;

const ORIGIN: &str = "https://snap-access.cn-north-4.myhuaweicloud.com";
const HEARTBEAT: &str = "/snap-manager/v1/chat-session/heartbeat";
const ROTATED_TOKEN_KEYS: &[&str] = &[
    "access_key_id",
    "accessToken",
    "secret_access_key",
    "security_token",
    "refresh_token",
    "refreshToken",
    "expires_at",
    "expiration",
    "expiresAt",
    "needsRelogin",
    "needsReloginReason",
];
const NESTED_CREDENTIAL_KEYS: &[&str] = &["codearts_provider_credential", "credential", "auth"];

fn needs_relogin(record: &Value) -> bool {
    record["needsRelogin"] == true
        || record["public"]["needsRelogin"] == true
        || record["secret"]["needsRelogin"] == true
}

fn secret_field(secret: &Value, name: &str) -> Result<Zeroizing<String>, proto::WireError> {
    secret[name]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 8192 && !value.chars().any(char::is_control))
        .map(|value| Zeroizing::new(value.to_string()))
        .ok_or_else(invalid)
}

fn renewable_oauth_session(secret: &Value) -> bool {
    let body = secret
        .get("codearts_provider_credential")
        .or_else(|| secret.get("credential"))
        .filter(|value| value.is_object())
        .unwrap_or(secret);
    let non_empty = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|text| !text.is_empty())
    };
    let has_domain = non_empty(body.get("domain_id").or_else(|| body.get("account_id")));
    let has_user = non_empty(body.get("user_id").or_else(|| body.get("principal_id")));
    let oauth = body.get("oauth_context");
    let has_verifier = non_empty(oauth.and_then(|v| v.pointer("/pkce_pair/code_verifier")));
    let has_dpop = non_empty(oauth.and_then(|v| v.pointer("/dpop_key_pair/private_key_jwk/d")));
    has_domain && has_user && has_verifier && has_dpop
}

fn strip_rotated_tokens(secret: &Value) -> Value {
    let mut normalized = secret.clone();
    let strip = |map: &mut serde_json::Map<String, Value>| {
        for key in ROTATED_TOKEN_KEYS {
            map.remove(*key);
        }
    };
    if let Some(root) = normalized.as_object_mut() {
        strip(root);
        for key in NESTED_CREDENTIAL_KEYS {
            if let Some(Value::Object(nested)) = root.get_mut(*key) {
                strip(nested);
            }
        }
    }
    normalized
}

fn same_codearts_session(original: &Value, current: &Value) -> bool {
    if original == current {
        return true;
    }
    renewable_oauth_session(original)
        && renewable_oauth_session(current)
        && strip_rotated_tokens(original) == strip_rotated_tokens(current)
}

pub(super) struct Session {
    pub(super) id: String,
    pub(super) client: FrozenHttpClient,
    stop: CancellationToken,
    ended: Arc<Notify>,
    completed: Arc<std::sync::atomic::AtomicBool>,
}

impl Session {
    pub(super) async fn close(&self) {
        self.stop.cancel();
        loop {
            let wait = self.ended.notified();
            tokio::pin!(wait);
            wait.as_mut().enable();
            if self.completed.load(std::sync::atomic::Ordering::Acquire) { break; }
            wait.await;
        }
    }
}
impl Drop for Session { fn drop(&mut self) { self.stop.cancel(); } }

struct Heartbeat {
    shared: std::sync::Weak<super::context::Shared>,
    account: String,
    original_secret: Value,
    agent: String,
    id: String,
    /// 心跳保温客户端（可能带一条空闲连接）；推理 POST 不用它。
    client: reqwest::Client,
    _slot: OwnedSemaphorePermit,
}

fn slots(identity: &str) -> Result<Arc<Semaphore>, proto::WireError> {
    static ITEMS: OnceLock<Mutex<HashMap<String, std::sync::Weak<Semaphore>>>> = OnceLock::new();
    let mut items = ITEMS.get_or_init(Mutex::default).lock().map_err(|_| invalid())?;
    items.retain(|_, value| value.strong_count() > 0);
    if let Some(existing) = items.get(identity).and_then(std::sync::Weak::upgrade) { return Ok(existing); }
    if items.len() >= 256 { return Err(invalid()); }
    let value = Arc::new(Semaphore::new(3));
    items.insert(identity.into(),Arc::downgrade(&value));
    Ok(value)
}

impl Context {
    pub(super) async fn codearts_session(&mut self, method: &str, params: &Value) -> Result<Value, proto::WireError> {
        self.permission("http.codearts-session.v1")?;
        if self.shared.options.provider != "codearts" || self.conversation.is_none()
            || !params.as_object().is_some_and(|fields| fields.is_empty()) { return Err(invalid()); }
        if method == "codearts.session.close" {
            if let Some(session) = self.codearts_session.take() { session.close().await; }
            return Ok(Value::Null);
        }
        if self.codearts_session.is_some() { return Err(invalid()); }
        let call = self.conversation.as_ref().ok_or_else(invalid)?;
        let path = call.selected_path(&self.shared,&self.account)?;
        let deadline = self.call_deadline.min(Instant::now() + Duration::from_secs(30));
        let client = tokio::time::timeout_at(deadline,FrozenHttpClient::from_path(path.clone())).await
            .map_err(|_| invalid())?.map_err(|_| invalid())?;
        // 心跳客户端按账号保温（保留一条空闲连接）：首个请求仍是新连接，
        // 之后同一账号只付 1 个 RTT，省掉 2 个 RTT 的 TCP+TLS 握手。
        // 推理 POST 仍用上面的零池客户端 —— 那条路必须防重放。
        let heat_client = heartbeat_client(&self.account, path, &client).await
            .map_err(|_| invalid())?;
        let record = self.shared.callbacks.store_get("codearts".into(),self.account.clone()).await?;
        if record["provider"] != "codearts" || record["public"]["enabled"] == false || needs_relogin(&record) { return Err(invalid()); }
        let secret = &record["secret"];
        let _ = (secret_field(secret, "access_key_id")?, secret_field(secret, "secret_access_key")?, secret_field(secret, "security_token")?);
        let component = |name: &str| -> Result<Option<&str>, proto::WireError> {
            match secret.get(name).filter(|value| !value.is_null()) {
                None => Ok(None),
                Some(Value::String(value)) if value.len() <= 1024 && !value.chars().any(char::is_control) =>
                    Ok((!value.trim().is_empty()).then_some(value.trim())),
                _ => Err(invalid()),
            }
        };
        let domain = component("domain_id")?;
        let user = component("user_id")?;
        let identity = match (domain, user) {
            (Some(domain), Some(user)) => format!("{domain}:{user}"),
            _ if record["id"].as_str() == Some(self.account.as_str()) => format!("account:{}", self.account),
            _ => return Err(invalid()),
        };
        let slot = slots(&identity)?.try_acquire_owned().map_err(|_| proto::WireError::with_code(
            "CodeArts 当前账号已有三路对话，请稍后重试",
            format!("provider_http:{}", json!({"status":429,"code":"codearts_concurrency_limited"})),
        ))?;
        let mut random = [0u8;16];
        getrandom::getrandom(&mut random).map_err(|_| invalid())?;
        let id = format!("{:032x}",u128::from_be_bytes(random));
        let heartbeat = Heartbeat { shared:Arc::downgrade(&self.shared), account:self.account.clone(), original_secret:secret.clone(),
            id:id.clone(),agent:crate::server::core::user_agent::override_value(
                "codearts", record["public"]["userAgent"].as_str().unwrap_or(""),
            ).to_string(),client:heat_client,_slot:slot };
        let stop = CancellationToken::new();
        let ended = Arc::new(Notify::new());
        let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let owner = Session {id:id.clone(),client,stop:stop.clone(),ended:ended.clone(),completed:completed.clone()};
        self.codearts_session = Some(owner);
        let call_ended = call.ended_token();
        let runtime = self.shared.cancel.clone();
        let call_deadline = self.call_deadline;
        let (sent,received) = tokio::sync::oneshot::channel();
        crate::spawn_task(async move {
            let first = heartbeat.send("busy").await;
            let accepted = first.is_ok();
            let _ = sent.send(first);
            if accepted {
                loop {
                    tokio::select! { biased;
                        _ = stop.cancelled() => break,
                        _ = call_ended.cancelled() => break,
                        _ = runtime.cancelled() => break,
                        _ = tokio::time::sleep_until(call_deadline) => break,
                        _ = tokio::time::sleep(Duration::from_secs(30)) => { if heartbeat.send("busy").await.is_err() { break; } }
                    }
                }
            }
            if heartbeat.send("idle").await.is_err() { crate::server::logging::log("[CodeArts]","本次会话注销未获上游确认，未重试或注销其他会话"); }
            drop(heartbeat);
            completed.store(true,std::sync::atomic::Ordering::Release);
            ended.notify_waiters();
        });
        received.await.map_err(|_| invalid())??;
        Ok(json!({"id":id}))
    }
}

impl Heartbeat {
    async fn send(&self,status: &str) -> Result<(),proto::WireError> {
        let shared = self.shared.upgrade().ok_or_else(invalid)?;
        let record = shared.callbacks.store_get("codearts".into(), self.account.clone()).await?;
        if record["provider"] != "codearts"
            || record["public"]["enabled"] == false
            || needs_relogin(&record)
            || !same_codearts_session(&self.original_secret, &record["secret"])
        {
            return Err(invalid());
        }
        let current_secret = &record["secret"];
        let access = secret_field(current_secret, "access_key_id")?;
        let secret = secret_field(current_secret, "secret_access_key")?;
        let security = secret_field(current_secret, "security_token")?;
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let mut random = [0u8;16]; getrandom::getrandom(&mut random).map_err(|_| invalid())?;
        let trace = format!("{:032x}",u128::from_be_bytes(random));
        let mut headers = vec![("content-type","application/json".to_string()),("accept","application/json".to_string()),
            ("x-language","en-us".to_string()),("x-client-type","kernel".to_string()),("user-session-id",self.id.clone()),
            ("x-snap-traceid",trace),("x-security-token",security.to_string()),("x-sdk-date",date.clone()),
            ("host","snap-access.cn-north-4.myhuaweicloud.com".to_string())];
        headers.sort_by_key(|(name,_)| *name);
        let names = headers.iter().map(|(name,_)| *name).collect::<Vec<_>>().join(";");
        let canonical = headers.iter().map(|(name,value)| format!("{name}:{}\n",value.trim())).collect::<String>();
        let input = format!("PUT\n{HEARTBEAT}/\nstatus={status}\n{canonical}\n{names}\n{:x}",Sha256::digest(b"{}"));
        let to_sign = format!("SDK-HMAC-SHA256\n{date}\n{:x}",Sha256::digest(input));
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| invalid())?;
        mac.update(to_sign.as_bytes());
        let auth = format!("SDK-HMAC-SHA256 Access={}, SignedHeaders={names}, Signature={:x}",access.as_str(),mac.finalize().into_bytes());
        let client = self.client.clone();
        let mut request = client.put(format!("{ORIGIN}{HEARTBEAT}?status={status}")).body("{}").header("authorization",auth);
        for (name,value) in headers { request = request.header(name,value); }
        if !self.agent.is_empty() { request = request.header("user-agent",&self.agent); }
        let result = tokio::time::timeout(Duration::from_secs(20),async {
            let response = request.send().await.map_err(|_| invalid())?;
            let status = response.status().as_u16();
            let mut response = response;
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
                if bytes.len() + chunk.len() > 64 * 1024 { return Err(invalid()); } bytes.extend_from_slice(&chunk);
            }
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            if status != 200 || value["status"] != "ok" { return Err(invalid()); }
            Ok(())
        }).await.map_err(|_| invalid())?;
        result
    }
}
fn invalid() -> proto::WireError { proto::WireError::with_code("CodeArts 本次会话准备或心跳未完成，未使用其他账号或旧会话","codearts_session_unavailable") }

/// 每个账号一条心跳保活连接。只缓存 `reqwest::Client`（内部持有连接池），
/// 不缓存会话 id、不缓存账号凭据 —— 每次心跳仍然重新签名、重新读取账号。
/// 直连路径才启用；代理路径退回零池客户端（本机桥租约不适合长期持有）。
static HEARTBEAT_CLIENTS: OnceLock<Mutex<HashMap<String, reqwest::Client>>> = OnceLock::new();

/// 缓存条数上限。每个客户端只留一条空闲连接，到上限就整表清空（不做 LRU）。
const HEARTBEAT_CLIENT_CAP: usize = 256;

async fn heartbeat_client(
    account: &str,
    path: SelectedPath,
    fallback: &FrozenHttpClient,
) -> Result<reqwest::Client, String> {
    if !path.is_direct() {
        return fallback.client().cloned();
    }
    let items = HEARTBEAT_CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
    cached_client(items, account, crate::server::core::egress::managed::build_heartbeat_client(path)).await
}

/// 同一个账号复用缓存里的客户端，没有才等 `build` 造一个。`build` 在锁外跑（它要 await），
/// 锁只覆盖「查一下」和「放回去」两小段，不跨 await。
async fn cached_client<F>(
    items: &Mutex<HashMap<String, reqwest::Client>>,
    account: &str,
    build: F,
) -> Result<reqwest::Client, String>
where
    F: std::future::Future<Output = Result<reqwest::Client, String>>,
{
    if let Ok(items) = items.lock() {
        if let Some(client) = items.get(account) {
            return Ok(client.clone());
        }
    }
    let client = build.await?;
    if let Ok(mut items) = items.lock() {
        if items.len() >= HEARTBEAT_CLIENT_CAP {
            items.clear();
        }
        items.insert(account.to_string(), client.clone());
    }
    Ok(client)
}

#[cfg(test)]
mod tests {
    use std::future::ready;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// 同一个账号第二次起直接复用缓存里的客户端，不再新建
    #[tokio::test]
    async fn the_same_account_reuses_its_cached_client() {
        let items = Mutex::new(HashMap::new());
        let built = AtomicUsize::new(0);
        // 计数放在 async 块里：只在 `build` 真被执行时加一，命中缓存时不会加
        let build = || {
            let built = &built;
            async move {
                built.fetch_add(1, Ordering::SeqCst);
                Ok::<reqwest::Client, String>(reqwest::Client::new())
            }
        };
        let _first = cached_client(&items, "account-a", build()).await.expect("应造出客户端");
        let _second = cached_client(&items, "account-a", build()).await.expect("应复用客户端");
        assert_eq!(built.load(Ordering::SeqCst), 1, "同一账号只该造一次");
        assert_eq!(items.lock().unwrap().len(), 1);
    }

    /// 不同账号各用各的客户端，互不串
    #[tokio::test]
    async fn different_accounts_do_not_share_a_client() {
        let items = Mutex::new(HashMap::new());
        let built = AtomicUsize::new(0);
        let build = || {
            let built = &built;
            async move {
                built.fetch_add(1, Ordering::SeqCst);
                Ok::<reqwest::Client, String>(reqwest::Client::new())
            }
        };
        cached_client(&items, "account-a", build()).await.expect("应造出客户端");
        cached_client(&items, "account-b", build()).await.expect("应造出客户端");
        assert_eq!(built.load(Ordering::SeqCst), 2);
        assert_eq!(items.lock().unwrap().len(), 2);
    }

    /// 到了上限整表清空：缓存不随账号数无限长大
    #[tokio::test]
    async fn the_cache_is_cleared_once_it_reaches_its_cap() {
        let items = Mutex::new(HashMap::new());
        let build = || ready(Ok(reqwest::Client::new()));
        for index in 0..HEARTBEAT_CLIENT_CAP {
            cached_client(&items, &format!("account-{index}"), build())
                .await
                .expect("应造出客户端");
        }
        assert_eq!(items.lock().unwrap().len(), HEARTBEAT_CLIENT_CAP);
        cached_client(&items, "one-more", build()).await.expect("应造出客户端");
        let items = items.lock().unwrap();
        assert_eq!(items.len(), 1, "满了之后只留最新的这一条");
        assert!(items.contains_key("one-more"));
    }

    /// 造客户端失败时什么都不进缓存，下次还会重试
    #[tokio::test]
    async fn a_failed_build_leaves_the_cache_untouched() {
        let items = Mutex::new(HashMap::new());
        let build = || ready(Err("build failed".to_string()));
        assert!(cached_client(&items, "account-a", build()).await.is_err());
        assert!(items.lock().unwrap().is_empty());
    }
}
