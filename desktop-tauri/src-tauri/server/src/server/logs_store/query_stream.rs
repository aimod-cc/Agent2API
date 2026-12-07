//! 系统日志的高性能流式查询、SQL 首屏直出与按段折叠检查点。
//!
//! 百万级日志场景下，核心避免两件事：
//! 1. 不再把整张 `logs` 表读入 `Vec<LogEntry>` 后再在内存中切片或过滤；
//! 2. 折叠视图（`aggregate=true`）流式扫描并跳过页外非折叠行的 JSON 反序列化，
//!    同时对 24 小时之前的干净历史段落记录 `FoldCheckpoint`，后续自动刷新只扫尾部增量。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;

use rusqlite::{params_from_iter, Connection};

use super::presentation::{
    self, group_key, group_window, may_fold_raw, MAX_FOLD_WINDOW_MS,
};
use super::{level_map, sql, LogEntry, LogGroup, LogView, Query, QueryResult, LEVELS};

const MAX_CHECKPOINTS: usize = 8;
const PRUNE_INTERVAL_ROWS: usize = 256;
const PRUNE_WINDOW_SLACK_MS: i64 = 5_000;
const CHECKPOINT_AGE_MS: i64 = MAX_FOLD_WINDOW_MS + 3_600_000;
const CHECKPOINT_MIN_HEAD_GROUPS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FoldKey {
    view: LogView,
    level: Option<usize>,
    category: Option<String>,
    start: Option<i64>,
    end: Option<i64>,
}

impl FoldKey {
    fn from_plan(query: &Query, plan: &sql::FilterPlan) -> Option<Self> {
        if !query.aggregate || !plan.can_use_fold_checkpoint(query) {
            return None;
        }
        Some(Self {
            view: query.view,
            level: plan.level,
            category: plan.category.clone(),
            start: query.start,
            end: query.end,
        })
    }
}

#[derive(Clone, Debug)]
struct FoldCheckpoint {
    fold_epoch: u64,
    key: FoldKey,
    tail_first_id: u64,
    tail_boundary_ts: i64,
    tail_grouped: usize,
}

#[derive(Default)]
pub(super) struct FoldCheckpointCache {
    items: Mutex<VecDeque<FoldCheckpoint>>,
}

impl FoldCheckpointCache {
    fn get(&self, fold_epoch: u64, key: &FoldKey) -> Option<FoldCheckpoint> {
        let guard = self
            .items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .iter()
            .rev()
            .find(|item| item.fold_epoch == fold_epoch && item.key == *key)
            .cloned()
    }

    fn put(&self, checkpoint: FoldCheckpoint) {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.retain(|item| {
            item.fold_epoch == checkpoint.fold_epoch && item.key != checkpoint.key
        });
        guard.push_back(checkpoint);
        while guard.len() > MAX_CHECKPOINTS {
            guard.pop_front();
        }
    }
}

struct ActiveGroup {
    last_ts: i64,
    window_ms: i64,
    page_index: Option<usize>,
}

struct CheckpointCandidate {
    tail_first_id: u64,
    boundary_ts: i64,
    grouped_before: usize,
    tail_max_ts: i64,
}

struct StreamFolder {
    offset: usize,
    limit: usize,
    grouped: usize,
    page: Vec<LogGroup>,
    recent: HashMap<String, ActiveGroup>,
    page_open_count: usize,
    rows_since_prune: usize,
    newest_ts: Option<i64>,
    candidate: Option<CheckpointCandidate>,
    checkpoint_eligible: bool,
}

impl StreamFolder {
    fn new(offset: usize, limit: usize, checkpoint_eligible: bool) -> Self {
        Self {
            offset,
            limit,
            grouped: 0,
            page: Vec::with_capacity(limit.min(200)),
            recent: HashMap::new(),
            page_open_count: 0,
            rows_since_prune: 0,
            newest_ts: None,
            candidate: None,
            checkpoint_eligible,
        }
    }

    fn record_ts(&mut self, ts: i64) {
        if self.newest_ts.is_none_or(|top| ts > top) {
            self.newest_ts = Some(ts);
        }
        if let Some(cand) = self.candidate.as_mut() {
            if ts > cand.tail_max_ts {
                cand.tail_max_ts = ts;
            }
        }
    }

    fn prune_if_needed(&mut self, cur_ts: i64, force: bool) {
        if !force {
            self.rows_since_prune += 1;
            if self.rows_since_prune < PRUNE_INTERVAL_ROWS {
                return;
            }
        }
        self.rows_since_prune = 0;
        let slack = if force { 0 } else { PRUNE_WINDOW_SLACK_MS };
        let page_open = &mut self.page_open_count;
        self.recent.retain(|_, active| {
            let expired = active.last_ts >= cur_ts
                && active.last_ts.saturating_sub(cur_ts)
                    > active.window_ms.saturating_add(slack);
            if expired && active.page_index.is_some() {
                *page_open = page_open.saturating_sub(1);
            }
            !expired
        });
    }

    fn maybe_mark_checkpoint(&mut self, row_id: u64, row_ts: i64) {
        if !self.checkpoint_eligible || self.candidate.is_some() {
            return;
        }
        let Some(top_ts) = self.newest_ts else { return };
        let min_groups = self
            .offset
            .saturating_add(self.limit)
            .max(CHECKPOINT_MIN_HEAD_GROUPS);
        if self.grouped < min_groups || top_ts.saturating_sub(row_ts) < CHECKPOINT_AGE_MS {
            return;
        }
        self.prune_if_needed(row_ts, true);
        if self.recent.is_empty() {
            self.candidate = Some(CheckpointCandidate {
                tail_first_id: row_id,
                boundary_ts: row_ts,
                grouped_before: self.grouped,
                tail_max_ts: row_ts,
            });
        }
    }

    fn push_raw(
        &mut self,
        id: u64,
        ts: i64,
        level: &str,
        category: &str,
        message: &str,
        data_raw: Option<&str>,
        names: &BTreeMap<String, String>,
    ) {
        self.record_ts(ts);
        let page_locked = self.grouped >= self.offset.saturating_add(self.limit)
            && self.page_open_count == 0;
        if page_locked && !may_fold_raw(level, message, data_raw) {
            self.maybe_mark_checkpoint(id, ts);
            self.grouped += 1;
            self.prune_if_needed(ts, false);
            return;
        }

        let mut entry = presentation::prepare(LogEntry {
            id,
            ts,
            level: level.to_string(),
            category: category.to_string(),
            message: message.to_string(),
            data: data_raw.and_then(|raw| serde_json::from_str(raw).ok()),
        });
        if data_raw.is_some_and(|raw| raw.contains("\"pluginId\"")) {
            super::plugin_events::enrich(&mut entry, names);
        }
        self.push_entry(entry);
    }

    fn push_entry(&mut self, entry: LogEntry) {
        let entry_ts = entry.ts;
        self.record_ts(entry_ts);
        let key = group_key(&entry);
        let window_ms = group_window(&entry);

        if let Some(active) = key.as_ref().and_then(|k| self.recent.get_mut(k)) {
            if entry_ts <= active.last_ts
                && active.last_ts.saturating_sub(entry_ts) <= window_ms
            {
                if let Some(page_index) = active.page_index {
                    let group = &mut self.page[page_index];
                    group.first_ts = group.first_ts.min(entry_ts);
                    group.count += 1;
                    group.entries.push(entry);
                }
                self.prune_if_needed(entry_ts, false);
                return;
            }
        }

        self.maybe_mark_checkpoint(entry.id, entry_ts);

        let index = self.grouped;
        self.grouped += 1;
        let in_page = index >= self.offset && index < self.offset.saturating_add(self.limit);
        let page_index = if in_page {
            let slot = self.page.len();
            self.page.push(LogGroup {
                id: entry.id,
                first_ts: entry_ts,
                last_ts: entry_ts,
                count: 1,
                entries: vec![entry.clone()],
                entry,
            });
            Some(slot)
        } else {
            None
        };

        if let Some(k) = key {
            let prev = self.recent.insert(
                k,
                ActiveGroup {
                    last_ts: entry_ts,
                    window_ms,
                    page_index,
                },
            );
            if prev.and_then(|p| p.page_index).is_some() {
                self.page_open_count = self.page_open_count.saturating_sub(1);
            }
            if page_index.is_some() {
                self.page_open_count += 1;
            }
        }
        self.prune_if_needed(entry_ts, false);
    }
}

pub(super) fn execute_query(
    conn: &Connection,
    query: &Query,
    plan: &sql::FilterPlan,
    limit: usize,
    fold_cache: &FoldCheckpointCache,
    fold_epoch: u64,
) -> rusqlite::Result<QueryResult> {
    let total = sql::count_all(conn)?;
    let last_id = sql::max_id(conn)?;

    if plan.keyword.is_none() {
        let (matched, counts) = sql::count_by_level(conn, plan)?;
        let by_level = build_by_level(&counts);

        if !query.aggregate {
            let entries = if matched == 0 || query.offset >= matched {
                Vec::new()
            } else {
                sql::select_page_fast(conn, plan, limit, query.offset)?
            };
            let groups: Vec<LogGroup> = entries
                .iter()
                .cloned()
                .map(|entry| LogGroup {
                    id: entry.id,
                    first_ts: entry.ts,
                    last_ts: entry.ts,
                    count: 1,
                    entries: vec![entry.clone()],
                    entry,
                })
                .collect();
            return Ok(QueryResult {
                entries,
                groups,
                total,
                matched,
                grouped: matched,
                offset: query.offset,
                limit,
                by_level,
                last_id,
            });
        }

        if matched == 0 {
            return Ok(QueryResult {
                entries: Vec::new(),
                groups: Vec::new(),
                total,
                matched: 0,
                grouped: 0,
                offset: query.offset,
                limit,
                by_level,
                last_id,
            });
        }

        let fold_key = FoldKey::from_plan(query, plan);
        if let Some(key) = fold_key.as_ref() {
            if let Some(cp) = fold_cache.get(fold_epoch, key) {
                if let Some((grouped, groups)) =
                    try_checkpoint_head(conn, plan, query.offset, limit, &cp)?
                {
                    let entries = groups.iter().map(|group| group.entry.clone()).collect();
                    return Ok(QueryResult {
                        entries,
                        groups,
                        total,
                        matched,
                        grouped,
                        offset: query.offset,
                        limit,
                        by_level,
                        last_id,
                    });
                }
            }
        }

        let (grouped, groups, new_cp) =
            stream_fold_full(conn, plan, query.offset, limit, fold_key.is_some())?;
        if let (Some(key), Some(cp)) = (fold_key, new_cp) {
            fold_cache.put(FoldCheckpoint {
                fold_epoch,
                key,
                tail_first_id: cp.tail_first_id,
                tail_boundary_ts: cp.tail_boundary_ts,
                tail_grouped: cp.tail_grouped,
            });
        }
        let entries = groups.iter().map(|group| group.entry.clone()).collect();
        return Ok(QueryResult {
            entries,
            groups,
            total,
            matched,
            grouped,
            offset: query.offset,
            limit,
            by_level,
            last_id,
        });
    }

    stream_keyword_query(conn, query, plan, limit, total, last_id)
}

struct SavedCheckpoint {
    tail_first_id: u64,
    tail_boundary_ts: i64,
    tail_grouped: usize,
}

fn try_checkpoint_head(
    conn: &Connection,
    plan: &sql::FilterPlan,
    offset: usize,
    limit: usize,
    cp: &FoldCheckpoint,
) -> rusqlite::Result<Option<(usize, Vec<LogGroup>)>> {
    let head_sql = if plan.where_sql.is_empty() {
        "SELECT id, ts, level, category, message, data FROM logs WHERE id > ? ORDER BY id DESC"
            .to_string()
    } else {
        format!(
            "SELECT id, ts, level, category, message, data FROM logs{} AND id > ? ORDER BY id DESC",
            plan.where_sql
        )
    };
    let mut binds = plan.binds.clone();
    binds.push(rusqlite::types::Value::Integer(
        cp.tail_first_id.min(i64::MAX as u64) as i64,
    ));

    let names = crate::server::core::plugin_host::startup::log_names();
    let mut folder = StreamFolder::new(offset, limit, false);
    let mut stmt = conn.prepare(&head_sql)?;
    let mut rows = stmt.query(params_from_iter(binds.iter()))?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let ts: i64 = row.get(1)?;
        let level: String = row.get(2)?;
        let category: String = row.get(3)?;
        let message: String = row.get(4)?;
        let data: Option<String> = row.get(5)?;
        folder.push_raw(
            id.max(0) as u64,
            ts,
            &level,
            &category,
            &message,
            data.as_deref(),
            &names,
        );
    }

    let need = offset.saturating_add(limit);
    let age_ok = folder
        .newest_ts
        .is_some_and(|top| top.saturating_sub(cp.tail_boundary_ts) > MAX_FOLD_WINDOW_MS);
    if folder.grouped < need || !age_ok {
        return Ok(None);
    }
    folder.prune_if_needed(cp.tail_boundary_ts, true);
    if !folder.recent.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        folder.grouped.saturating_add(cp.tail_grouped),
        folder.page,
    )))
}

fn stream_fold_full(
    conn: &Connection,
    plan: &sql::FilterPlan,
    offset: usize,
    limit: usize,
    checkpoint_eligible: bool,
) -> rusqlite::Result<(usize, Vec<LogGroup>, Option<SavedCheckpoint>)> {
    let sql_text = format!(
        "SELECT id, ts, level, category, message, data FROM logs{} ORDER BY id DESC",
        plan.where_sql
    );
    let names = crate::server::core::plugin_host::startup::log_names();
    let mut folder = StreamFolder::new(offset, limit, checkpoint_eligible);
    let mut stmt = conn.prepare(&sql_text)?;
    let mut rows = stmt.query(params_from_iter(plan.binds.iter()))?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let ts: i64 = row.get(1)?;
        let level: String = row.get(2)?;
        let category: String = row.get(3)?;
        let message: String = row.get(4)?;
        let data: Option<String> = row.get(5)?;
        folder.push_raw(
            id.max(0) as u64,
            ts,
            &level,
            &category,
            &message,
            data.as_deref(),
            &names,
        );
    }
    let saved = folder
        .candidate
        .filter(|cand| cand.tail_max_ts <= cand.boundary_ts)
        .map(|cand| SavedCheckpoint {
            tail_first_id: cand.tail_first_id,
            tail_boundary_ts: cand.boundary_ts,
            tail_grouped: folder.grouped.saturating_sub(cand.grouped_before),
        });
    Ok((folder.grouped, folder.page, saved))
}

fn stream_keyword_query(
    conn: &Connection,
    query: &Query,
    plan: &sql::FilterPlan,
    limit: usize,
    total: usize,
    last_id: u64,
) -> rusqlite::Result<QueryResult> {
    let sql_text = format!(
        "SELECT id, ts, level, category, message, data FROM logs{} ORDER BY id DESC",
        plan.where_sql
    );
    let names = crate::server::core::plugin_host::startup::log_names();
    let mut stmt = conn.prepare(&sql_text)?;
    let mut rows = stmt.query(params_from_iter(plan.binds.iter()))?;
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut matched = 0usize;
    let mut folder = query
        .aggregate
        .then(|| StreamFolder::new(query.offset, limit, false));
    let mut raw_page: Vec<LogGroup> = if query.aggregate {
        Vec::new()
    } else {
        Vec::with_capacity(limit.min(200))
    };

    while let Some(row) = rows.next()? {
        let mut entry = sql::decode_row(row)?;
        super::plugin_events::enrich(&mut entry, &names);
        if !plan.matches(&entry) {
            continue;
        }
        *counts.entry(entry.level.clone()).or_insert(0) += 1;
        let idx = matched;
        matched += 1;
        if let Some(folder) = folder.as_mut() {
            folder.push_entry(entry);
        } else if idx >= query.offset && raw_page.len() < limit {
            raw_page.push(LogGroup {
                id: entry.id,
                first_ts: entry.ts,
                last_ts: entry.ts,
                count: 1,
                entries: vec![entry.clone()],
                entry,
            });
        }
    }

    let (grouped, groups) = match folder {
        Some(folder) => (folder.grouped, folder.page),
        None => (matched, raw_page),
    };
    let entries = groups.iter().map(|group| group.entry.clone()).collect();
    Ok(QueryResult {
        entries,
        groups,
        total,
        matched,
        grouped,
        offset: query.offset,
        limit,
        by_level: build_by_level(&counts),
        last_id,
    })
}

fn build_by_level(counts: &HashMap<String, i64>) -> serde_json::Map<String, serde_json::Value> {
    level_map(LEVELS.iter().map(|level| {
        (
            (*level).to_string(),
            counts.get(*level).copied().unwrap_or(0),
        )
    }))
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::json;

    use super::*;
    use crate::server::db::schema;

    #[test]
    fn stream_and_checkpoint_match_legacy_groups_paged_parity() {
        let conn = Connection::open_in_memory().unwrap();
        schema::migrate(&conn).unwrap();

        let now = 1_700_200_000_000i64;
        // 构造跨越 >26 小时、包含重复折叠、debug 与例行日志的数据集。
        for i in 1..=650u64 {
            let age_offset = if i < 600 {
                (600 - i) as i64 * 200_000
            } else {
                (650 - i) as i64 * 1_000
            };
            let ts = now - age_offset;
            let (level, category, msg, data) = if i % 15 == 0 {
                ("error", "account", "余额查询失败", Some(json!({"account": "acc-1"})))
            } else if i % 7 == 0 {
                ("warn", "plugin", "警告事件", None)
            } else if i % 5 == 0 {
                ("debug", "gateway", "调试事件", Some(json!({"k": i})))
            } else if i % 4 == 0 {
                ("info", "server", "例行同步", Some(json!({"routine": true})))
            } else {
                ("info", "gateway", &*format!("普通事件 {i}"), None)
            };
            let record = presentation::prepare(LogEntry {
                id: i,
                ts,
                level: level.to_string(),
                category: category.to_string(),
                message: msg.to_string(),
                data,
            });
            sql::insert(&conn, &record).unwrap();
        }

        let cache = FoldCheckpointCache::default();
        let query = Query {
            view: LogView::Important,
            offset: 0,
            limit: Some(50),
            aggregate: true,
            ..Default::default()
        };
        let plan = sql::FilterPlan::of(&query);

        // 1. 冷扫生成检查点，并与全量 groups_paged 严格比对
        let res1 = execute_query(&conn, &query, &plan, 50, &cache, 1).unwrap();
        let legacy_entries = sql::select_matching_desc(&conn, &plan).unwrap();
        let (legacy_grouped, legacy_groups) =
            presentation::groups_paged(legacy_entries.clone(), true, 0, 50);
        assert_eq!(res1.matched, legacy_entries.len());
        assert_eq!(res1.grouped, legacy_grouped);
        assert_eq!(res1.groups.len(), legacy_groups.len());
        for (a, b) in res1.groups.iter().zip(legacy_groups.iter()) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.count, b.count);
        }

        // 2. 尾部新增两条事件后命中 FoldCheckpoint，仍需与全量严格一致
        for i in 651..=652u64 {
            let record = presentation::prepare(LogEntry {
                id: i,
                ts: now + (i - 650) as i64 * 1_000,
                level: "error".into(),
                category: "account".into(),
                message: "余额查询失败".into(),
                data: Some(json!({"account": "acc-1"})),
            });
            sql::insert(&conn, &record).unwrap();
        }
        let res2 = execute_query(&conn, &query, &plan, 50, &cache, 1).unwrap();
        let legacy_after = sql::select_matching_desc(&conn, &plan).unwrap();
        let (legacy_grouped2, legacy_groups2) =
            presentation::groups_paged(legacy_after, true, 0, 50);
        assert_eq!(res2.grouped, legacy_grouped2);
        assert_eq!(res2.groups[0].count, legacy_groups2[0].count);

        // 3. 验证非聚合模式（warn 级别 UNION ALL 分页与 sinceId）
        let q_warn = Query {
            view: LogView::All,
            level: Some("warn".into()),
            limit: Some(25),
            aggregate: false,
            ..Default::default()
        };
        let p_warn = sql::FilterPlan::of(&q_warn);
        let r_warn = execute_query(&conn, &q_warn, &p_warn, 25, &cache, 1).unwrap();
        let legacy_warn = sql::select_matching_desc(&conn, &p_warn).unwrap();
        assert_eq!(r_warn.matched, legacy_warn.len());
        assert_eq!(
            r_warn.entries.iter().map(|e| e.id).collect::<Vec<_>>(),
            legacy_warn.iter().take(25).map(|e| e.id).collect::<Vec<_>>()
        );
    }
}
