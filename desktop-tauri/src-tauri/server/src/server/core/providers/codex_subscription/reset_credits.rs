//! Codex 订阅账号的重置卡（Rate-Limit Reset Credits）查看与安全手动兑换。
//!
//! 严格仅由用户手动点击触发，绝不在转发或定时轮询中自动扣卡。
//! 兑换前将未决的 `redeem_request_id` 与 `credit_id` 持久化到 SQLite `kv` 表，
//! 网络超时或返回未确认状态时重试复用同一个 `redeem_request_id`，避免重复扣卡。

use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

fn generate_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    )
}

use crate::server::config;
use crate::server::core::account_store::AccountStore;
use crate::server::core::usage_query;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::{account, credentials, http};

const PENDING_KV_KEY: &str = "codexResetCreditPending";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRedeem {
    pub redeem_request_id: String,
    pub credit_id: String,
    pub created_at: i64,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetCreditItem {
    pub id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redeemed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redeemed_at_ms: Option<i64>,
    pub expired: bool,
    pub redeemable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetCreditsReport {
    pub account_id: String,
    pub available_count: usize,
    pub total_count: usize,
    pub soonest_expires_at: Option<i64>,
    pub recommended_credit_id: Option<String>,
    pub credits: Vec<ResetCreditItem>,
    pub pending_redeem: Option<PendingRedeem>,
    pub fetched_at: i64,
}

pub(super) fn parse_timestamp_ms(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.timestamp_millis());
        }
        if let Ok(num) = trimmed.parse::<i64>() {
            return normalize_epoch_ms(num);
        }
        return None;
    }
    value.as_i64().and_then(normalize_epoch_ms)
}

fn normalize_epoch_ms(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    if raw < 100_000_000_000 {
        raw.checked_mul(1000)
    } else {
        Some(raw)
    }
}

fn read_pending_map(conn: &Connection) -> Map<String, Value> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM kv WHERE key = ?1",
            params![PENDING_KV_KEY],
            |row| row.get(0),
        )
        .ok();
    raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|val| val.as_object().cloned())
        .unwrap_or_default()
}

fn write_pending_map(conn: &Connection, map: &Map<String, Value>) -> bool {
    let Ok(text) = serde_json::to_string(&Value::Object(map.clone())) else {
        return false;
    };
    conn.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![PENDING_KV_KEY, text],
    )
    .is_ok()
}

fn load_pending(account_id: &str) -> Option<PendingRedeem> {
    let db = config::shared_db()?;
    let entry = db.with(|conn| read_pending_map(conn).get(account_id).cloned())?;
    entry.and_then(|value| serde_json::from_value(value).ok())
}

fn save_pending(account_id: &str, pending: &PendingRedeem) -> Result<(), GatewayError> {
    let Some(db) = config::shared_db() else {
        return Ok(());
    };
    let serialized = serde_json::to_value(pending)
        .map_err(|_| GatewayError::with_status(500, "序列化重置卡防重放记录失败"))?;
    let ok = db
        .with(|conn| {
            let mut map = read_pending_map(conn);
            map.insert(account_id.to_string(), serialized);
            write_pending_map(conn, &map)
        })
        .unwrap_or(false);
    if !ok {
        return Err(GatewayError::with_status(
            500,
            "无法保存重置卡防重放记录，已中止提交以避免重复扣卡",
        ));
    }
    Ok(())
}

fn clear_pending(account_id: &str) {
    let Some(db) = config::shared_db() else {
        return;
    };
    let _ = db.with(|conn| {
        let mut map = read_pending_map(conn);
        if map.remove(account_id).is_some() {
            write_pending_map(conn, &map);
        }
    });
}

fn text_opt(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn normalize_status(raw: Option<String>, expired: bool, has_redeemed: bool) -> String {
    match raw.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("available") | Some("active") => {
            if expired {
                "expired".to_string()
            } else {
                "available".to_string()
            }
        }
        Some("redeemed") | Some("used") | Some("consumed") => "redeemed".to_string(),
        Some("expired") => "expired".to_string(),
        Some(other) if !other.is_empty() => other.to_string(),
        _ if has_redeemed => "redeemed".to_string(),
        _ if expired => "expired".to_string(),
        _ => "unknown".to_string(),
    }
}

fn parse_credits_payload(raw: &Value, now_ms: i64) -> Result<Vec<ResetCreditItem>, GatewayError> {
    let list_value = if let Some(arr) = raw.as_array() {
        arr
    } else if let Some(arr) = raw.get("credits").and_then(Value::as_array) {
        arr
    } else if let Some(arr) = raw
        .pointer("/rate_limit_reset_credits/credits")
        .and_then(Value::as_array)
    {
        arr
    } else if raw.is_object()
        && raw
            .get("available_count")
            .or_else(|| raw.pointer("/rate_limit_reset_credits/available_count"))
            .and_then(Value::as_u64)
            == Some(0)
    {
        return Ok(Vec::new());
    } else {
        return Err(GatewayError::with_status(
            502,
            "Codex 重置卡接口返回格式异常，已中止解析",
        ));
    };

    let mut items = Vec::with_capacity(list_value.len());
    for entry in list_value {
        let Some(obj) = entry.as_object() else {
            return Err(GatewayError::with_status(
                502,
                "Codex 重置卡明细存在非对象条目，已中止解析",
            ));
        };
        let id = text_opt(obj, &["id", "credit_id", "creditId"]);
        let raw_status = text_opt(obj, &["status", "state"]);
        let granted_at = text_opt(obj, &["granted_at", "grantedAt", "created_at", "createdAt"]);
        let granted_at_ms = parse_timestamp_ms(
            obj.get("granted_at")
                .or_else(|| obj.get("grantedAt"))
                .or_else(|| obj.get("created_at"))
                .or_else(|| obj.get("createdAt")),
        );
        let expires_at = text_opt(obj, &["expires_at", "expiresAt"]);
        let expires_at_val = obj.get("expires_at").or_else(|| obj.get("expiresAt"));
        let expires_at_ms = parse_timestamp_ms(expires_at_val);
        // 若存在非空 expires_at 字符串却无法解析为时间，直接报错中止，防止误选卡。
        if expires_at.is_some() && expires_at_ms.is_none() {
            return Err(GatewayError::with_status(
                502,
                "Codex 重置卡过期时间格式无法识别，已中止避免误选",
            ));
        }
        let redeemed_at = text_opt(obj, &["redeemed_at", "redeemedAt", "used_at", "usedAt"]);
        let redeemed_at_ms = parse_timestamp_ms(
            obj.get("redeemed_at")
                .or_else(|| obj.get("redeemedAt"))
                .or_else(|| obj.get("used_at"))
                .or_else(|| obj.get("usedAt")),
        );
        let expired = expires_at_ms.is_some_and(|ts| ts <= now_ms);
        let status = normalize_status(raw_status, expired, redeemed_at.is_some());
        let redeemable = status == "available" && !expired;
        let Some(id) = id else {
            if redeemable {
                return Err(GatewayError::with_status(
                    502,
                    "存在缺少卡片标识的可用重置卡，已中止避免误扣",
                ));
            }
            continue;
        };
        items.push(ResetCreditItem {
            id,
            status,
            reset_type: text_opt(obj, &["reset_type", "resetType"]),
            title: text_opt(obj, &["title", "name", "label"]),
            description: text_opt(obj, &["description", "note", "message"]),
            granted_at,
            granted_at_ms,
            expires_at,
            expires_at_ms,
            redeemed_at,
            redeemed_at_ms,
            expired,
            redeemable,
        });
    }

    // 排序：可用优先；可用卡按 expires_at 最早到期排前（无过期时间排最后）；其余按发放/兑换时间倒序。
    items.sort_by(|a, b| {
        b.redeemable
            .cmp(&a.redeemable)
            .then_with(|| match (a.redeemable, b.redeemable) {
                (true, true) => match (a.expires_at_ms, b.expires_at_ms) {
                    (Some(ea), Some(eb)) => ea.cmp(&eb),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.id.cmp(&b.id),
                },
                _ => b
                    .redeemed_at_ms
                    .or(b.expires_at_ms)
                    .or(b.granted_at_ms)
                    .cmp(&a.redeemed_at_ms.or(a.expires_at_ms).or(a.granted_at_ms)),
            })
    });

    Ok(items)
}

async fn request_with_refresh<F>(
    store: &AccountStore,
    account_id: &str,
    action: &str,
    mut build: F,
) -> Result<(account::Snapshot, http::Reply), GatewayError>
where
    F: FnMut(&account::Snapshot) -> Result<reqwest::RequestBuilder, GatewayError>,
{
    let initial = account::snapshot(store, account_id)?;
    credentials::ensure(store, &initial.id, false).await?;
    let mut snapshot = account::snapshot(store, &initial.id)?;
    let mut reply = http::request(build(&snapshot)?, 2 * 1024 * 1024, action).await?;
    if reply.status == 401 {
        credentials::ensure(store, &snapshot.id, true).await?;
        snapshot = account::snapshot(store, &snapshot.id)?;
        reply = http::request(build(&snapshot)?, 2 * 1024 * 1024, action).await?;
    }
    Ok((snapshot, reply))
}

pub async fn list(store: &AccountStore, account_id: &str) -> Result<ResetCreditsReport, GatewayError> {
    let (snapshot, reply) = request_with_refresh(store, account_id, "查询重置卡", |snap| {
        let mut headers = http::account_headers(&snap.tokens.access, &snap.tokens.account_id);
        headers.push(("Accept".into(), "application/json".into()));
        let req = http::with_headers(
            http::client(snap.proxy.as_ref(), snap.system_proxy)?.get(http::RESET_CREDITS_URL),
            &headers,
        );
        Ok(req)
    })
    .await?;

    if !(200..300).contains(&reply.status) {
        return Err(http::response_error("查询重置卡", &reply));
    }

    let now_ms = logging::now_ms();
    let credits = parse_credits_payload(&reply.body, now_ms)?;
    let available: Vec<&ResetCreditItem> = credits.iter().filter(|item| item.redeemable).collect();
    let soonest_expires_at = available
        .iter()
        .filter_map(|item| item.expires_at_ms)
        .min();
    let recommended_credit_id = available.first().map(|item| item.id.clone());

    let mut pending_redeem = load_pending(&snapshot.id);
    if let Some(pending) = pending_redeem.as_ref() {
        // 若 pending 记录中的卡已经不再处于可兑换列表，说明上次结果已落定或已过期，自动清理。
        if !available.iter().any(|item| item.id == pending.credit_id) {
            clear_pending(&snapshot.id);
            pending_redeem = None;
        }
    }

    Ok(ResetCreditsReport {
        account_id: snapshot.id,
        available_count: available.len(),
        total_count: credits.len(),
        soonest_expires_at,
        recommended_credit_id,
        credits,
        pending_redeem,
        fetched_at: now_ms,
    })
}

pub async fn consume(
    store: &AccountStore,
    account_id: &str,
    requested_credit_id: Option<&str>,
) -> Result<Value, GatewayError> {
    let report = list(store, account_id).await?;
    let target = match requested_credit_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(wanted) => report
            .credits
            .iter()
            .find(|item| item.id == wanted && item.redeemable)
            .cloned()
            .ok_or_else(|| {
                GatewayError::with_status(409, "指定的重置卡当前不可用或已过期，请刷新列表后重试")
            })?,
        None => report
            .credits
            .iter()
            .find(|item| item.redeemable)
            .cloned()
            .ok_or_else(|| GatewayError::with_status(409, "当前没有可用的 Codex 重置卡"))?,
    };

    // 复用同一张卡的未决 redeem_request_id，确保网络超时/不确定响应时重试不会重复扣卡。
    let pending = match load_pending(&report.account_id) {
        Some(existing) if existing.credit_id == target.id => existing,
        _ => {
            let fresh = PendingRedeem {
                redeem_request_id: generate_uuid_v4(),
                credit_id: target.id.clone(),
                created_at: logging::now_ms(),
                expires_at_ms: target.expires_at_ms,
            };
            save_pending(&report.account_id, &fresh)?;
            fresh
        }
    };

    let payload = json!({
        "redeem_request_id": pending.redeem_request_id,
        "credit_id": pending.credit_id,
    });

    let (snapshot, reply) = request_with_refresh(store, &report.account_id, "兑换重置卡", |snap| {
        let mut headers = http::account_headers(&snap.tokens.access, &snap.tokens.account_id);
        headers.push(("Accept".into(), "application/json".into()));
        headers.push(("Content-Type".into(), "application/json".into()));
        let req = http::with_headers(
            http::client(snap.proxy.as_ref(), snap.system_proxy)?
                .post(http::RESET_CREDITS_CONSUME_URL)
                .json(&payload),
            &headers,
        );
        Ok(req)
    })
    .await?;

    if !(200..300).contains(&reply.status) {
        // 400/404/409/422 属于明确业务拒绝，清理 pending；5xx 保留 pending 供下次重试复用幂等键。
        if matches!(reply.status, 400 | 404 | 409 | 422) {
            clear_pending(&snapshot.id);
        }
        return Err(http::response_error("兑换重置卡", &reply));
    }

    let code = reply
        .body
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let terminal_known = matches!(
        code,
        "reset" | "already_redeemed" | "nothing_to_reset" | "no_credit"
    );
    if !terminal_known {
        // 响应结构异常或未知状态：保留 pending，避免下次重试换新 UUID 造成重复扣卡。
        return Err(GatewayError::with_status(
            502,
            format!("Codex 兑换重置卡返回未确认状态（{}），已保留防重放记录，请稍后刷新确认", if code.is_empty() { "empty" } else { code }),
        ));
    }

    clear_pending(&snapshot.id);

    if code == "nothing_to_reset" {
        return Ok(json!({
            "ok": false,
            "code": code,
            "message": "当前额度窗口无需重置，重置卡未被消耗",
            "creditId": pending.credit_id,
            "redeemRequestId": pending.redeem_request_id,
            "clearedCooldowns": 0,
            "usageRefreshed": false,
        }));
    }
    if code == "no_credit" {
        return Ok(json!({
            "ok": false,
            "code": code,
            "message": "当前没有可用的重置卡",
            "creditId": pending.credit_id,
            "redeemRequestId": pending.redeem_request_id,
            "clearedCooldowns": 0,
            "usageRefreshed": false,
        }));
    }

    // 兑换成功（reset / already_redeemed）：立即清除该账号在网关路由中的所有限额冷却与垫底状态。
    let model_cleared = store.clear_all_rate_limits(&snapshot.id);
    let provider_cleared = store
        .clear_provider_policy_cooldowns(&snapshot.id)
        .unwrap_or(0);
    let cleared_cooldowns = model_cleared + provider_cleared;

    logging::log(
        "[Codex]",
        &format!(
            "🎟️ 账号 {} 已兑换重置卡 {}（结果：{code}，清除网关冷却 {cleared_cooldowns} 条）",
            snapshot.id, pending.credit_id
        ),
    );

    // 联动刷新一次 /wham/usage，更新面板与路由看到的最新额度。
    let usage_result = usage_query::query_all(store, Some(&snapshot.id)).await.ok();
    let usage_refreshed = usage_result.is_some();

    Ok(json!({
        "ok": true,
        "code": code,
        "message": if code == "already_redeemed" {
            "该重置卡已兑换生效，已刷新额度并清除网关冷却"
        } else {
            "重置卡兑换成功，已刷新额度并解除网关限额冷却"
        },
        "creditId": pending.credit_id,
        "redeemRequestId": pending.redeem_request_id,
        "clearedCooldowns": cleared_cooldowns,
        "usageRefreshed": usage_refreshed,
        "usage": usage_result,
        "list": store.list_visible_accounts(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_credits_sorts_soonest_expiring_first_and_no_expiry_last() {
        let now = 1_780_000_000_000i64;
        let payload = json!({
            "available_count": 3,
            "credits": [
                { "id": "never", "status": "available", "expires_at": null },
                { "id": "later", "status": "available", "expires_at": "2026-08-01T00:00:00Z" },
                { "id": "used", "status": "redeemed", "expires_at": "2026-07-01T00:00:00Z" },
                { "id": "soonest", "status": "available", "expires_at": "2026-07-10T00:00:00Z" }
            ]
        });
        let items = parse_credits_payload(&payload, now).unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].id, "soonest");
        assert!(items[0].redeemable);
        assert_eq!(items[1].id, "later");
        assert!(items[1].redeemable);
        assert_eq!(items[2].id, "never");
        assert!(items[2].redeemable);
        assert_eq!(items[3].id, "used");
        assert!(!items[3].redeemable);
    }

    #[test]
    fn parse_credits_aborts_on_invalid_expiry_format() {
        let payload = json!({
            "credits": [
                { "id": "bad", "status": "available", "expires_at": "not-a-date" }
            ]
        });
        assert!(parse_credits_payload(&payload, 1_780_000_000_000).is_err());
    }
}
