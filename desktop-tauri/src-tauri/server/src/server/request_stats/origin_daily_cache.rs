//! 报表按来源筛选（网关 / 本机直连）的按天聚合流式查询与内存增量缓存。
//!
//! ── 解决什么问题 ──────────────────────────────────────────────
//! `request_daily` 表按日期存全量总日报，不区分 `origin`（`gateway` / `local_direct`）。
//! 原先按来源查看报表时每次请求都要通过 `REQUEST_REPRICE_COLUMNS` 把 42 列明细整批装进
//! `Vec<RequestEntry>`、解析 `route` / `client_evidence` 大 JSON，并在共享库锁内反复全量重算。
//!
//! 本模块采用两层优化：
//! 1. **冷加载极窄流式折叠**：仅查 `fold_into_daily` 所需的 19 个轻量列（跳过 `route`、
//!    `attempt_details`、`sensitive_hits`、`privacy_hits` 等大文本列），利用
//!    `idx_requests_origin_ts` 按 `(ts ASC, row_id ASC)` 逆序扫索引零临时排序，逐行流式累加
//!    进 `BTreeMap<String, DailyEntry>`，不构造中间大数组。
//! 2. **版本化内存增量缓存**：以 `(database_generation, PRAGMA data_version)` 守卫；
//!    同进程写入新终态请求时直接按 `fold_into_daily` O(1) 增量合并对应天，清理/裁剪/重算
//!    时整体失效重算。二次查询热力图与长周期统计直接命中内存，零扫表、不占库锁。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection};

use super::aggregate::fold_into_daily;
use super::clock::{date_key, day_of};
use super::record::{bound_client_ip_accum, bound_model_accum, DailyEntry, ModelAccum, RequestEntry};
use super::report::{model_stat_key, push_account_accum, push_model_accum, push_provider_accum};
use super::source::{ApiKeyAccum, ApiKeyIdentity, ClientAccum, UsageAccum};
use super::source_report::{merge_client_ip, merge_client_with_models, merge_key};

struct CachedOriginDaily {
    database: u64,
    external: i64,
    days: Arc<BTreeMap<String, DailyEntry>>,
}

#[derive(Default)]
pub(super) struct OriginDailyCache {
    entries: Mutex<HashMap<String, CachedOriginDaily>>,
}

impl OriginDailyCache {
    pub(super) fn invalidate(&self) {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.clear();
    }

    /// 记账 / 补收尾 / 本机直连入库提交后增量折叠到已缓存的对应来源日报中。
    pub(super) fn note_recorded(&self, entry: &RequestEntry) {
        if entry.status == 0 || entry.is_test || entry.origin.is_empty() {
            return;
        }
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(cached) = map.get_mut(&entry.origin) else {
            return;
        };
        let key = date_key(day_of(entry.ts));
        let days = Arc::make_mut(&mut cached.days);
        let day = days
            .entry(key.clone())
            .or_insert_with(|| DailyEntry::new(key));
        fold_into_daily(day, entry);
    }

    pub(super) fn note_recorded_many(&self, entries: &[RequestEntry]) {
        if entries.is_empty() {
            return;
        }
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map.is_empty() {
            return;
        }
        for entry in entries {
            if entry.status == 0 || entry.is_test || entry.origin.is_empty() {
                continue;
            }
            let Some(cached) = map.get_mut(&entry.origin) else {
                continue;
            };
            let key = date_key(day_of(entry.ts));
            let days = Arc::make_mut(&mut cached.days);
            let day = days
                .entry(key.clone())
                .or_insert_with(|| DailyEntry::new(key));
            fold_into_daily(day, entry);
        }
    }

    pub(super) fn get_or_load(
        &self,
        conn: &Connection,
        database: u64,
        origin: &str,
    ) -> rusqlite::Result<Arc<BTreeMap<String, DailyEntry>>> {
        let external: i64 = conn.pragma_query_value(None, "data_version", |row| row.get(0))?;
        {
            let map = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(cached) = map.get(origin) {
                if cached.database == database && cached.external == external {
                    return Ok(Arc::clone(&cached.days));
                }
            }
        }
        let loaded = Arc::new(select_daily_for_origin_stream(conn, origin)?);
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.insert(
            origin.to_string(),
            CachedOriginDaily {
                database,
                external,
                days: Arc::clone(&loaded),
            },
        );
        Ok(loaded)
    }
}

/// 窄列流式聚合指定来源的按天日报，口径与 `fold_into_daily` 严格一致。
pub(super) fn select_daily_for_origin_stream(
    conn: &Connection,
    origin: &str,
) -> rusqlite::Result<BTreeMap<String, DailyEntry>> {
    let mut stmt = conn.prepare(
        "SELECT ts, model, upstream_model, provider, account_id, account_name, \
                status, error, total_tokens, prompt_tokens, completion_tokens, \
                cache_read_tokens, cache_creation_tokens, cost_usd, \
                client, api_key_id, api_key_name, api_key_source, \
                CASE WHEN client_evidence <> '' AND client_evidence <> '{}' \
                          AND instr(client_evidence, 'clientName') > 0 \
                          AND json_valid(client_evidence) \
                     THEN COALESCE(json_extract(client_evidence, '$.clientName'), '') \
                     ELSE '' END, \
                COALESCE(client_ip, '') \
         FROM requests \
         WHERE origin = ?1 AND is_test = 0 AND status <> 0 AND stats_cleared = 0 \
         ORDER BY ts ASC, row_id ASC",
    )?;
    let mut rows = stmt.query(params![origin])?;
    let mut map: BTreeMap<String, DailyEntry> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let ts: i64 = row.get(0)?;
        let model: String = row.get(1)?;
        let upstream_model: String = row.get(2)?;
        let provider: String = row.get(3)?;
        let account_id: String = row.get(4)?;
        let account_name: String = row.get(5)?;
        let status: i64 = row.get(6)?;
        let error: Option<String> = row.get(7)?;
        let total_tokens: i64 = row.get(8)?;
        let prompt_tokens: i64 = row.get(9)?;
        let completion_tokens: i64 = row.get(10)?;
        let cache_read_tokens: i64 = row.get(11)?;
        let cache_creation_tokens: i64 = row.get::<_, Option<i64>>(12)?.unwrap_or(0);
        let cost_usd_raw: Option<f64> = row.get(13)?;
        let client: String = row.get(14)?;
        let api_key_id: String = row.get(15)?;
        let api_key_name: String = row.get(16)?;
        let api_key_source: String = row.get(17)?;
        let recorded_client_name: String = row.get(18)?;
        let client_ip: String = row.get(19)?;

        let key = date_key(day_of(ts));
        let day = map
            .entry(key.clone())
            .or_insert_with(|| DailyEntry::new(key));

        let success = (200..300).contains(&status) && error.is_none();
        let has_billable_tokens = prompt_tokens > 0
            || completion_tokens > 0
            || cache_read_tokens > 0
            || cache_creation_tokens > 0;
        let item_cost = cost_usd_raw
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let item_unpriced = i64::from(has_billable_tokens && cost_usd_raw.is_none());
        let model_key = model_stat_key(&model, &upstream_model);

        let usage = UsageAccum {
            requests: 1,
            successful: i64::from(success),
            tokens: total_tokens,
            prompt_tokens,
            completion_tokens,
            cache_read_tokens,
            token_details_requests: 1,
            last_used_at: Some(ts),
            cost_usd: item_cost,
            unpriced_requests: item_unpriced,
        };
        let label = recorded_client_name.trim();
        let model_accum = ModelAccum {
            model: model_key.to_string(),
            requests: 1,
            tokens: total_tokens,
            cost_usd: item_cost,
            unpriced_requests: item_unpriced,
        };
        merge_client_with_models(
            &mut day.client_stats,
            &client,
            label,
            &usage,
            std::slice::from_ref(&model_accum),
        );
        merge_client_ip(&mut day.client_ip_stats, &client_ip, &usage);
        let key_entry = merge_key(
            &mut day.api_key_stats,
            &ApiKeyAccum {
                identity: ApiKeyIdentity {
                    id: api_key_id,
                    name: api_key_name,
                    source: api_key_source,
                },
                usage: usage.clone(),
                clients: vec![ClientAccum {
                    client,
                    label: label.to_string(),
                    usage,
                    models: Vec::new(),
                }],
                models: vec![model_accum],
            },
        );
        bound_model_accum(&mut key_entry.models);

        day.requests += 1;
        if success {
            day.successful += 1;
        }
        day.tokens += total_tokens;
        day.cache_hit_tokens += cache_read_tokens;
        day.cache_input_tokens += prompt_tokens;
        day.cost_usd += item_cost;
        day.unpriced_requests += item_unpriced;

        push_model_accum(
            &mut day.model_tokens,
            model_key,
            total_tokens,
            1,
            item_cost,
            item_unpriced,
        );
        bound_model_accum(&mut day.model_tokens);
        push_provider_accum(
            &mut day.provider_stats,
            &provider,
            1,
            i64::from(success),
            total_tokens,
            item_cost,
            item_unpriced,
        );
        push_account_accum(
            &mut day.account_stats,
            &account_id,
            &account_name,
            &provider,
            1,
            i64::from(success),
            total_tokens,
            item_cost,
            item_unpriced,
        );
    }
    for day in map.values_mut() {
        for client in &mut day.client_stats {
            bound_model_accum(&mut client.models);
        }
        bound_client_ip_accum(&mut day.client_ip_stats);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::schema;
    use crate::server::request_stats::record::{NewRequestEntry, ORIGIN_GATEWAY, ORIGIN_LOCAL_DIRECT};
    use crate::server::request_stats::source::RequestSource;
    use crate::server::request_stats::sql;

    #[test]
    fn stream_daily_matches_fold_into_daily_and_incremental_cache() {
        let conn = Connection::open_in_memory().unwrap();
        schema::migrate(&conn).unwrap();

        let mut gw = NewRequestEntry::new("gpt-4o", 200);
        gw.ts = Some(1_760_000_000_000);
        gw.id = "r-gw-1".to_string();
        gw.provider = Some("workbuddy".to_string());
        gw.account_id = "acc-1".to_string();
        gw.account_name = "主号".to_string();
        gw.upstream_model = "gpt-4o-real".to_string();
        gw.prompt_tokens = 120;
        gw.completion_tokens = 80;
        gw.total_tokens = 200;
        gw.cache_read_tokens = 40;
        gw.origin = ORIGIN_GATEWAY.to_string();
        gw.source = RequestSource {
            client: "codex".to_string(),
            api_key: ApiKeyIdentity {
                id: "k1".to_string(),
                name: "开发Key".to_string(),
                source: "key".to_string(),
            },
            ..Default::default()
        };
        let gw_entry = gw.normalize();
        sql::insert_request(&conn, &gw_entry).unwrap();

        let mut ld = NewRequestEntry::new("claude-sonnet", 200);
        ld.ts = Some(1_760_000_100_000);
        ld.id = "r-ld-1".to_string();
        ld.provider = Some("antigravity".to_string());
        ld.account_id = "local-direct:antigravity:desktop".to_string();
        ld.account_name = "桌面版".to_string();
        ld.prompt_tokens = 300;
        ld.completion_tokens = 100;
        ld.total_tokens = 400;
        ld.origin = ORIGIN_LOCAL_DIRECT.to_string();
        let ld_entry = ld.normalize();
        sql::insert_request(&conn, &ld_entry).unwrap();

        let cache = OriginDailyCache::default();
        let gw_daily = cache.get_or_load(&conn, 1, ORIGIN_GATEWAY).unwrap();
        let expected_key = date_key(day_of(gw_entry.ts));
        let mut expected = DailyEntry::new(expected_key.clone());
        fold_into_daily(&mut expected, &gw_entry);
        let got = gw_daily.get(&expected_key).unwrap();
        assert_eq!(got.requests, expected.requests);
        assert_eq!(got.successful, expected.successful);
        assert_eq!(got.tokens, expected.tokens);
        assert_eq!(got.cache_hit_tokens, expected.cache_hit_tokens);
        assert_eq!(got.cache_input_tokens, expected.cache_input_tokens);
        assert_eq!(got.model_tokens.len(), 1);
        assert_eq!(got.model_tokens[0].model, "gpt-4o-real");
        assert_eq!(got.provider_stats.len(), 1);
        assert_eq!(got.provider_stats[0].provider, "workbuddy");
        assert_eq!(got.api_key_stats.len(), 1);
        assert_eq!(got.api_key_stats[0].identity.id, "k1");

        // 增量追加一条新网关请求：命中内存缓存，结果立即可见。
        let mut gw2 = NewRequestEntry::new("gpt-4o", 500);
        gw2.ts = Some(1_760_000_200_000);
        gw2.id = "r-gw-2".to_string();
        gw2.error = Some("upstream err".to_string());
        gw2.origin = ORIGIN_GATEWAY.to_string();
        let gw2_entry = gw2.normalize();
        sql::insert_request(&conn, &gw2_entry).unwrap();
        cache.note_recorded(&gw2_entry);

        let gw_daily_after = cache.get_or_load(&conn, 1, ORIGIN_GATEWAY).unwrap();
        let got_after = gw_daily_after.get(&expected_key).unwrap();
        assert_eq!(got_after.requests, 2);
        assert_eq!(got_after.successful, 1);

        // 确认 SQL 走 idx_requests_origin_ts 避免临时排序
        let plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT ts FROM requests \
                 WHERE origin = 'gateway' AND is_test = 0 AND status <> 0 \
                 ORDER BY ts ASC, row_id ASC",
            )
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|step| step.contains("idx_requests_origin_ts")),
            "plan={plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.contains("USE TEMP B-TREE")),
            "plan={plan:?}"
        );
    }
}
