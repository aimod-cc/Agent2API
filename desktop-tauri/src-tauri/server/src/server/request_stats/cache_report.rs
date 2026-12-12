use std::collections::{BTreeMap, HashMap};

use chrono::Duration as ChronoDuration;
use rusqlite::{params, params_from_iter, Connection};
use serde_json::{json, Value};

use super::clock::{hour_floor, hour_key, ms_to_local};
use super::report::{model_stat_key, safe_rate, UNKNOWN_MODEL_LABEL};
use super::source::UsageAccum;
use super::source_report::usage_json;

#[derive(Clone, Debug)]
pub(super) struct SummaryRow {
    pub ts: i64,
    pub model: String,
    pub upstream_model: String,
    pub total_tokens: i64,
    pub cache_read_tokens: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub successful: bool,
    pub origin: String,
    pub is_stream: Option<bool>,
    pub decode_tokens: Option<i64>,
    pub decode_ms: Option<i64>,
    pub decode_status: String,
    pub duration_ms: i64,
    pub first_response_ms: Option<i64>,
}

const MIN_DECODE_TOKENS: i64 = 20;
const MIN_DECODE_MS: i64 = 200;
const LEGACY_ESTIMATE_MIN_MS: i64 = 400;
const MAX_DECODE_TPS: i64 = 10_000;
const HELD_SHARE: i64 = 4;
const HELD_WINDOW_MS: i64 = 1_000;
const HELD_BURST_MAX_TPS: i64 = 1_500;
const LOCAL_EXACT_MIN_TOKENS: i64 = 40;
const LOCAL_EXACT_MIN_MS: i64 = 400;
const LOCAL_HELD_WINDOW_MS: i64 = 400;
const LOCAL_BURST_MAX_TPS: i64 = 1_500;
const LOCAL_E2E_MIN_TOKENS: i64 = 200;
const LOCAL_E2E_MIN_MS: i64 = 1_000;

fn within_max_tps(tokens: i64, ms: i64, max_tps: i64) -> bool {
    tokens > 0
        && ms > 0
        && i128::from(tokens).saturating_mul(1000) <= i128::from(max_tps).saturating_mul(i128::from(ms))
}

/// 按请求日志 `measureRequestSpeed` 的统一口径提取单条成功请求的有效测速 `(decode_tokens, decode_ms)`。
/// 非流式、失败、输出过短、缓冲突发或隐藏思考均返回 `None`，避免虚高或把不可测速请求压低均值。
fn measure_row_speed(item: &SummaryRow) -> Option<(i64, i64)> {
    if !item.successful {
        return None;
    }
    let completion = item.completion_tokens.max(0);
    let status = item.decode_status.trim();

    if item.is_stream == Some(false) || status == "non_stream" {
        return None;
    }

    if item.is_stream == Some(true) {
        if let (Some(tokens), Some(ms)) = (item.decode_tokens, item.decode_ms) {
            if tokens > 0 && ms > 0 {
                return within_max_tps(tokens, ms, MAX_DECODE_TPS).then_some((tokens, ms));
            }
        }
        if matches!(
            status,
            "too_short" | "upstream_burst" | "hidden_reasoning" | "no_data"
        ) || completion <= 0
        {
            return None;
        }
        let duration = item.duration_ms;
        let first = item.first_response_ms.filter(|value| *value > 0)?;
        if duration > first {
            let gen_ms = duration - first;
            let burst = gen_ms < HELD_WINDOW_MS
                && first > gen_ms.saturating_mul(HELD_SHARE)
                && !within_max_tps(completion, gen_ms, HELD_BURST_MAX_TPS);
            if !burst
                && completion >= MIN_DECODE_TOKENS
                && gen_ms >= LEGACY_ESTIMATE_MIN_MS
                && within_max_tps(completion, gen_ms, MAX_DECODE_TPS)
            {
                return Some((completion, gen_ms));
            }
        }
        return None;
    }

    let duration = item.duration_ms;
    if completion <= 0 || duration <= 0 {
        return None;
    }
    let first = item.first_response_ms.filter(|value| *value > 0);

    if item.origin == "local_direct" {
        if let Some(first_ms) = first.filter(|value| *value < duration) {
            let gen_ms = duration - first_ms;
            let burst = gen_ms < LOCAL_HELD_WINDOW_MS && first_ms > gen_ms.saturating_mul(HELD_SHARE);
            if !burst
                && completion >= LOCAL_EXACT_MIN_TOKENS
                && gen_ms >= LOCAL_EXACT_MIN_MS
                && !(gen_ms < HELD_WINDOW_MS && !within_max_tps(completion, gen_ms, LOCAL_BURST_MAX_TPS))
                && within_max_tps(completion, gen_ms, MAX_DECODE_TPS)
            {
                return Some((completion, gen_ms));
            }
            return None;
        }
        if completion >= LOCAL_E2E_MIN_TOKENS
            && duration >= LOCAL_E2E_MIN_MS
            && within_max_tps(completion, duration, MAX_DECODE_TPS)
        {
            return Some((completion, duration));
        }
        return None;
    }

    let first_ms = first.filter(|value| *value < duration)?;
    let gen_ms = duration - first_ms;
    let burst = gen_ms < HELD_WINDOW_MS
        && first_ms > gen_ms.saturating_mul(HELD_SHARE)
        && !within_max_tps(completion, gen_ms, HELD_BURST_MAX_TPS);
    if burst || completion < MIN_DECODE_TOKENS || gen_ms < MIN_DECODE_MS {
        return None;
    }
    within_max_tps(completion, gen_ms, MAX_DECODE_TPS).then_some((completion, gen_ms))
}

pub(super) fn select_summary_rows(
    conn: &Connection,
    from_ms: i64,
    to_ms: i64,
    origin_filter: Option<&str>,
) -> rusqlite::Result<Vec<SummaryRow>> {
    let origin_clause = if origin_filter.is_some() { " AND origin = ?3" } else { "" };
    let sql = format!(
        "SELECT ts, model, upstream_model, total_tokens, cache_read_tokens, prompt_tokens, \
         completion_tokens, (status >= 200 AND status < 300 AND error IS NULL), \
         origin, is_stream, decode_tokens, decode_ms, decode_status, duration_ms, first_response_ms \
         FROM requests WHERE ts >= ?1 AND ts <= ?2 AND is_test = 0 AND status <> 0 AND stats_cleared = 0{origin_clause}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok(SummaryRow {
            ts: row.get(0)?,
            model: row.get(1)?,
            upstream_model: row.get(2)?,
            total_tokens: row.get(3)?,
            cache_read_tokens: row.get(4)?,
            prompt_tokens: row.get(5)?,
            completion_tokens: row.get(6)?,
            successful: row.get(7)?,
            origin: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
            is_stream: row.get::<_, Option<i64>>(9)?.map(|value| value != 0),
            decode_tokens: row.get(10)?,
            decode_ms: row.get(11)?,
            decode_status: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
            duration_ms: row.get::<_, Option<i64>>(13)?.unwrap_or(0),
            first_response_ms: row.get(14)?,
        })
    };
    let rows = match origin_filter {
        Some(origin) => stmt.query_map(params![from_ms, to_ms, origin], map_row)?,
        None => stmt.query_map(params![from_ms, to_ms], map_row)?,
    };
    rows.collect()
}

pub(super) fn cache_trend_24h(entries: &[SummaryRow], now: i64) -> Vec<Value> {
    #[derive(Default)]
    struct HourBucket {
        usage: UsageAccum,
        models: BTreeMap<String, UsageAccum>,
        speed_decode_tokens: i64,
        speed_decode_ms: i64,
        speed_samples: i64,
    }

    let start = hour_floor(ms_to_local(now)) - ChronoDuration::hours(23);
    let start_ms = start.timestamp_millis();
    let mut buckets: HashMap<String, HourBucket> = HashMap::new();
    for item in entries {
        if item.ts < start_ms || item.ts > now { continue; }
        let usage = UsageAccum {
            requests: 1,
            successful: i64::from(item.successful),
            tokens: item.total_tokens,
            prompt_tokens: item.prompt_tokens,
            completion_tokens: item.completion_tokens,
            cache_read_tokens: item.cache_read_tokens,
            token_details_requests: 1,
            last_used_at: Some(item.ts),
            cost_usd: 0.0,
            unpriced_requests: 0,
        };
        let slot = buckets.entry(hour_key(ms_to_local(item.ts))).or_default();
        slot.usage.merge(&usage);
        if let Some((decode_tokens, decode_ms)) = measure_row_speed(item) {
            slot.speed_decode_tokens = slot.speed_decode_tokens.saturating_add(decode_tokens);
            slot.speed_decode_ms = slot.speed_decode_ms.saturating_add(decode_ms);
            slot.speed_samples = slot.speed_samples.saturating_add(1);
        }
        let model = model_stat_key(&item.model, &item.upstream_model);
        slot.models.entry(model.to_string()).or_default().merge(&usage);
    }

    (0..24).map(|step| {
        let key = hour_key(start + ChronoDuration::hours(step));
        let slot = buckets.remove(&key).unwrap_or_default();
        let mut models: Vec<_> = slot.models.into_iter().collect();
        models.sort_by(|left, right| right.1.tokens.cmp(&left.1.tokens)
            .then(right.1.requests.cmp(&left.1.requests)).then(left.0.cmp(&right.0)));
        let models: Vec<_> = models.into_iter().map(|(model, usage)| {
            let mut row = usage_json(&usage);
            row["label"] = json!(if model.is_empty() { UNKNOWN_MODEL_LABEL } else { &model });
            row["model"] = json!(model);
            row["tokens"] = json!(usage.tokens);
            row
        }).collect();
        let tokens_per_sec = if slot.speed_decode_tokens > 0 && slot.speed_decode_ms > 0 {
            let rate = (slot.speed_decode_tokens as f64) * 1000.0 / (slot.speed_decode_ms as f64);
            Some((rate * 10.0).round() / 10.0)
        } else {
            None
        };
        let mut row = usage_json(&slot.usage);
        row["hour"] = json!(key);
        row["hitTokens"] = json!(slot.usage.cache_read_tokens);
        row["inputTokens"] = json!(slot.usage.prompt_tokens);
        row["rate"] = json!(safe_rate(slot.usage.cache_read_tokens, slot.usage.prompt_tokens));
        row["tokensPerSec"] = json!(tokens_per_sec);
        row["speedDecodeTokens"] = json!(slot.speed_decode_tokens);
        row["speedDecodeMs"] = json!(slot.speed_decode_ms);
        row["speedSamples"] = json!(slot.speed_samples);
        row["models"] = json!(models);
        row
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_at(ts: i64) -> SummaryRow {
        SummaryRow {
            ts,
            model: "gemini-4-neon".into(),
            upstream_model: "gemini-4-neon".into(),
            total_tokens: 1_000,
            cache_read_tokens: 500,
            prompt_tokens: 700,
            completion_tokens: 300,
            successful: true,
            origin: "gateway".into(),
            is_stream: Some(true),
            decode_tokens: None,
            decode_ms: None,
            decode_status: String::new(),
            duration_ms: 0,
            first_response_ms: None,
        }
    }

    #[test]
    fn cache_trend_24h_aggregates_weighted_stream_speed_and_skips_invalid_rows() {
        let now = 1_765_334_400_000_i64; // 固定整点基准
        let mut fast = row_at(now - 60_000);
        fast.decode_tokens = Some(600);
        fast.decode_ms = Some(3_000); // 200 tok/s
        fast.decode_status = "exact".into();

        let mut steady = row_at(now - 30_000);
        steady.decode_tokens = Some(240);
        steady.decode_ms = Some(3_000); // 80 tok/s → 合计 840 tok / 6s = 140 tok/s
        steady.decode_status = "estimated".into();

        let mut non_stream = row_at(now - 20_000);
        non_stream.is_stream = Some(false);
        non_stream.decode_tokens = Some(9_000);
        non_stream.decode_ms = Some(100);
        non_stream.decode_status = "non_stream".into();

        let mut failed = row_at(now - 10_000);
        failed.successful = false;
        failed.decode_tokens = Some(5_000);
        failed.decode_ms = Some(1_000);

        let mut burst = row_at(now - 5_000);
        burst.decode_tokens = Some(50_000);
        burst.decode_ms = Some(1_000); // 50,000 tok/s > MAX_DECODE_TPS

        let mut prev_hour_unmeasurable = row_at(now - 3_600_000);
        prev_hour_unmeasurable.decode_status = "too_short".into();

        let series = cache_trend_24h(
            &[fast, steady, non_stream, failed, burst, prev_hour_unmeasurable],
            now,
        );
        assert_eq!(series.len(), 24);
        let latest = &series[23];
        assert_eq!(latest["tokensPerSec"], json!(140.0));
        assert_eq!(latest["speedDecodeTokens"], json!(840));
        assert_eq!(latest["speedDecodeMs"], json!(6_000));
        assert_eq!(latest["speedSamples"], json!(2));

        let prev = &series[22];
        assert!(prev["tokensPerSec"].is_null());
        assert_eq!(prev["speedSamples"], json!(0));
    }
}

/// 一次扫描覆盖最长窗口，各档只在自己的时间边界内累加。
pub(super) fn sum_cache_windows(
    conn: &Connection,
    now_ms: i64,
    windows_ms: &[i64],
    origin_filter: Option<&str>,
) -> rusqlite::Result<Vec<(i64, i64)>> {
    let Some(longest) = windows_ms.iter().copied().max() else { return Ok(Vec::new()); };
    let mut sql = String::from("SELECT ");
    for index in 0..windows_ms.len() {
        if index > 0 { sql.push_str(", "); }
        let slot = index + 2;
        sql.push_str(&format!(
            "COALESCE(SUM(CASE WHEN ts >= ?{slot} THEN cache_read_tokens END), 0), \
             COALESCE(SUM(CASE WHEN ts >= ?{slot} THEN prompt_tokens END), 0)"
        ));
    }
    let last = windows_ms.len() + 2;
    sql.push_str(&format!(" FROM requests WHERE ts >= ?1 AND ts <= ?{last} AND is_test = 0 AND stats_cleared = 0"));
    let mut binds: Vec<rusqlite::types::Value> = Vec::with_capacity(windows_ms.len() + 3);
    binds.push(rusqlite::types::Value::Integer(now_ms - longest));
    binds.extend(windows_ms.iter().map(|window| rusqlite::types::Value::Integer(now_ms - window)));
    binds.push(rusqlite::types::Value::Integer(now_ms));
    if let Some(origin) = origin_filter {
        let origin_slot = last + 1;
        sql.push_str(&format!(" AND origin = ?{origin_slot}"));
        binds.push(rusqlite::types::Value::Text(origin.to_string()));
    }
    conn.query_row(&sql, params_from_iter(binds.iter()), |row| {
        (0..windows_ms.len()).map(|index| Ok((row.get(index * 2)?, row.get(index * 2 + 1)?))).collect()
    })
}

/// 按所选时间窗口在 SQL 侧直接切分热力图细粒度时段桶（稀疏返回，最多 `slots` 行）。
pub(super) fn select_heatmap_buckets(
    conn: &Connection,
    start_ms: i64,
    end_ms: i64,
    slots: i64,
    origin_filter: Option<&str>,
) -> rusqlite::Result<Vec<(i64, i64, i64, f64)>> {
    let span_ms = (end_ms - start_ms).max(1);
    let slots = slots.max(1);
    let origin_clause = if origin_filter.is_some() { " AND origin = ?5" } else { "" };
    let sql = format!(
        "SELECT CAST(((ts - ?1) * ?4) / ?2 AS INTEGER) AS bucket, \
         COUNT(*) AS requests, \
         COALESCE(SUM(total_tokens), 0) AS tokens, \
         COALESCE(SUM(CASE WHEN cost_usd > 0 THEN cost_usd ELSE 0.0 END), 0.0) AS cost_usd \
         FROM requests \
         WHERE ts >= ?1 AND ts < ?3 AND is_test = 0 AND status <> 0 AND stats_cleared = 0{origin_clause} \
         GROUP BY bucket \
         ORDER BY bucket ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let map_row = |row: &rusqlite::Row<'_>| {
        let raw_idx: i64 = row.get(0)?;
        let idx = raw_idx.clamp(0, slots - 1);
        Ok((idx, row.get(1)?, row.get(2)?, row.get(3)?))
    };
    let rows = match origin_filter {
        Some(origin) => stmt.query_map(params![start_ms, span_ms, end_ms, slots, origin], map_row)?,
        None => stmt.query_map(params![start_ms, span_ms, end_ms, slots], map_row)?,
    };
    rows.collect()
}
