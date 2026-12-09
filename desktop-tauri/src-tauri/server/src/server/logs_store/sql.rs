//! 日志表 SQL 访问。调用方持有数据库锁，锁内不得再次写日志。
//! id 使用 kv 高水位，删除历史记录不会复用已读水位。

use std::collections::HashMap;

use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};

use super::{level_rank, presentation, LogEntry, LogView, Query, CATEGORIES, LEVELS};

pub(super) const NEXT_ID_KEY: &str = "logsNextId";
const COLUMNS: &str = "id, ts, level, category, message, data";

pub(super) fn decode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LogEntry> {
    let id: i64 = row.get(0)?;
    let data: Option<String> = row.get(5)?;
    Ok(presentation::prepare(LogEntry {
        id: id.max(0) as u64,
        ts: row.get(1)?,
        level: row.get(2)?,
        category: row.get(3)?,
        message: row.get(4)?,
        data: data.and_then(|text| serde_json::from_str(&text).ok()),
    }))
}

pub(super) fn count_all(conn: &Connection) -> rusqlite::Result<usize> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM logs", [], |row| row.get(0))?;
    Ok(count.max(0) as usize)
}

pub(super) fn max_id(conn: &Connection) -> rusqlite::Result<u64> {
    let value: Option<i64> = conn.query_row("SELECT MAX(id) FROM logs", [], |row| row.get(0))?;
    Ok(value.unwrap_or(0).max(0) as u64)
}

pub(super) fn select_all_asc(conn: &Connection) -> rusqlite::Result<Vec<LogEntry>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM logs ORDER BY id ASC"))?;
    let mut rows = stmt.query([])?;
    let mut entries = Vec::new();
    let names = crate::server::core::plugin_host::startup::log_names();
    while let Some(row) = rows.next()? {
        let mut entry = decode_row(row)?;
        super::plugin_events::enrich(&mut entry, &names);
        entries.push(entry);
    }
    Ok(entries)
}

pub(super) struct FilterPlan {
    pub(super) where_sql: String,
    pub(super) binds: Vec<SqlValue>,
    pub(super) keyword: Option<String>,
    pub(super) level: Option<usize>,
    pub(super) category: Option<String>,
    pub(super) view: LogView,
    base_where_without_level_sql: String,
    base_binds_without_level: Vec<SqlValue>,
    has_ts_bounds: bool,
    union_levels: Option<&'static [&'static str]>,
}

impl FilterPlan {
    pub(super) fn of(query: &Query) -> Self {
        let mut base_fragments = Vec::new();
        let mut base_binds = Vec::new();
        if let Some(from) = query.since_id {
            base_fragments.push("id > ?");
            base_binds.push(SqlValue::Integer(from.min(i64::MAX as u64) as i64));
        }
        if let Some(until) = query.until_id {
            base_fragments.push("id <= ?");
            base_binds.push(SqlValue::Integer(until.min(i64::MAX as u64) as i64));
        }
        if let Some(start) = query.start {
            base_fragments.push("ts >= ?");
            base_binds.push(SqlValue::Integer(start));
        }
        if let Some(end) = query.end {
            base_fragments.push("ts < ?");
            base_binds.push(SqlValue::Integer(end));
        }
        let category = query
            .category
            .as_deref()
            .map(|value| value.trim().to_lowercase())
            .filter(|value| CATEGORIES.iter().any(|(key, _)| *key == value));
        if let Some(category) = category.as_ref() {
            // v43 迁移与写入阶段已将兼容分类统一落盘，可直接按 exact category 走索引。
            base_fragments.push("category = ?");
            base_binds.push(SqlValue::Text(category.clone()));
        }

        let level = query
            .level
            .as_deref()
            .map(|value| value.trim().to_lowercase())
            .filter(|value| LEVELS.contains(&value.as_str()))
            .map(|value| level_rank(&value));

        let mut fragments = base_fragments.clone();
        let binds = base_binds.clone();
        let mut union_levels = None;

        match query.view {
            LogView::Important => {
                // `level <> 'debug' AND routine = 0` 精确命中局部索引 idx_logs_important_*。
                fragments.push("level <> 'debug' AND routine = 0");
                base_fragments.push("routine = 0");
            }
            LogView::Debug => {
                fragments.push("level = 'debug'");
            }
            LogView::All => {}
        }

        if let Some(rank) = level {
            if rank == level_rank("error") {
                fragments.push("level = 'error'");
            } else if rank == level_rank("warn") {
                fragments.push("level IN ('warn', 'error')");
                if query.view != LogView::Debug {
                    union_levels = Some(&["warn", "error"][..]);
                }
            } else if rank == level_rank("info") {
                if query.view == LogView::All {
                    fragments.push("level <> 'debug'");
                    union_levels = Some(&["info", "warn", "error"][..]);
                } else if query.view == LogView::Debug {
                    // debug 视图再叠加 info 及以上，严格为空集。
                    fragments.push("level <> 'debug'");
                }
            }
        }

        let where_sql = if fragments.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", fragments.join(" AND "))
        };
        let base_where_without_level_sql = if base_fragments.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", base_fragments.join(" AND "))
        };
        let keyword = query
            .keyword
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_lowercase);
        Self {
            where_sql,
            binds,
            keyword,
            level,
            category,
            view: query.view,
            base_where_without_level_sql,
            base_binds_without_level: base_binds,
            has_ts_bounds: query.start.is_some() || query.end.is_some(),
            union_levels,
        }
    }

    pub(super) fn can_use_fold_checkpoint(&self, query: &Query) -> bool {
        self.keyword.is_none() && query.since_id.is_none() && query.until_id.is_none()
    }

    /// 没有任何**生效**的筛选：按这份计划查 / 删，命中的就是整张表
    /// （`DELETE /api/logs` 的护栏判据，见 `Query::has_filters`）。
    ///
    /// 不能只看 `where_sql` 空不空，两个方向都会判错：
    ///   · 关键词仅在 Rust 侧做 Unicode 折叠过滤 —— WHERE 可能是空的，
    ///     却实实在在只命中一部分；
    ///   · `level=debug` 反过来：rank 是 0，不产生 WHERE 片段，`>= 0` 也恒真
    ///     —— 看着像筛选，实际一条都筛不掉，单独出现时就是全清。
    pub(super) fn is_empty(&self) -> bool {
        self.where_sql.is_empty()
            && self.keyword.is_none()
            && self.view == LogView::All
            && self.level.is_none_or(|rank| rank == level_rank("debug"))
    }

    pub(super) fn matches(&self, entry: &LogEntry) -> bool {
        self.view.matches(entry)
            && self
                .level
                .map_or(true, |rank| level_rank(&entry.level) >= rank)
            && self
                .category
                .as_ref()
                .map_or(true, |category| entry.category == *category)
            && self.keyword.as_ref().map_or(true, |keyword| {
                entry.message.to_lowercase().contains(keyword)
                    || entry.data.as_ref().map_or(false, |data| {
                        data.to_string().to_lowercase().contains(keyword)
                    })
            })
    }
}

/// 日志页的全局统计：一次 `GROUP BY` 拿到按级别 / 分类的条数，避免原先
/// `COUNT(*)`、`GROUP BY level`、`GROUP BY category` 三次全表扫描。
pub(super) fn stats_snapshot(
    conn: &Connection,
) -> rusqlite::Result<(usize, u64, Vec<(String, String, i64)>)> {
    let mut stmt =
        conn.prepare("SELECT level, category, COUNT(*) FROM logs GROUP BY level, category")?;
    let mut rows = stmt.query([])?;
    let mut total: i64 = 0;
    let mut buckets = Vec::new();
    while let Some(row) = rows.next()? {
        let level: String = row.get(0)?;
        let category: String = row.get(1)?;
        let count: i64 = row.get(2)?;
        total += count;
        buckets.push((level, category, count.max(0)));
    }
    Ok((total.max(0) as usize, max_id(conn)?, buckets))
}

pub(super) fn count_by_level(
    conn: &Connection,
    plan: &FilterPlan,
) -> rusqlite::Result<(usize, HashMap<String, i64>)> {
    let sql = format!("SELECT level, COUNT(*) FROM logs{} GROUP BY level", plan.where_sql);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(plan.binds.iter()))?;
    let mut total = 0usize;
    let mut counts = HashMap::new();
    while let Some(row) = rows.next()? {
        let level: String = row.get(0)?;
        let count = row.get::<_, i64>(1)?.max(0);
        total = total.saturating_add(count as usize);
        *counts.entry(level).or_insert(0) += count;
    }
    Ok((total, counts))
}

pub(super) fn select_page_fast(
    conn: &Connection,
    plan: &FilterPlan,
    limit: usize,
    offset: usize,
) -> rusqlite::Result<Vec<LogEntry>> {
    let use_union = plan.category.is_none()
        && !plan.has_ts_bounds
        && plan.union_levels.is_some_and(|levels| levels.len() > 1);
    let (page_sql, binds) = if use_union {
        let levels = plan.union_levels.unwrap_or(&[]);
        let top = offset.saturating_add(limit) as i64;
        let base_prefix = if plan.base_where_without_level_sql.is_empty() {
            " WHERE ".to_string()
        } else {
            format!("{} AND ", plan.base_where_without_level_sql)
        };
        let mut branches = Vec::with_capacity(levels.len());
        let mut binds = Vec::new();
        for level in levels {
            let level_cond = if plan.view == LogView::Important {
                format!("level <> 'debug' AND level = '{level}'")
            } else {
                format!("level = '{level}'")
            };
            branches.push(format!(
                "SELECT id FROM (SELECT id FROM logs{base_prefix}{level_cond} ORDER BY id DESC LIMIT ?)"
            ));
            binds.extend(plan.base_binds_without_level.iter().cloned());
            binds.push(SqlValue::Integer(top));
        }
        let sql = format!(
            "SELECT {COLUMNS} FROM logs \
             WHERE id IN (SELECT id FROM ({}) ORDER BY id DESC LIMIT ? OFFSET ?) \
             ORDER BY id DESC",
            branches.join(" UNION ALL ")
        );
        binds.push(SqlValue::Integer(limit as i64));
        binds.push(SqlValue::Integer(offset as i64));
        (sql, binds)
    } else {
        let sql = format!(
            "SELECT {COLUMNS} FROM logs \
             WHERE id IN (SELECT id FROM logs{} ORDER BY id DESC LIMIT ? OFFSET ?) \
             ORDER BY id DESC",
            plan.where_sql
        );
        let mut binds = plan.binds.clone();
        binds.push(SqlValue::Integer(limit as i64));
        binds.push(SqlValue::Integer(offset as i64));
        (sql, binds)
    };

    let mut stmt = conn.prepare(&page_sql)?;
    let mut rows = stmt.query(params_from_iter(binds.iter()))?;
    let mut entries = Vec::with_capacity(limit.min(200));
    let names = crate::server::core::plugin_host::startup::log_names();
    while let Some(row) = rows.next()? {
        let mut entry = decode_row(row)?;
        super::plugin_events::enrich(&mut entry, &names);
        entries.push(entry);
    }
    Ok(entries)
}

pub(super) fn select_matching_desc(
    conn: &Connection,
    plan: &FilterPlan,
) -> rusqlite::Result<Vec<LogEntry>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM logs{} ORDER BY id DESC",
        plan.where_sql
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(plan.binds.iter()))?;
    let mut entries = Vec::new();
    let names = crate::server::core::plugin_host::startup::log_names();
    while let Some(row) = rows.next()? {
        let mut entry = decode_row(row)?;
        super::plugin_events::enrich(&mut entry, &names);
        if plan.matches(&entry) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

pub(super) fn delete_where(conn: &Connection, plan: &FilterPlan) -> rusqlite::Result<usize> {
    if plan.keyword.is_none() {
        return conn.execute(
            &format!("DELETE FROM logs{}", plan.where_sql),
            params_from_iter(plan.binds.iter()),
        );
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM logs{} ORDER BY id DESC",
        plan.where_sql
    );
    let mut ids = Vec::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(plan.binds.iter()))?;
        let names = crate::server::core::plugin_host::startup::log_names();
        while let Some(row) = rows.next()? {
            let mut entry = decode_row(row)?;
            super::plugin_events::enrich(&mut entry, &names);
            if plan.matches(&entry) {
                ids.push(entry.id);
            }
        }
    }
    delete_by_ids(conn, &ids)
}

pub(super) fn insert(conn: &Connection, entry: &LogEntry) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO logs (id, ts, level, category, message, data, routine) VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            entry.id as i64,
            entry.ts,
            entry.level,
            entry.category,
            entry.message,
            entry.data.as_ref().map(|value| value.to_string()),
            i64::from(entry.is_routine())
        ],
    )?;
    Ok(())
}

pub(super) fn allocate_next_id(conn: &Connection) -> rusqlite::Result<u64> {
    allocate_id_range(conn, 1)
}

pub(super) fn allocate_id_range(conn: &Connection, count: usize) -> rusqlite::Result<u64> {
    let span = (count.max(1)) as u64;
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM kv WHERE key = ?1",
            params![NEXT_ID_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let stored = stored
        .as_deref()
        .map(str::trim)
        .and_then(|text| text.parse::<u64>().ok());
    let first = stored.unwrap_or(1).max(max_id(conn)? + 1).max(1);
    set_next_id(conn, first.saturating_add(span))?;
    Ok(first)
}

fn set_next_id(conn: &Connection, value: u64) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![NEXT_ID_KEY, value.to_string()])?;
    Ok(())
}

pub(super) fn reset_next_id(conn: &Connection) -> rusqlite::Result<()> {
    set_next_id(conn, 1)
}

pub(super) fn raise_next_id(conn: &Connection, value: u64) -> rusqlite::Result<()> {
    let current: Option<String> = conn
        .query_row(
            "SELECT value FROM kv WHERE key = ?1",
            params![NEXT_ID_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let current = current
        .as_deref()
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(1);
    if value > current {
        set_next_id(conn, value)?;
    }
    Ok(())
}

pub(super) fn delete_expired(
    conn: &Connection,
    cutoff: i64,
    keep_id: Option<u64>,
) -> rusqlite::Result<usize> {
    match keep_id {
        Some(id) => conn.execute(
            "DELETE FROM logs WHERE ts < ?1 AND id <> ?2",
            params![cutoff, id as i64],
        ),
        None => conn.execute("DELETE FROM logs WHERE ts < ?1", params![cutoff]),
    }
}

pub(super) fn delete_expired_debug(
    conn: &Connection,
    cutoff: i64,
    keep_id: Option<u64>,
) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM logs WHERE level = 'debug' AND ts < ?1 AND id <> ?2",
        params![cutoff, keep_id.map(|id| id as i64).unwrap_or(-1)],
    )
}

pub(super) fn trim_to_capacity(conn: &Connection, max: usize) -> rusqlite::Result<usize> {
    let mut removed = 0;
    for level in LEVELS {
        removed += trim_level_capacity(conn, level, max)?;
    }
    Ok(removed + trim_total_capacity(conn, max)?)
}

pub(super) fn trim_level_capacity(
    conn: &Connection,
    level: &str,
    total: usize,
) -> rusqlite::Result<usize> {
    let max = super::level_capacity(total, level);
    let canonical = match level {
        "debug" => "debug",
        "warn" => "warn",
        "error" => "error",
        _ => "info",
    };
    trim_bucket(conn, canonical, max)
}

pub(super) fn trim_total_capacity(conn: &Connection, max: usize) -> rusqlite::Result<usize> {
    let overflow = count_all(conn)?.saturating_sub(max);
    if overflow == 0 {
        return Ok(0);
    }
    conn.execute(
        "DELETE FROM logs WHERE id IN (SELECT id FROM logs ORDER BY id ASC LIMIT ?1)",
        params![overflow as i64],
    )
}

fn trim_bucket(conn: &Connection, level: &str, max: usize) -> rusqlite::Result<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM logs WHERE level = ?1",
        params![level],
        |row| row.get(0),
    )?;
    if count <= max as i64 {
        return Ok(0);
    }
    let keep_offset = max.saturating_sub(1) as i64;
    let cutoff_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM logs WHERE level = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2",
            params![level, keep_offset],
            |row| row.get(0),
        )
        .optional()?;
    let Some(cutoff_id) = cutoff_id else {
        return Ok(0);
    };
    conn.execute(
        "DELETE FROM logs WHERE level = ?1 AND id < ?2",
        params![level, cutoff_id],
    )
}

pub(super) fn delete_by_ids(conn: &Connection, ids: &[u64]) -> rusqlite::Result<usize> {
    let mut removed = 0;
    for batch in ids.chunks(400) {
        let placeholders = vec!["?"; batch.len()].join(", ");
        removed += conn.execute(
            &format!("DELETE FROM logs WHERE id IN ({placeholders})"),
            params_from_iter(batch.iter().map(|id| *id as i64)),
        )?;
    }
    Ok(removed)
}

pub(super) fn delete_all(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM logs", [])
}
