//! 百万级「请求日志」快速查询、延迟关联分页与局部索引分项统计。
//!
//! 拆出 `sql.rs` 的热路径实现，保持单文件可读性并避免：
//! 1. 列表翻页对被 `OFFSET` 跳过的行提前计算大 JSON 字段（改为先扫覆盖索引拿 `row_id` 再回表）；
//! 2. `model = ? OR upstream_model = ?` 全表退化（在主过滤兼容时走双索引 top-K `UNION`）；
//! 3. 顶部快捷统计芯片为拿 5 个局部稀疏计数扫百万行全表 heap（走 7 条局部覆盖索引 `COUNT(*)`）；
//! 4. 后台角标 / 仅计数过滤误触发 `SUM(status = 0)` 被迫回表。

use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};

use super::{
    decode_request, decode_request_list, FilterPlan, FilteredSummary, RequestEntry, RequestListRow,
    REQUEST_COLUMNS, REQUEST_LIST_SELECT, SQL_EVENT_PRIVACY, SQL_EVENT_RETRY, SQL_EVENT_SENSITIVE,
    SQL_FAILED, SQL_NON_STREAM, SQL_SUCCESS,
};

pub(in super::super) fn filtered_counts(
    conn: &Connection,
    plan: &FilterPlan,
    cached_total: Option<usize>,
) -> rusqlite::Result<(usize, usize)> {
    if plan.is_empty() {
        let total = match cached_total {
            Some(total) => total,
            None => super::count_all(conn)?,
        };
        let running: i64 =
            conn.query_row("SELECT COUNT(*) FROM requests WHERE status = 0 AND log_cleared = 0", [], |row| {
                row.get(0)
            })?;
        return Ok((total, running.max(0) as usize));
    }

    // `status=running` 等只需单计数且可直接命中局部覆盖索引的场景，不额外做全量 SUM。
    if plan.is_running_only() {
        let running: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM requests{}", plan.where_sql),
            params_from_iter(plan.binds.iter()),
            |row| row.get(0),
        )?;
        let n = running.max(0) as usize;
        return Ok((n, n));
    }

    // 若筛选条件自身已经排除了 `status = 0`（如 status=ok / status=error / completedOnly），
    // `running` 恒为 0，只查 `COUNT(*)` 即可纯走覆盖索引（idx_requests_failed_ts / ok_ts），零回表。
    if plan.implies_non_running() {
        let matched: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM requests{}", plan.where_sql),
            params_from_iter(plan.binds.iter()),
            |row| row.get(0),
        )?;
        return Ok((matched.max(0) as usize, 0));
    }

    // 纯时间窗口 / 全表过滤：两条纯覆盖索引 COUNT(*)（idx_requests_ts + idx_requests_status）
    // 比合并单次扫 `SUM(CASE WHEN status = 0 ...)` 少数十倍表页 I/O。
    if plan.only_ts_or_empty {
        let matched = count_ts_only(conn, None, plan.start, plan.end)?;
        let running = count_ts_only(conn, Some("status = 0"), plan.start, plan.end)?;
        return Ok((matched, running));
    }

    let sql = format!(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN status = 0 THEN 1 ELSE 0 END), 0) \
         FROM requests{}",
        plan.where_sql,
    );
    let (matched, running): (i64, i64) = conn.query_row(
        &sql,
        params_from_iter(plan.binds.iter()),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok((matched.max(0) as usize, running.max(0) as usize))
}

pub(in super::super) fn filtered_facets_summary(
    conn: &Connection,
    plan: &FilterPlan,
) -> rusqlite::Result<FilteredSummary> {
    if plan.only_ts_or_empty {
        let total = count_ts_only(conn, None, plan.start, plan.end)?;
        let running = count_ts_only(conn, Some("status = 0"), plan.start, plan.end)?;
        let failed = count_ts_only(conn, Some(SQL_FAILED), plan.start, plan.end)?;
        let non_stream = count_ts_only(conn, Some(SQL_NON_STREAM), plan.start, plan.end)?;
        let retried = count_ts_only(conn, Some(SQL_EVENT_RETRY), plan.start, plan.end)?;
        let sensitive = count_ts_only(conn, Some(SQL_EVENT_SENSITIVE), plan.start, plan.end)?;
        let privacy = count_ts_only(conn, Some(SQL_EVENT_PRIVACY), plan.start, plan.end)?;
        let completed = total.saturating_sub(running);
        let ok = completed.saturating_sub(failed);
        return Ok(FilteredSummary {
            total,
            completed,
            ok,
            failed,
            running,
            stream: 0,
            non_stream,
            retried,
            sensitive,
            privacy,
            cost_usd: None,
        });
    }

    // 带 provider/model/client 等附加筛选时，仍只统计前端快捷栏需要的分项，跳过费用与流式表达式计算。
    let sql = format!(
        "SELECT
            COUNT(*),
            COALESCE(SUM(CASE WHEN status <> 0 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN {SQL_SUCCESS} THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN {SQL_FAILED} THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN status = 0 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN {SQL_NON_STREAM} THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN {SQL_EVENT_RETRY} THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN {SQL_EVENT_SENSITIVE} THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN {SQL_EVENT_PRIVACY} THEN 1 ELSE 0 END), 0)
         FROM requests{}",
        plan.where_sql,
    );
    conn.query_row(&sql, params_from_iter(plan.binds.iter()), |row| {
        Ok(FilteredSummary {
            total: row.get::<_, i64>(0)?.max(0) as usize,
            completed: row.get::<_, i64>(1)?.max(0) as usize,
            ok: row.get::<_, i64>(2)?.max(0) as usize,
            failed: row.get::<_, i64>(3)?.max(0) as usize,
            running: row.get::<_, i64>(4)?.max(0) as usize,
            stream: 0,
            non_stream: row.get::<_, i64>(5)?.max(0) as usize,
            retried: row.get::<_, i64>(6)?.max(0) as usize,
            sensitive: row.get::<_, i64>(7)?.max(0) as usize,
            privacy: row.get::<_, i64>(8)?.max(0) as usize,
            cost_usd: None,
        })
    })
}

pub(in super::super) fn select_page_desc(
    conn: &Connection,
    plan: &FilterPlan,
    offset: usize,
    limit: usize,
) -> rusqlite::Result<Vec<RequestEntry>> {
    let row_ids = select_page_row_ids(conn, plan, offset, limit)?;
    if row_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; row_ids.len()].join(", ");
    let sql = format!(
        "SELECT {REQUEST_COLUMNS} FROM requests WHERE row_id IN ({placeholders}) ORDER BY ts DESC, row_id DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(row_ids.iter()))?;
    let mut out = Vec::with_capacity(row_ids.len());
    while let Some(row) = rows.next()? {
        out.push(decode_request(row)?);
    }
    Ok(out)
}

pub(in super::super) fn select_page_list_desc(
    conn: &Connection,
    plan: &FilterPlan,
    offset: usize,
    limit: usize,
) -> rusqlite::Result<Vec<RequestListRow>> {
    let row_ids = select_page_row_ids(conn, plan, offset, limit)?;
    if row_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; row_ids.len()].join(", ");
    let sql = format!(
        "SELECT {REQUEST_LIST_SELECT} FROM requests WHERE row_id IN ({placeholders}) ORDER BY ts DESC, row_id DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(row_ids.iter()))?;
    let mut out = Vec::with_capacity(row_ids.len());
    while let Some(row) = rows.next()? {
        out.push(decode_request_list(row)?);
    }
    Ok(out)
}

fn select_page_row_ids(
    conn: &Connection,
    plan: &FilterPlan,
    offset: usize,
    limit: usize,
) -> rusqlite::Result<Vec<i64>> {
    if let Some((model, rest_where, rest_binds)) = plan.model_union_plan() {
        let top = offset.saturating_add(limit) as i64;
        let and_rest = if rest_where.is_empty() {
            String::new()
        } else {
            format!(" AND {rest_where}")
        };
        let sql = format!(
            "SELECT row_id FROM (
                SELECT row_id, ts FROM (
                    SELECT row_id, ts FROM requests WHERE model = ?{and_rest} ORDER BY ts DESC, row_id DESC LIMIT ?
                )
                UNION
                SELECT row_id, ts FROM (
                    SELECT row_id, ts FROM requests WHERE upstream_model = ?{and_rest} ORDER BY ts DESC, row_id DESC LIMIT ?
                )
                ORDER BY ts DESC, row_id DESC
                LIMIT ? OFFSET ?
             )"
        );
        let mut binds = Vec::with_capacity(2 + rest_binds.len() * 2 + 4);
        binds.push(SqlValue::Text(model.to_string()));
        binds.extend(rest_binds.iter().cloned());
        binds.push(SqlValue::Integer(top));
        binds.push(SqlValue::Text(model.to_string()));
        binds.extend(rest_binds.iter().cloned());
        binds.push(SqlValue::Integer(top));
        binds.push(SqlValue::Integer(limit as i64));
        binds.push(SqlValue::Integer(offset as i64));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(binds.iter()), |row| row.get::<_, i64>(0))?;
        return rows.collect();
    }

    let sql = format!(
        "SELECT row_id FROM requests{} ORDER BY ts DESC, row_id DESC LIMIT ? OFFSET ?",
        plan.where_sql
    );
    let mut binds = plan.binds.clone();
    binds.push(SqlValue::Integer(limit as i64));
    binds.push(SqlValue::Integer(offset as i64));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(binds.iter()), |row| row.get::<_, i64>(0))?;
    rows.collect()
}

fn count_ts_only(
    conn: &Connection,
    extra: Option<&str>,
    start: Option<i64>,
    end: Option<i64>,
) -> rusqlite::Result<usize> {
    let mut fragments = vec!["log_cleared = 0"];
    let mut binds = Vec::new();
    if let Some(cond) = extra {
        fragments.push(cond);
    }
    if let Some(from) = start {
        fragments.push("ts >= ?");
        binds.push(SqlValue::Integer(from));
    }
    if let Some(to) = end {
        fragments.push("ts < ?");
        binds.push(SqlValue::Integer(to));
    }
    let where_sql = if fragments.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", fragments.join(" AND "))
    };
    let sql = format!("SELECT COUNT(*) FROM requests{where_sql}");
    let count: i64 = conn.query_row(&sql, params_from_iter(binds.iter()), |row| row.get(0))?;
    Ok(count.max(0) as usize)
}
