use chrono::NaiveDate;
use rusqlite::{params, Connection};

use super::clock::local_midnight_ms;
use super::record::{bound_client_ip_accum, bound_model_accum, DailyEntry, ModelAccum};
use super::report::{model_stat_key, push_account_accum, push_model_accum, push_provider_accum};
use super::source::{ApiKeyAccum, ApiKeyIdentity, ClientAccum, ClientIpAccum, UsageAccum, SOURCE_STATS_VERSION};
use super::source_report::{merge_client_ip, merge_client_with_models, merge_key};
use super::{daily, RequestStats};

struct RecoveredDay {
    daily: DailyEntry,
    interrupted_requests: i64,
}

fn usage_fits(total: &DailyEntry, covered: &UsageAccum) -> bool {
    let missing_requests = total.requests - covered.requests;
    let missing_success = total.successful - covered.successful;
    missing_requests >= 0
        && missing_success >= 0
        && missing_success <= missing_requests
        && covered.tokens <= total.tokens
}

/// 日报与保留明细会重叠，不能直接相加，也不能减少已清理明细的历史贡献。
fn merge_usage(existing: &UsageAccum, incoming: &UsageAccum) -> UsageAccum {
    let mut merged = if incoming.token_details_requests > existing.token_details_requests {
        incoming.clone()
    } else {
        existing.clone()
    };
    let details_requests = merged.requests;
    let details_tokens = merged.tokens;
    merged.requests = existing.requests.max(incoming.requests);
    merged.successful = existing.successful.max(incoming.successful);
    merged.tokens = existing.tokens.max(incoming.tokens);
    merged.last_used_at = existing.last_used_at.max(incoming.last_used_at);
    merged.cost_usd = existing.cost_usd.max(incoming.cost_usd);
    if merged.requests != details_requests || merged.tokens != details_tokens {
        merged.token_details_requests = 0;
    }
    merged
}

fn merge_models(existing: &[ModelAccum], incoming: &[ModelAccum]) -> Vec<ModelAccum> {
    let mut merged = existing.to_vec();
    for model in incoming {
        if let Some(row) = merged.iter_mut().find(|row| row.model == model.model) {
            row.requests = row.requests.max(model.requests);
            row.tokens = row.tokens.max(model.tokens);
            row.cost_usd = row.cost_usd.max(model.cost_usd);
            row.unpriced_requests = row.unpriced_requests.max(model.unpriced_requests);
        } else {
            merged.push(model.clone());
        }
    }
    bound_model_accum(&mut merged);
    merged
}

fn merge_key_usage(existing: &ApiKeyAccum, incoming: &ApiKeyAccum) -> ApiKeyAccum {
    let mut merged = existing.clone();
    merged.usage = merge_usage(&existing.usage, &incoming.usage);
    if incoming.usage.last_used_at >= existing.usage.last_used_at && !incoming.identity.name.is_empty() {
        merged.identity.name = incoming.identity.name.clone();
    }
    merged.clients = merge_clients(&existing.clients, &incoming.clients, false);
    merged.models = merge_models(&existing.models, &incoming.models);
    merged
}

fn merge_clients(existing: &[ClientAccum], incoming: &[ClientAccum], include_models: bool) -> Vec<ClientAccum> {
    let mut merged = existing.to_vec();
    for item in incoming {
        if let Some(row) = merged.iter_mut().find(|row| row.client == item.client) {
            if !item.label.is_empty() && item.usage.last_used_at >= row.usage.last_used_at {
                row.label = item.label.clone();
            }
            row.usage = merge_usage(&row.usage, &item.usage);
            if include_models {
                row.models = merge_models(&row.models, &item.models);
            }
        } else {
            let mut next = item.clone();
            if !include_models {
                next.models.clear();
            }
            merged.push(next);
        }
    }
    merged
}

fn merge_client_ips(existing: &[ClientIpAccum], incoming: &[ClientIpAccum]) -> Vec<ClientIpAccum> {
    let mut merged = existing.to_vec();
    for item in incoming {
        if let Some(row) = merged.iter_mut().find(|row| row.ip == item.ip) {
            row.usage = merge_usage(&row.usage, &item.usage);
        } else {
            merged.push(item.clone());
        }
    }
    bound_client_ip_accum(&mut merged);
    merged
}

fn merge_keys(existing: &[ApiKeyAccum], incoming: &[ApiKeyAccum]) -> Vec<ApiKeyAccum> {
    let mut merged = existing.to_vec();
    for item in incoming {
        if let Some(row) = merged.iter_mut().find(|row| {
            row.identity.id == item.identity.id && row.identity.source == item.identity.source
        }) {
            *row = merge_key_usage(row, item);
        } else {
            merged.push(item.clone());
        }
    }
    merged
}

fn total_usage(usages: impl Iterator<Item = UsageAccum>) -> UsageAccum {
    let mut total = UsageAccum::default();
    for usage in usages {
        total.merge(&usage);
    }
    total
}

fn is_interrupted_status(status: i64, error: Option<&str>) -> bool {
    status == 408
        && matches!(
            error,
            Some("客户端在响应完成前断开连接" | "网关重启或流中断，请求未能完成")
        )
}

fn interruption_gap(existing: &DailyEntry, recovered: &RecoveredDay) -> bool {
    let day = &recovered.daily;
    let extra = day.requests - existing.requests;
    extra > 0
        && extra == recovered.interrupted_requests
        && day.successful == existing.successful
        && day.tokens == existing.tokens
        && day.cache_input_tokens == existing.cache_input_tokens
        && day.cache_hit_tokens == existing.cache_hit_tokens
}

/// 按单个本地自然日做极窄列扫描恢复来源维度（跳过 route / attempt_details / hits 等大列），
/// 避免大库一次性读全表或长时间持锁。
fn recover_day_narrow(conn: &Connection, date_key_str: &str) -> rusqlite::Result<Option<RecoveredDay>> {
    let Some(day_date) = NaiveDate::parse_from_str(date_key_str, "%Y-%m-%d").ok() else {
        return Ok(None);
    };
    let Some(next_date) = day_date.succ_opt() else {
        return Ok(None);
    };
    let start_ms = local_midnight_ms(day_date);
    let end_ms = local_midnight_ms(next_date);

    let mut stmt = conn.prepare_cached(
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
         WHERE ts >= ?1 AND ts < ?2 AND is_test = 0 AND status <> 0 AND stats_cleared = 0 \
         ORDER BY ts ASC, row_id ASC",
    )?;
    let mut rows = stmt.query(params![start_ms, end_ms])?;
    let mut recovered: Option<RecoveredDay> = None;

    while let Some(row) = rows.next()? {
        let ts: i64 = row.get(0)?;
        let model: String = row.get(1)?;
        let upstream_model: String = row.get(2)?;
        let provider: String = row.get(3)?;
        let account_id: String = row.get(4)?;
        let account_name: String = row.get(5)?;
        let status: i64 = row.get(6)?;
        let error: Option<String> = row.get(7)?;
        let raw_total: i64 = row.get(8)?;
        let raw_prompt: i64 = row.get(9)?;
        let raw_completion: i64 = row.get(10)?;
        let raw_cache_read: i64 = row.get(11)?;
        let raw_cache_creation: i64 = row.get::<_, Option<i64>>(12)?.unwrap_or(0);
        let raw_cost: Option<f64> = row.get(13)?;
        let client: String = row.get(14)?;
        let api_key_id: String = row.get(15)?;
        let api_key_name: String = row.get(16)?;
        let api_key_source: String = row.get(17)?;
        let recorded_client_name: String = row.get(18)?;
        let client_ip: String = row.get(19)?;

        let success = (200..300).contains(&status) && error.is_none();
        // 与 RequestEntry::normalized_for_aggregate 同口径：非成功请求清零用量与费用。
        let (total_tokens, prompt_tokens, completion_tokens, cache_read_tokens, cache_creation_tokens, cost_usd_raw) =
            if success {
                (
                    raw_total.max(0),
                    raw_prompt.max(0),
                    raw_completion.max(0),
                    raw_cache_read.max(0),
                    raw_cache_creation.max(0),
                    raw_cost,
                )
            } else {
                (0, 0, 0, 0, 0, None)
            };

        let has_billable_tokens = prompt_tokens > 0
            || completion_tokens > 0
            || cache_read_tokens > 0
            || cache_creation_tokens > 0;
        let item_cost = cost_usd_raw
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let item_unpriced = i64::from(has_billable_tokens && cost_usd_raw.is_none());
        let model_key = model_stat_key(&model, &upstream_model);

        let slot = recovered.get_or_insert_with(|| RecoveredDay {
            daily: DailyEntry::new(date_key_str.to_string()),
            interrupted_requests: 0,
        });
        slot.interrupted_requests += i64::from(is_interrupted_status(status, error.as_deref()));

        let day = &mut slot.daily;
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
        merge_key(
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

    if let Some(slot) = recovered.as_mut() {
        slot.daily.bound_model_lists();
    }
    Ok(recovered)
}

fn apply_day_backfill(
    conn: &Connection,
    key: &str,
    mut day: DailyEntry,
    recovered: Option<&RecoveredDay>,
) -> rusqlite::Result<()> {
    if let Some(recovered) = recovered {
        // 旧版断线收尾只更新明细；用量全部对齐且差额恰好为断线行时补齐日报。
        if interruption_gap(&day, recovered) {
            let mut repaired = recovered.daily.clone();
            repaired.source_stats_version = SOURCE_STATS_VERSION;
            return daily::upsert_daily(conn, &repaired);
        }
        let clients = merge_clients(&day.client_stats, &recovered.daily.client_stats, true);
        let keys = merge_keys(&day.api_key_stats, &recovered.daily.api_key_stats);
        let client_ips = merge_client_ips(&day.client_ip_stats, &recovered.daily.client_ip_stats);
        if usage_fits(&day, &total_usage(clients.iter().map(|row| row.usage.clone()))) {
            day.client_stats = clients;
        }
        if usage_fits(&day, &total_usage(keys.iter().map(|row| row.usage.clone()))) {
            day.api_key_stats = keys;
        }
        if usage_fits(&day, &total_usage(client_ips.iter().map(|row| row.usage.clone()))) {
            day.client_ip_stats = client_ips;
        }
    }
    day.bound_model_lists();
    conn.execute(
        "UPDATE request_daily \
         SET client_stats = ?2, api_key_stats = ?3, client_ip_stats = ?4, source_stats_version = ?5 \
         WHERE date = ?1",
        params![
            key,
            serde_json::to_string(&day.client_stats).unwrap_or_else(|_| "[]".to_string()),
            serde_json::to_string(&day.api_key_stats).unwrap_or_else(|_| "[]".to_string()),
            serde_json::to_string(&day.client_ip_stats).unwrap_or_else(|_| "[]".to_string()),
            SOURCE_STATS_VERSION,
        ],
    )?;
    Ok(())
}

/// 只用仍保留的明细补来源；已清理明细的历史总量和分类必须保留。
#[allow(dead_code)]
pub(super) fn backfill_sources(conn: &Connection) -> rusqlite::Result<()> {
    let mut days = daily::select_daily_map(conn)?;
    days.retain(|_, day| day.source_stats_version < SOURCE_STATS_VERSION);
    for (key, day) in days {
        let recovered = recover_day_narrow(conn, &key)?;
        apply_day_backfill(conn, &key, day, recovered.as_ref())?;
    }
    Ok(())
}

impl RequestStats {
    /// 按本地自然日逐日回填历史来源维度（最近日期优先），每日独立短事务提交后释放锁，
    /// 避免在百万级存量库升级时阻塞前台请求与实时记账。
    pub fn backfill_source_dimensions(&self) {
        let pending_dates: Vec<String> = {
            let guard = self.guard();
            self.with_conn(&guard, |conn| {
                let mut stmt = conn.prepare(
                    "SELECT date FROM request_daily WHERE source_stats_version < ?1 ORDER BY date DESC",
                )?;
                let rows = stmt.query_map(params![SOURCE_STATS_VERSION], |row| row.get::<_, String>(0))?;
                rows.collect()
            })
            .unwrap_or_default()
        };
        for key in pending_dates {
            let recovered = {
                let guard = self.guard();
                self.with_conn(&guard, |conn| recover_day_narrow(conn, &key))
            };
            let Some(recovered) = recovered else {
                continue;
            };
            {
                let guard = self.guard();
                let _ = self.with_conn_mut(&guard, |conn| {
                    let tx = conn.transaction()?;
                    if let Some(latest_day) = daily::select_daily_row(&tx, &key)? {
                        if latest_day.source_stats_version < SOURCE_STATS_VERSION {
                            apply_day_backfill(&tx, &key, latest_day, recovered.as_ref())?;
                        }
                    }
                    tx.commit()
                });
            }
            std::thread::yield_now();
        }
    }
}
