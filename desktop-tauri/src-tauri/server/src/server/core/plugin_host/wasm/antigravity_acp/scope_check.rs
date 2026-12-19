//! 切号前只读探测 Antigravity 账号令牌是否包含新版桌面端 / CLI 要求的 `aicode` 授权范围。
//!
//! - 不修改账号数据库、不写回隔离目录，仅在内存缓存结果（按凭证指纹分键并设 TTL）。
//! - 若访问令牌已过期或缺失，在临时隔离目录用官方 `agy` 换取一次短期令牌后再向 Google `tokeninfo` 校验。
//! - 任何网络、代理或外部工具异常一律静默放行（fail-open），避免误拦正常切号。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroize;

use super::super::desktop_launch::LaunchWarning;
use super::{binary, cli, profile};
use crate::server::core::{
    egress,
    proxies::{self, ProxyResolution},
};

pub const AICODE_SCOPE: &str = "https://www.googleapis.com/auth/aicode";
pub const MISSING_AICODE_SCOPE_CODE: &str = "antigravity_missing_aicode_scope";
pub const MISSING_AICODE_SCOPE_MESSAGE: &str =
    "该账号缺少新版 Antigravity 所需的授权权限（aicode），切号后客户端会自动退出并要求重新登录，建议先在本软件中重新登录。";

const TOKENINFO_URL: &str = "https://www.googleapis.com/oauth2/v3/tokeninfo";
const TOKENINFO_TIMEOUT: Duration = Duration::from_secs(5);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(12);
const TOTAL_PRECHECK_TIMEOUT: Duration = Duration::from_secs(16);
const EXPIRY_LEAD_MS: i64 = 30_000;
const POSITIVE_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const STALE_KEY_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Copy)]
struct CachedScope {
    has_aicode: bool,
    expires_at: Instant,
}

enum TokenInfoResult {
    ScopePresent(bool),
    Unauthorized,
    Indeterminate,
}

fn cache() -> &'static Mutex<HashMap<String, CachedScope>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedScope>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn should_check(provider: &str, client_id: &str) -> bool {
    provider == "antigravity" && matches!(client_id, "classic" | "cli" | "cli-linux")
}

fn missing_aicode_warning() -> LaunchWarning {
    LaunchWarning {
        code: MISSING_AICODE_SCOPE_CODE.to_string(),
        message: MISSING_AICODE_SCOPE_MESSAGE.to_string(),
        action: Some("relogin".to_string()),
    }
}

fn token_cache_key(refresh_token: &str, access_token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"aicode-scope-v1\0");
    hasher.update((refresh_token.len() as u64).to_be_bytes());
    hasher.update(refresh_token.as_bytes());
    hasher.update(b"\0");
    hasher.update((access_token.len() as u64).to_be_bytes());
    hasher.update(access_token.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn read_cache(key: &str) -> Option<bool> {
    let now = Instant::now();
    let mut guard = cache().lock().ok()?;
    let entry = guard.get(key).copied()?;
    if entry.expires_at > now {
        Some(entry.has_aicode)
    } else {
        guard.remove(key);
        None
    }
}

fn write_cache(key: String, has_aicode: bool, ttl: Duration) {
    let now = Instant::now();
    let Ok(mut guard) = cache().lock() else {
        return;
    };
    if guard.len() >= MAX_CACHE_ENTRIES {
        guard.retain(|_, entry| entry.expires_at > now);
        if guard.len() >= MAX_CACHE_ENTRIES {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
    }
    guard.insert(
        key,
        CachedScope {
            has_aicode,
            expires_at: now + ttl,
        },
    );
}

fn has_aicode_scope_from_json(value: &Value) -> Option<bool> {
    let scope_text = value.get("scope").and_then(Value::as_str)?.trim();
    if scope_text.is_empty() {
        return None;
    }
    Some(
        scope_text
            .split_ascii_whitespace()
            .any(|item| item == AICODE_SCOPE),
    )
}

fn select_freshest_snapshot(
    mut db_snap: profile::TokenSnapshot,
    disk_snap: Option<profile::TokenSnapshot>,
) -> profile::TokenSnapshot {
    if let Some(disk) = disk_snap {
        let same_refresh =
            !db_snap.refresh_token.is_empty() && disk.refresh_token == db_snap.refresh_token;
        let newer_on_disk = disk
            .expires_at_ms
            .is_some_and(|at| at > db_snap.expires_at_ms.unwrap_or(0));
        if same_refresh && !disk.access_token.is_empty() && (db_snap.access_token.is_empty() || newer_on_disk) {
            db_snap.access_token = disk.access_token;
            db_snap.expires_at_ms = disk.expires_at_ms;
        }
    }
    db_snap
}

fn resolve_http_and_agy_proxy(raw_proxy: &Value) -> Option<(std::sync::Arc<reqwest::Client>, profile::ProxyEnv)> {
    let raw_opt = (!raw_proxy.is_null()).then_some(raw_proxy);
    if proxies::is_direct_config(raw_opt) {
        return Some((
            egress::client_for_policy(None, false),
            profile::ProxyEnv {
                url: None,
                direct: true,
                inherit_system: false,
            },
        ));
    }
    match proxies::resolve_account_proxy(raw_opt) {
        Some(ProxyResolution::Resolved(resolved)) => {
            let client = egress::client_for_policy(Some(&resolved), false);
            let proxy_url = profile::proxy_url_string(&resolved).ok();
            Some((
                client,
                profile::ProxyEnv {
                    url: proxy_url,
                    direct: false,
                    inherit_system: false,
                },
            ))
        }
        Some(ProxyResolution::Failed(_)) => None,
        None => Some((
            egress::client_for_policy(None, true),
            profile::ProxyEnv {
                url: None,
                direct: false,
                inherit_system: true,
            },
        )),
    }
}

async fn query_tokeninfo(client: &reqwest::Client, access_token: &str) -> TokenInfoResult {
    let token = access_token.trim();
    if token.is_empty() || token.chars().any(char::is_control) {
        return TokenInfoResult::Unauthorized;
    }
    let response = match client
        .get(TOKENINFO_URL)
        .bearer_auth(token)
        .timeout(TOKENINFO_TIMEOUT)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(_) => return TokenInfoResult::Indeterminate,
    };
    let status = response.status().as_u16();
    if matches!(status, 400 | 401) {
        return TokenInfoResult::Unauthorized;
    }
    if status != 200 {
        return TokenInfoResult::Indeterminate;
    }
    let body = match response.json::<Value>().await {
        Ok(json) => json,
        Err(_) => return TokenInfoResult::Indeterminate,
    };
    match has_aicode_scope_from_json(&body) {
        Some(present) => TokenInfoResult::ScopePresent(present),
        None => TokenInfoResult::Indeterminate,
    }
}

async fn refresh_ephemeral_access_token(
    snap: &profile::TokenSnapshot,
    proxy: &profile::ProxyEnv,
) -> Option<String> {
    if snap.refresh_token.trim().is_empty() {
        return None;
    }
    let agy = binary::discover(None).ok()?;
    let work = tempfile::Builder::new()
        .prefix("a2a-agy-scope-")
        .tempdir()
        .ok()?;
    let prof_dir = work.path().join("profile");
    profile::ensure_private_dir(&prof_dir).ok()?;
    let blockers = cli::create_browser_blocker_dir(work.path()).ok()?;
    profile::write_token_snapshot(&prof_dir, snap, true).ok()?;

    let args = vec![format!("--gemini_dir={}", prof_dir.display()), "models".into()];
    let cancel = CancellationToken::new();
    let out = cli::run_agy_oneshot(
        &agy.path,
        &args,
        work.path(),
        proxy,
        &blockers,
        REFRESH_TIMEOUT,
        &cancel,
    )
    .await
    .ok()?;
    if out.code != 0 {
        return None;
    }
    let fresh = profile::read_token_file(&prof_dir).ok()??;
    (!fresh.access_token.is_empty()).then_some(fresh.access_token)
}

async fn probe_has_aicode_scope(
    account_id: &str,
    secret: &Value,
    raw_proxy: &Value,
) -> Option<bool> {
    let db_snap = profile::extract_secret_snapshot(secret).ok()?;
    if db_snap.refresh_token.is_empty() && db_snap.access_token.is_empty() {
        return None;
    }
    let disk_snap = profile::account_dir(account_id)
        .ok()
        .and_then(|dir| profile::read_token_file(&dir).ok().flatten());
    let mut snap = select_freshest_snapshot(db_snap, disk_snap);

    let initial_key = token_cache_key(&snap.refresh_token, &snap.access_token);
    if let Some(cached) = read_cache(&initial_key) {
        snap.access_token.zeroize();
        snap.refresh_token.zeroize();
        snap.id_token.zeroize();
        return Some(cached);
    }

    let (client, proxy_env) = resolve_http_and_agy_proxy(raw_proxy)?;
    let now_ms = crate::server::logging::now_ms();
    let likely_valid = !snap.access_token.is_empty()
        && snap
            .expires_at_ms
            .is_none_or(|ms| ms > now_ms.saturating_add(EXPIRY_LEAD_MS));

    let mut result = if likely_valid {
        query_tokeninfo(&client, &snap.access_token).await
    } else {
        TokenInfoResult::Unauthorized
    };

    let mut fresh_access_token = String::new();
    if matches!(result, TokenInfoResult::Unauthorized) {
        if let Some(refreshed) = refresh_ephemeral_access_token(&snap, &proxy_env).await {
            fresh_access_token = refreshed;
            let fresh_key = token_cache_key(&snap.refresh_token, &fresh_access_token);
            if let Some(cached) = read_cache(&fresh_key) {
                write_cache(initial_key, cached, STALE_KEY_CACHE_TTL);
                fresh_access_token.zeroize();
                snap.access_token.zeroize();
                snap.refresh_token.zeroize();
                snap.id_token.zeroize();
                return Some(cached);
            }
            result = query_tokeninfo(&client, &fresh_access_token).await;
            if let TokenInfoResult::ScopePresent(has_aicode) = result {
                let ttl = if has_aicode {
                    POSITIVE_CACHE_TTL
                } else {
                    NEGATIVE_CACHE_TTL
                };
                write_cache(fresh_key, has_aicode, ttl);
                write_cache(initial_key, has_aicode, STALE_KEY_CACHE_TTL);
                fresh_access_token.zeroize();
                snap.access_token.zeroize();
                snap.refresh_token.zeroize();
                snap.id_token.zeroize();
                return Some(has_aicode);
            }
        }
    }

    let outcome = match result {
        TokenInfoResult::ScopePresent(has_aicode) => {
            let ttl = if has_aicode {
                POSITIVE_CACHE_TTL
            } else {
                NEGATIVE_CACHE_TTL
            };
            write_cache(initial_key, has_aicode, ttl);
            Some(has_aicode)
        }
        TokenInfoResult::Unauthorized | TokenInfoResult::Indeterminate => None,
    };

    fresh_access_token.zeroize();
    snap.access_token.zeroize();
    snap.refresh_token.zeroize();
    snap.id_token.zeroize();
    outcome
}

/// 切号准备阶段的权限预检：仅对 Antigravity 桌面端 / CLI 探测是否缺少新版 `aicode` 权限。
pub(crate) async fn check_launch_warnings(
    provider: &str,
    client_id: &str,
    account_id: &str,
    secret: &Value,
    raw_proxy: &Value,
) -> Vec<LaunchWarning> {
    if !should_check(provider, client_id) {
        return Vec::new();
    }
    let probed = tokio::time::timeout(
        TOTAL_PRECHECK_TIMEOUT,
        probe_has_aicode_scope(account_id, secret, raw_proxy),
    )
    .await
    .ok()
    .flatten();
    match probed {
        Some(false) => vec![missing_aicode_warning()],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_tokeninfo_scopes_strictly_without_false_positives() {
        assert_eq!(
            has_aicode_scope_from_json(&json!({
                "scope": "openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/aicode"
            })),
            Some(true)
        );
        assert_eq!(
            has_aicode_scope_from_json(&json!({
                "scope": "openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/cclog"
            })),
            Some(false)
        );
        // 避免前缀误判：aicode.readonly 不等价于 aicode
        assert_eq!(
            has_aicode_scope_from_json(&json!({
                "scope": "openid https://www.googleapis.com/auth/aicode.readonly"
            })),
            Some(false)
        );
        // 空字符串或缺失字段一律按不确定放行（fail-open）
        assert_eq!(has_aicode_scope_from_json(&json!({ "scope": "" })), None);
        assert_eq!(has_aicode_scope_from_json(&json!({ "aud": "123" })), None);
    }

    #[test]
    fn filters_only_antigravity_desktop_and_cli_clients() {
        assert!(should_check("antigravity", "classic"));
        assert!(should_check("antigravity", "cli"));
        assert!(should_check("antigravity", "cli-linux"));
        assert!(!should_check("antigravity", "ide"));
        assert!(!should_check("workbuddy", "classic"));
        assert!(!should_check("kiro", "cli"));
    }

    #[test]
    fn cache_key_changes_when_tokens_rotate_and_caches_per_pair() {
        let key_old = token_cache_key("1//old-refresh", "ya29.old");
        let key_new = token_cache_key("1//new-refresh", "ya29.new");
        assert_ne!(key_old, key_new);
        write_cache(key_old.clone(), false, Duration::from_secs(60));
        assert_eq!(read_cache(&key_old), Some(false));
        assert_eq!(read_cache(&key_new), None);
        write_cache(key_new.clone(), true, Duration::from_secs(60));
        assert_eq!(read_cache(&key_new), Some(true));
    }

    #[test]
    fn selects_freshest_disk_access_token_only_when_refresh_matches() {
        let db = profile::TokenSnapshot {
            access_token: "ya29.old".into(),
            refresh_token: "1//same".into(),
            expires_at_ms: Some(1_000),
            id_token: String::new(),
            email: "a@example.com".into(),
        };
        let disk_newer = profile::TokenSnapshot {
            access_token: "ya29.fresh".into(),
            refresh_token: "1//same".into(),
            expires_at_ms: Some(2_000),
            id_token: String::new(),
            email: "a@example.com".into(),
        };
        let merged = select_freshest_snapshot(db.clone(), Some(disk_newer));
        assert_eq!(merged.access_token, "ya29.fresh");
        assert_eq!(merged.expires_at_ms, Some(2_000));

        let disk_other = profile::TokenSnapshot {
            access_token: "ya29.other".into(),
            refresh_token: "1//different".into(),
            expires_at_ms: Some(9_000),
            id_token: String::new(),
            email: "b@example.com".into(),
        };
        let kept = select_freshest_snapshot(db, Some(disk_other));
        assert_eq!(kept.access_token, "ya29.old");
    }

    #[test]
    fn missing_aicode_warning_serializes_with_relogin_action() {
        let warning = missing_aicode_warning();
        let value = serde_json::to_value(&warning).expect("serialize warning");
        assert_eq!(value["code"], MISSING_AICODE_SCOPE_CODE);
        assert_eq!(value["action"], "relogin");
        assert!(value["message"].as_str().is_some_and(|s| s.contains("重新登录")));
    }
}
