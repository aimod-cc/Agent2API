use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::core::{egress, update};
use crate::server::db::Db;
use crate::server::http::ok_json;
use crate::server::logging;
use crate::server::ServerState;

const WEBSITE_ORIGIN: &str = "https://agent2api.dev";
const KV_CLIENT_ID: &str = "voucherClientId";
const KV_CLAIMED_MAP: &str = "voucherClaimedMap";
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const ACTIVE_CACHE_TTL: Duration = Duration::from_secs(300);
const ACTIVE_ERROR_TTL: Duration = Duration::from_secs(60);

struct CachedActiveVoucher {
    data: Value,
    expires_at: Instant,
}

fn active_cache() -> &'static Mutex<Option<CachedActiveVoucher>> {
    static CACHE: OnceLock<Mutex<Option<CachedActiveVoucher>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn read_cached_active() -> Option<Value> {
    let guard = active_cache().lock().ok()?;
    let cached = guard.as_ref()?;
    (Instant::now() < cached.expires_at).then(|| cached.data.clone())
}

fn store_cached_active(data: Value, ttl: Duration) {
    if let Ok(mut guard) = active_cache().lock() {
        *guard = Some(CachedActiveVoucher {
            data,
            expires_at: Instant::now() + ttl,
        });
    }
}

fn invalidate_cached_active() {
    if let Ok(mut guard) = active_cache().lock() {
        *guard = None;
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClaimedRecord {
    code: String,
    invite_url: String,
    claimed_at: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequestBody {
    #[serde(default)]
    campaign_id: String,
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn err_response(status: StatusCode, message: impl Into<String>) -> Response {
    no_store((status, Json(json!({ "success": false, "error": message.into() }))).into_response())
}

fn generate_client_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        let now = logging::now_ms().to_le_bytes();
        bytes[..8].copy_from_slice(&now);
    }
    let mut hex = String::with_capacity(36);
    hex.push_str("a2a-");
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn ensure_client_id(db: Option<&Db>) -> String {
    let Some(db) = db else {
        return generate_client_id();
    };
    if let Some(existing) = db
        .with(|conn| {
            conn.query_row("SELECT value FROM kv WHERE key = ?1", [KV_CLIENT_ID], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .ok()
            .flatten()
        })
        .flatten()
    {
        let trimmed = existing.trim();
        if trimmed.len() >= 8 {
            return trimmed.to_string();
        }
    }
    let generated = generate_client_id();
    let _ = db.with(|conn| {
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [KV_CLIENT_ID, &generated],
        )
    });
    generated
}

fn read_claimed_map(db: Option<&Db>) -> serde_json::Map<String, Value> {
    let Some(db) = db else {
        return serde_json::Map::new();
    };
    db.with(|conn| {
        conn.query_row("SELECT value FROM kv WHERE key = ?1", [KV_CLAIMED_MAP], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .ok()
        .flatten()
    })
    .flatten()
    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    .and_then(|value| value.as_object().cloned())
    .unwrap_or_default()
}

fn save_claimed_record(db: Option<&Db>, campaign_id: &str, record: &ClaimedRecord) {
    let Some(db) = db else {
        return;
    };
    let mut map = read_claimed_map(Some(db));
    if let Ok(val) = serde_json::to_value(record) {
        map.insert(campaign_id.to_string(), val);
    }
    if let Ok(text) = serde_json::to_string(&Value::Object(map)) {
        let _ = db.with(|conn| {
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [KV_CLAIMED_MAP, &text],
            )
        });
    }
}

async fn send_website_json(
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    let url = format!("{WEBSITE_ORIGIN}{path}");
    let mut last_error = "官网福利服务暂不可用".to_string();
    for (label, target) in update::client::resolve_egress_candidates()? {
        let client = egress::resolved_client(target.proxy(), target.system_proxy(), "", &[])?;
        let mut req = client
            .request(method.clone(), &url)
            .timeout(Duration::from_secs(6))
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::USER_AGENT, "Agent2API-Vouchers/1");
        if let Some(payload) = body.as_ref() {
            req = req.json(payload);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let bytes = match resp.bytes().await {
                    Ok(b) if b.len() <= MAX_RESPONSE_BYTES => b,
                    Ok(_) => return Err("官网福利接口响应过大".into()),
                    Err(err) => {
                        last_error = egress::describe_error_detail(&err);
                        continue;
                    }
                };
                let parsed: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| format!("官网福利接口返回异常（HTTP {}）", status.as_u16()))?;
                if status.is_success() {
                    return Ok(parsed);
                }
                let msg = parsed
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("官网福利接口返回 HTTP {}", status.as_u16()));
                if status.is_client_error() {
                    return Err(msg);
                }
                last_error = msg;
                logging::verbose("[Vouchers]", &format!("经 {label} 请求失败：{last_error}"));
            }
            Err(err) => {
                last_error = egress::describe_error_detail(&err);
                logging::verbose("[Vouchers]", &format!("经 {label} 请求失败：{last_error}"));
            }
        }
    }
    Err(last_error)
}

/// `GET /api/vouchers/active`：联网拉取官网最新状态并短时内存缓存，减少切页重复请求；离线或失败时返回 `active: false`，绝不伪造展示。
pub async fn active(State(state): State<ServerState>) -> Response {
    let data = if let Some(cached) = read_cached_active() {
        cached
    } else {
        match send_website_json(reqwest::Method::GET, "/api/vouchers/active", None).await {
            Ok(envelope) => {
                let data = envelope.get("data").cloned().unwrap_or(Value::Null);
                store_cached_active(data.clone(), ACTIVE_CACHE_TTL);
                data
            }
            Err(err) => {
                logging::verbose("[Vouchers]", &format!("拉取福利活动失败（默认不展示）：{err}"));
                store_cached_active(json!({ "active": false }), ACTIVE_ERROR_TTL);
                return no_store(ok_json(json!({ "active": false })));
            }
        }
    };
    let is_active = data.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
    if !is_active {
        return no_store(ok_json(json!({ "active": false })));
    }
    let campaign = data.get("campaign").cloned().unwrap_or(Value::Null);
    let campaign_id = campaign.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let claimed = if !campaign_id.is_empty() {
        read_claimed_map(state.db()).get(campaign_id).cloned()
    } else {
        None
    };
    no_store(ok_json(json!({
        "active": true,
        "campaign": campaign,
        "claimed": claimed,
    })))
}

/// `POST /api/vouchers/claim`：向官网实时领取 1 个兑换码并扣减后台库存，成功后持久化到本地 kv 方便回看。
pub async fn claim(
    State(state): State<ServerState>,
    body: Option<Json<ClaimRequestBody>>,
) -> Response {
    let campaign_id = body
        .map(|Json(b)| b.campaign_id.trim().to_string())
        .unwrap_or_default();
    let client_id = ensure_client_id(state.db());
    let payload = json!({
        "clientId": client_id,
        "campaignId": campaign_id,
    });
    let envelope = match send_website_json(reqwest::Method::POST, "/api/vouchers/claim", Some(payload)).await {
        Ok(val) => val,
        Err(err) => return err_response(StatusCode::BAD_GATEWAY, err),
    };
    invalidate_cached_active();
    let data = envelope.get("data").cloned().unwrap_or(Value::Null);
    let claimed = data.get("claimed").and_then(|v| v.as_bool()).unwrap_or(false);
    if claimed {
        let code = data.get("code").and_then(|v| v.as_str()).unwrap_or("").trim();
        let cid = data.get("campaignId").and_then(|v| v.as_str()).unwrap_or(&campaign_id).trim();
        let invite_url = data.get("inviteUrl").and_then(|v| v.as_str()).unwrap_or("").trim();
        if !code.is_empty() && !cid.is_empty() {
            save_claimed_record(
                state.db(),
                cid,
                &ClaimedRecord {
                    code: code.to_string(),
                    invite_url: invite_url.to_string(),
                    claimed_at: logging::now_ms(),
                },
            );
        }
    }
    no_store(ok_json(data))
}
