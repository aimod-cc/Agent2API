use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::core::{account_store::AccountStore, providers};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub provider: String,
    pub provider_label: String,
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    pub status: String,
    pub message: Option<String>,
    pub count: Option<u64>,
    pub refreshed_at: Option<i64>,
    pub expires_before: Option<i64>,
    pub expires_after: Option<i64>,
    pub credential_changed: Option<bool>,
    pub duration_ms: Option<i64>,
    pub fixed: Option<bool>,
    pub retry_at: Option<i64>,
    #[serde(default)]
    pub forced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup_prompt: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub task_id: String,
    pub source: String,
    pub retry_of: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub duration_ms: Option<i64>,
    pub status: String,
    pub refreshed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub total: usize,
    pub error: Option<String>,
    pub metadata: Option<Item>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub run: Run,
    pub results: Vec<Item>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Query {
    pub task_id: String,
    pub source: String,
    pub status: String,
    pub keyword: String,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone)]
pub struct AccountSnapshot {
    pub name: String,
    pub expires_at: Option<i64>,
}

fn account_snapshot(account: &Value) -> Option<(String, AccountSnapshot)> {
    let id = account.get("id")?.as_str()?;
    let name = if account.get("nameCustom").and_then(Value::as_bool) == Some(true) {
        text(account, "name")
    } else {
        ["nickname", "name", "email"]
            .into_iter()
            .find_map(|key| text(account, key))
    }
    .unwrap_or_else(|| id.to_string());
    let expires_at = [
        "accessTokenExpiresAt",
        "tokenExpiresAt",
        "expiresAt",
        "tokenExpireAt",
    ]
    .into_iter()
    .find_map(|key| millis(account.get(key)));
    Some((id.to_string(), AccountSnapshot { name, expires_at }))
}

pub fn accounts(store: &AccountStore) -> HashMap<String, AccountSnapshot> {
    store.list_accounts()["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(account_snapshot)
        .collect()
}

/// 仅读取并投影目标账号快照，避免单账号刷新时扫描全部账号。
pub fn account(store: &AccountStore, id: &str) -> HashMap<String, AccountSnapshot> {
    store
        .public_account_snapshot(id)
        .as_ref()
        .and_then(account_snapshot)
        .into_iter()
        .collect()
}

pub fn item(raw: &Value, index: usize, snapshots: &HashMap<String, AccountSnapshot>) -> Item {
    let provider = text(raw, "provider").unwrap_or_default();
    let account_id = text(raw, "accountId").or_else(|| text(raw, "id"));
    let snapshot = account_id.as_ref().and_then(|id| snapshots.get(id));
    let status = match raw.get("status").and_then(Value::as_str) {
        Some("refreshed") => "refreshed",
        Some("skipped") => "skipped",
        _ => "failed",
    };
    Item {
        id: index.to_string(),
        provider_label: text(raw, "providerLabel")
            .unwrap_or_else(|| providers::label_of(&provider)),
        provider,
        account_id,
        account_name: snapshot
            .map(|account| account.name.clone())
            .or_else(|| text(raw, "accountName")),
        status: status.to_string(),
        message: text(raw, "message").map(|message| safe_message(&message)),
        count: raw.get("count").and_then(Value::as_u64),
        refreshed_at: millis(raw.get("refreshedAt")),
        expires_before: millis(raw.get("expiresBefore"))
            .or_else(|| snapshot.and_then(|account| account.expires_at)),
        expires_after: millis(raw.get("expiresAfter")).or_else(|| {
            (status == "skipped")
                .then(|| snapshot.and_then(|account| account.expires_at))
                .flatten()
        }),
        credential_changed: raw.get("credentialChanged").and_then(Value::as_bool),
        duration_ms: raw.get("durationMs").and_then(Value::as_i64),
        fixed: raw.get("fixed").and_then(Value::as_bool),
        retry_at: millis(raw.get("retryAt")),
        forced: raw.get("forced").and_then(Value::as_bool).unwrap_or(false),
        current_version: text(raw, "currentVersion"),
        latest_version: text(raw, "latestVersion"),
        change_label: text(raw, "changeLabel"),
        warmup_group: text(raw, "warmupGroup"),
        warmup_model: text(raw, "warmupModel"),
        warmup_prompt: text(raw, "warmupPrompt"),
    }
}

pub fn summary(results: &[Item]) -> (usize, usize, usize) {
    let count = |status: &str| results.iter().filter(|item| item.status == status).count();
    (count("refreshed"), count("skipped"), count("failed"))
}

pub fn status(refreshed: usize, failed: usize, metadata: Option<&Item>) -> &'static str {
    if failed > 0 {
        if refreshed > 0 {
            "partial"
        } else {
            "failed"
        }
    } else if metadata.is_some_and(|item| item.status == "failed") {
        "partial"
    } else if refreshed > 0 || metadata.is_some_and(|item| item.status == "refreshed") {
        "completed"
    } else {
        "skipped"
    }
}

pub fn report(detail: &Detail) -> Value {
    json!({
        "results": detail.results.iter().map(|item| json!({
            "id": item.account_id,
            "provider": item.provider,
            "providerLabel": item.provider_label,
            "accountId": item.account_id,
            "status": item.status,
            "message": item.message,
            "count": item.count,
            "refreshedAt": item.refreshed_at,
            "fixed": item.fixed,
            "retryAt": item.retry_at,
            "durationMs": item.duration_ms,
            "expiresBefore": item.expires_before,
            "expiresAfter": item.expires_after,
            "credentialChanged": item.credential_changed,
        })).collect::<Vec<_>>(),
        "refreshed": detail.run.refreshed,
        "skipped": detail.run.skipped,
        "failed": detail.run.failed,
        "runId": detail.run.id,
    })
}

pub fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

fn millis(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    let number = value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()));
    if let Some(number) = number.filter(|number| number.is_finite() && *number > 0.0) {
        return Some(if number < 100_000_000_000.0 {
            number * 1000.0
        } else {
            number
        } as i64);
    }
    value
        .as_str()
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.timestamp_millis())
}

pub fn safe_message(message: &str) -> String {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| [
        r"(?i)\bbearer\s+[^\s,;]+",
        r#"(?i)\b(?:authorization|proxy-authorization|cookie|set-cookie)["'\s]*[:=]\s*(?:"[^"]*"|'[^']*'|[^\r\n}]*)"#,
        r#"(?i)(?:access[_-]?token|refresh[_-]?token|id[_-]?token|auth[_-]?token|passport[_-]?token|token|api[_-]?key|password|client[_-]?secret|secret)["'\s]*[:=][\s"']*[^\s"',;&}]+"#,
        r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
        r"\bsk-[A-Za-z0-9_-]{12,}",
        r"[A-Za-z0-9_+/=-]{48,}",
    ].into_iter().filter_map(|pattern| Regex::new(pattern).ok()).collect());
    let mut safe = message.chars().take(4000).collect::<String>();
    for pattern in patterns {
        safe = pattern.replace_all(&safe, "[已隐藏凭证]").into_owned();
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_account_snapshot_matches_full_list_projection() {
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("maintenance-single-account");
        let store = AccountStore::with_db(Some(db));
        let first = store
            .add_account(
                &json!({
                    "auth": { "accessToken": "at-1", "expiresAt": 1_800_000_000_000_i64 },
                    "account": { "uid": "u-1", "nickname": "一号" }
                }),
                None,
                None,
            )
            .expect("应当能建第一个临时账号");
        let second = store
            .add_account(
                &json!({
                    "auth": { "accessToken": "at-2", "expiresAt": 1_900_000_000_000_i64 },
                    "account": { "uid": "u-2", "nickname": "二号" }
                }),
                Some("自定义二号"),
                None,
            )
            .expect("应当能建第二个临时账号");
        let first_id = first["id"].as_str().unwrap();
        let second_id = second["id"].as_str().unwrap();

        let all = accounts(&store);
        let single = account(&store, second_id);
        assert_eq!(single.len(), 1);
        assert_eq!(single[second_id].name, all[second_id].name);
        assert_eq!(single[second_id].expires_at, all[second_id].expires_at);
        assert!(!single.contains_key(first_id));
        assert!(account(&store, "nonexistent-id").is_empty());
    }
}
