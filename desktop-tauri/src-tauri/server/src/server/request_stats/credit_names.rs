//! 积分报表账号身份解析：为每个账号补齐展示名与归属提供商。
//!
//! 优先级与兜底链路：
//! 1. 先读所选区间内 `request_daily.account_stats` 的快照（与 `Top 账号` 口径对齐）；
//! 2. 再用当前账号表补齐区间内没发过请求（或缺展示名 / 提供商）的账号：
//!    - 路由层传入的缓存公开账号（零解密、零 SQL 开销），或
//!    - 直接解密读取 `accounts.data`（兼容 `enc1:` 密文与历史明文）；
//! 3. 若积分名册里仍有账号缺名（例如账号已删且近期没发过请求），按日期倒序从历史
//!    `request_daily` 找回最近一次快照名与提供商，找齐即停。

use std::collections::{BTreeMap, HashSet};

use rusqlite::Connection;

use super::{record, report};
use crate::server::core::account_store::{sql as account_sql, store_view};
use crate::server::core::credit_snapshots::AccountIdentity;

/// 由路由层从 `AccountStore::routing_snapshot()` 提取的在库账号摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreditAccountHint {
    pub id: String,
    pub label: String,
    pub provider: String,
}

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [name],
        |_| Ok(()),
    )
    .map(|_| true)
    .or_else(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => Ok(false),
        other => Err(other),
    })
}

fn is_unresolved_label(id: &str, label: &str) -> bool {
    let trimmed = label.trim();
    trimmed.is_empty() || trimmed == id
}

fn apply_daily_rows<'a>(
    rows: impl Iterator<Item = rusqlite::Result<String>>,
    identities: &mut BTreeMap<String, AccountIdentity>,
    filter: Option<&mut HashSet<String>>,
) -> rusqlite::Result<()> {
    let mut filter = filter;
    for text in rows {
        let Ok(accounts) = serde_json::from_str::<Vec<record::AccountAccum>>(&text?) else {
            continue;
        };
        for account in accounts {
            if account.account_id.is_empty() {
                continue;
            }
            if let Some(missing) = filter.as_deref() {
                if !missing.contains(&account.account_id) {
                    continue;
                }
            }
            let name = account.account_name.trim();
            let provider = report::effective_account_provider(&account.account_id, &account.provider);
            if name.is_empty() && provider.is_empty() {
                continue;
            }
            let entry = identities.entry(account.account_id.clone()).or_default();
            if filter.is_some() {
                if is_unresolved_label(&account.account_id, &entry.label) && !name.is_empty() {
                    entry.label = name.to_string();
                }
                if entry.provider.is_empty() && !provider.is_empty() {
                    entry.provider = provider.to_string();
                }
            } else {
                if !name.is_empty() {
                    entry.label = name.to_string();
                }
                if !provider.is_empty() {
                    entry.provider = provider.to_string();
                }
            }
            if let Some(missing) = filter.as_deref_mut() {
                if !is_unresolved_label(&account.account_id, &entry.label) && !entry.provider.is_empty() {
                    missing.remove(&account.account_id);
                }
            }
        }
        if filter.as_deref().is_some_and(HashSet::is_empty) {
            break;
        }
    }
    Ok(())
}

fn merge_account_hint(
    identities: &mut BTreeMap<String, AccountIdentity>,
    id: &str,
    label: &str,
    provider: &str,
) {
    if id.is_empty() {
        return;
    }
    let effective_provider = report::effective_account_provider(id, provider);
    let label_trimmed = label.trim();
    if label_trimmed.is_empty() && effective_provider.is_empty() {
        return;
    }
    let entry = identities.entry(id.to_string()).or_default();
    if is_unresolved_label(id, &entry.label) && !is_unresolved_label(id, label_trimmed) {
        entry.label = label_trimmed.to_string();
    } else if entry.label.is_empty() && !label_trimmed.is_empty() {
        entry.label = label_trimmed.to_string();
    }
    if !effective_provider.is_empty() {
        entry.provider = effective_provider.to_string();
    }
}

fn merge_live_accounts_from_db(
    conn: &Connection,
    identities: &mut BTreeMap<String, AccountIdentity>,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("SELECT id, provider, data FROM accounts")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1).unwrap_or_default(),
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (id, sql_provider, data) = row?;
        match account_sql::decode_data(&data) {
            Ok(record) => {
                let label = store_view::display_name_of_record(&record);
                let provider = record.provider();
                merge_account_hint(identities, &id, &label, &provider);
            }
            Err(_) => {
                merge_account_hint(identities, &id, "", &sql_provider);
            }
        }
    }
    Ok(())
}

fn unresolved_credit_accounts(
    conn: &Connection,
    identities: &BTreeMap<String, AccountIdentity>,
) -> rusqlite::Result<HashSet<String>> {
    if !table_exists(conn, "account_credit_seen")? {
        return Ok(HashSet::new());
    }
    let mut stmt = conn.prepare("SELECT account_id FROM account_credit_seen")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut missing = HashSet::new();
    for row in rows {
        let id = row?;
        let needs_more = match identities.get(&id) {
            None => true,
            Some(item) => is_unresolved_label(&id, &item.label) || item.provider.is_empty(),
        };
        if needs_more {
            missing.insert(id);
        }
    }
    Ok(missing)
}

pub(super) fn resolve(
    conn: &Connection,
    start_key: &str,
    end_key: &str,
    live_hints: Option<&[CreditAccountHint]>,
) -> rusqlite::Result<BTreeMap<String, AccountIdentity>> {
    let mut identities = BTreeMap::new();

    // 1. 所选区间内的请求聚合（与 Top 账号同一套快照口径）
    let mut range_stmt = conn.prepare(
        "SELECT account_stats FROM request_daily WHERE date >= ?1 AND date <= ?2 ORDER BY date ASC",
    )?;
    let range_rows = range_stmt.query_map([start_key, end_key], |row| row.get::<_, String>(0))?;
    apply_daily_rows(range_rows, &mut identities, None)?;

    // 2. 在库账号（优先使用路由缓存，直调/单测场景则解密读取 accounts 表）
    if let Some(hints) = live_hints {
        for hint in hints {
            merge_account_hint(&mut identities, &hint.id, &hint.label, &hint.provider);
        }
    } else {
        merge_live_accounts_from_db(conn, &mut identities)?;
    }

    // 3. 仍未补齐的积分账号（如已删除账号）：仅在确有缺口时按日期倒序扫描区间外记录
    let mut missing = unresolved_credit_accounts(conn, &identities)?;
    if !missing.is_empty() {
        let mut hist_stmt = conn.prepare(
            "SELECT account_stats FROM request_daily WHERE date < ?1 OR date > ?2 ORDER BY date DESC",
        )?;
        let hist_rows = hist_stmt.query_map([start_key, end_key], |row| row.get::<_, String>(0))?;
        apply_daily_rows(hist_rows, &mut identities, Some(&mut missing))?;
    }

    for (id, entry) in &mut identities {
        if entry.provider.is_empty() {
            if let Some(provider) = report::infer_provider_from_account_id(id) {
                entry.provider = provider.to_string();
            }
        }
    }

    Ok(identities)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::crypto::{self, SecretScope};
    use crate::server::db::test_temp::TempDb;
    use serde_json::json;

    #[test]
    fn resolves_encrypted_accounts_without_requests_in_range_and_deleted_history() {
        crate::test_support::isolated(
            concat!(module_path!(), "::resolves_encrypted_accounts_without_requests_in_range_and_deleted_history"),
            || {
                let (db, _guard) = TempDb::open("credit-names-resolve");
                db.with(|conn| {
                    // 1. 区间内有请求：沿用 request_daily 名称与提供商
                    let today_stats = json!([{
                        "accountId": "wb-today",
                        "accountName": "130****4229",
                        "provider": "workbuddy",
                        "requests": 3,
                        "successful": 3,
                        "tokens": 100
                    }])
                    .to_string();
                    conn.execute(
                        "INSERT INTO request_daily (date, requests, successful, tokens, account_stats)
                         VALUES ('2026-12-17', 3, 3, 100, ?1)",
                        [today_stats],
                    )
                    .unwrap();

                    // 2. 加密在库账号（区间内没有请求）：必须能解开 enc1: 拿到展示名与提供商
                    let enc_payload = json!({
                        "id": "wb-encrypted-id-0000e108d0",
                        "provider": "workbuddy-intl",
                        "nickname": "一颗苹果",
                        "uid": "u-1"
                    })
                    .to_string();
                    let sealed = crypto::seal(enc_payload.as_bytes(), SecretScope::Accounts).unwrap();
                    conn.execute(
                        "INSERT INTO accounts (id, provider, priority, enabled, added_at, data)
                         VALUES ('wb-encrypted-id-0000e108d0', 'workbuddy-intl', 0, 1, 0, ?1)",
                        [sealed],
                    )
                    .unwrap();

                    // 3. 插件账号（字段在 pluginPublic）：也能提取展示名
                    let plugin_payload = json!({
                        "id": "ca-plugin-id-0000f26fb",
                        "provider": "codearts",
                        "pluginSecret": { "token": "secret" },
                        "pluginPublic": { "userId": "dev@example.com", "name": "CodeArts 主号" }
                    })
                    .to_string();
                    let sealed_plugin = crypto::seal(plugin_payload.as_bytes(), SecretScope::Accounts).unwrap();
                    conn.execute(
                        "INSERT INTO accounts (id, provider, priority, enabled, added_at, data)
                         VALUES ('ca-plugin-id-0000f26fb', 'codearts', 1, 1, 0, ?1)",
                        [sealed_plugin],
                    )
                    .unwrap();

                    // 4. 已删除账号：不在 accounts 表，只在更早几天的 request_daily 与 account_credit_seen 中
                    let old_stats = json!([{
                        "accountId": "deleted-acc-adbeda",
                        "accountName": "已删旧号",
                        "provider": "workbuddy",
                        "requests": 1,
                        "successful": 1,
                        "tokens": 50
                    }])
                    .to_string();
                    conn.execute(
                        "INSERT INTO request_daily (date, requests, successful, tokens, account_stats)
                         VALUES ('2026-12-10', 1, 1, 50, ?1)",
                        [old_stats],
                    )
                    .unwrap();
                    conn.execute_batch(
                        "CREATE TABLE IF NOT EXISTS account_credit_seen (account_id TEXT PRIMARY KEY, first_ts INTEGER NOT NULL);
                         INSERT INTO account_credit_seen (account_id, first_ts) VALUES ('deleted-acc-adbeda', 1000);",
                    )
                    .unwrap();

                    let resolved = resolve(conn, "2026-12-17", "2026-12-17", None).unwrap();
                    assert_eq!(
                        resolved.get("wb-today"),
                        Some(&AccountIdentity {
                            label: "130****4229".to_string(),
                            provider: "workbuddy".to_string(),
                        })
                    );
                    assert_eq!(
                        resolved.get("wb-encrypted-id-0000e108d0"),
                        Some(&AccountIdentity {
                            label: "一颗苹果".to_string(),
                            provider: "workbuddy-intl".to_string(),
                        })
                    );
                    assert_eq!(
                        resolved.get("ca-plugin-id-0000f26fb"),
                        Some(&AccountIdentity {
                            label: "CodeArts 主号".to_string(),
                            provider: "codearts".to_string(),
                        })
                    );
                    assert_eq!(
                        resolved.get("deleted-acc-adbeda"),
                        Some(&AccountIdentity {
                            label: "已删旧号".to_string(),
                            provider: "workbuddy".to_string(),
                        })
                    );
                })
                .unwrap();
            },
        );
    }
}
